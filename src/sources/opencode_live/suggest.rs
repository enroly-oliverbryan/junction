//! Suggested next prompts: as a watched session's run finishes, the session's model is asked
//! for the message the user will likely send next (`Settings::prompt_suggestions`), and the
//! composer offers it as its placeholder.

use serde_json::json;

use super::{Msg, Runner};
use crate::model::SessionState;

/// What `/session/{id}/generate` is asked after a run, as T3 Code asks Codex's `thread/sample`
/// (`CODEX_PROMPT_SUGGESTION_PROMPT`). Models asked to "reply with nothing" often say so in
/// words instead, so this one asks for `NONE`, which `suggestion` drops.
const SUGGESTION_PROMPT: &str = "Predict the next message the user will send in this conversation. Reply with only that message, written as the user would type it, in under 20 words. Do not use tools. If there is no clear next step, reply with exactly NONE.";

/// A generated suggestion as the composer offers it: its first line, without wrapping quotes;
/// none for `NONE` or nothing.
pub(super) fn suggestion(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    let quotes = [('"', '"'), ('\'', '\''), ('`', '`'), ('\u{201c}', '\u{201d}')];
    let line = quotes.iter().find_map(|(open, close)| line.strip_prefix(*open)?.strip_suffix(*close)).unwrap_or(line).trim();
    let bare: String = line.chars().filter(|c| c.is_alphanumeric()).collect();
    (!line.is_empty() && !bare.eq_ignore_ascii_case("none")).then(|| line.to_owned())
}

impl Runner {
    /// Asks for the next prompt of a run that just finished: OpenCode has no suggestion of its own,
    /// so it generates one from the session's context (`/session/{id}/generate`, which leaves the
    /// history alone; its tokens count toward the session), as T3 Code samples Codex's thread. Not
    /// after a failed run or one waiting on the user, and once per run.
    pub(super) fn suggest_next(&mut self, root: &str) {
        let Some(server) = self.server.clone().filter(|_| self.suggest) else { return };
        if !matches!(self.live.state(root), SessionState::Idle | SessionState::Finished) {
            return;
        }
        let Some(info) = self.live.info.get(root) else { return };
        let Some(idle) = info.idle.filter(|_| info.outcome.as_deref() == Some("succeeded")) else { return };
        if self.suggested.insert(root.to_owned(), idle) == Some(idle) {
            return;
        }
        let (tx, session) = (self.stream_tx.clone(), root.to_owned());
        let spawned = std::thread::Builder::new().name("junction-opencode-suggest".into()).spawn(move || {
            let r = server.write("POST", &format!("/api/session/{session}/generate"), Some(json!({ "prompt": SUGGESTION_PROMPT })));
            match r {
                Ok(v) => {
                    if let Some(text) = suggestion(v.get("data").unwrap_or(&v)["text"].as_str().unwrap_or("")) {
                        let _ = tx.send(Msg::Suggested { session, idle, text });
                    }
                }
                Err(e) => crate::log::error(format_args!("suggesting {session}'s next prompt: {e}")),
            }
        });
        if let Err(e) = spawned {
            crate::log::error(format_args!("suggestion thread: {e}"));
        }
    }

}
