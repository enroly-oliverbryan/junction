//! Master's folder, `~/Library/Application Support/Junction/master/`: its agent's config
//! (`.opencode/opencode.json`, the `junction-master` agent with its instructions as `system`, so
//! compaction can't lose them), the notes it keeps (`MASTER_NOTES.md`), and creating the Master
//! session there. Blocking: the worker's agent thread runs it.

use std::path::{Path, PathBuf};

use opencode_kit::client::session_id;
use opencode_kit::model::ModelRef;

use crate::model::{AgentSession, Owner};
use crate::settings::ModelChoice;

/// The agent the Master session runs, defined in the folder's config.
pub const AGENT: &str = "junction-master";
/// The Master session's title, in OpenCode and in Junction's record.
pub const TITLE: &str = "Master";
/// The notes file Master keeps in its folder.
pub const NOTES: &str = "MASTER_NOTES.md";
/// Master's instructions: the agent's `system`, sent with every request.
const PROMPT: &str = include_str!("prompt.md");

/// Master's folder.
pub fn dir() -> PathBuf {
    crate::store::app_dir().join("master")
}

/// Whether `dir` is Master's folder, however the path is written.
pub fn is(dir: &str) -> bool {
    same(Path::new(dir), &self::dir())
}

fn same(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| p.components().collect::<PathBuf>();
    norm(a) == norm(b)
}

/// The folder's `.opencode/opencode.json`, as Junction writes it.
pub fn config() -> String {
    let v = serde_json::json!({
        "$schema": "https://opencode.ai/config.json",
        "agents": {
            AGENT: {
                "mode": "primary",
                "hidden": true,
                "description": "Junction's Master: starts and follows the user's agent sessions.",
                "system": PROMPT,
            }
        }
    });
    let mut text = serde_json::to_string_pretty(&v).expect("the config serialises");
    text.push('\n');
    text
}

/// Writes the agent's config when it's missing or differs, and an empty notes file when there's
/// none (Master's own after that). True when the config was written.
pub fn ensure(dir: &Path) -> std::io::Result<bool> {
    let config_dir = dir.join(".opencode");
    std::fs::create_dir_all(&config_dir)?;
    let path = config_dir.join("opencode.json");
    let want = config();
    let wrote = std::fs::read_to_string(&path).ok().as_deref() != Some(want.as_str());
    if wrote {
        std::fs::write(&path, want)?;
    }
    let notes = dir.join(NOTES);
    if !notes.exists() {
        std::fs::write(notes, "")?;
    }
    Ok(wrote)
}

/// Creates the Master session in its folder, running `AGENT` on `model` (None: OpenCode's
/// default), titled `TITLE`, with no first prompt. `record` keeps it; if that fails the session
/// goes again, so none runs that Junction can't find.
pub fn create(model: Option<&ModelChoice>, now: i64, record: impl FnOnce(&AgentSession) -> Result<(), String>) -> Result<AgentSession, String> {
    let dir = dir();
    // OpenCode doesn't check the agent's name: without the config the session would run the
    // default agent, quietly.
    ensure(&dir).map_err(|e| format!("writing {}: {e}", dir.display()))?;
    let (server, service) = crate::sources::opencode::connect()?;
    let directory = dir.to_string_lossy().into_owned();
    let id = session_id();
    let model = model.map(|m| ModelRef { id: m.id.clone(), provider: m.provider.clone(), variant: String::new() });
    let info = server.create_session_as(&id, &directory, Some(AGENT), model.as_ref()).map_err(|e| format!("creating the session: {e}"))?;
    let discard = || {
        if let Err(e) = server.delete_session(&id) {
            crate::log::error(format_args!("removing unrecorded Master session {id}: {e}"));
        }
    };
    if !info.agent.is_empty() && info.agent != AGENT {
        discard();
        return Err(format!("OpenCode started it as {}, not {AGENT}", info.agent));
    }
    // Titled, OpenCode leaves the name alone rather than naming it from the first prompt.
    if let Err(e) = server.rename_session(&id, TITLE) {
        crate::log::error(format_args!("naming the Master session {id}: {e}"));
    }
    let session = AgentSession {
        id: id.clone(),
        ticket_key: String::new(),
        service,
        checkout: TITLE.into(),
        directory,
        worktree: false,
        title: TITLE.into(),
        created_at: now,
        sent: true,
        error: None,
        owner: Owner::Master,
    };
    if let Err(e) = record(&session) {
        discard();
        return Err(format!("recording it: {e}"));
    }
    Ok(session)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_config_defines_a_hidden_primary_agent_with_the_instructions() {
        let v: serde_json::Value = serde_json::from_str(&config()).unwrap();
        let agent = &v["agents"][AGENT];
        assert_eq!(agent["mode"], "primary");
        assert_eq!(agent["hidden"], true);
        let system = agent["system"].as_str().unwrap();
        assert!(system.contains("start_session") && system.contains(NOTES) && system.contains("Never poll"));
        assert!(PROMPT.lines().count() < 60, "the prompt stays short: it goes with every request");
    }

    #[test]
    fn ensure_writes_only_what_differs_and_keeps_the_notes() {
        let dir = std::env::temp_dir().join(format!("junction-master-folder-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(ensure(&dir).unwrap(), "first time: written");
        assert_eq!(std::fs::read_to_string(dir.join(NOTES)).unwrap(), "");
        std::fs::write(dir.join(NOTES), "Prefers worktrees").unwrap();
        assert!(!ensure(&dir).unwrap(), "the same config isn't written again");
        std::fs::write(dir.join(".opencode/opencode.json"), "{}").unwrap();
        assert!(ensure(&dir).unwrap(), "an edited one is put back");
        assert_eq!(std::fs::read_to_string(dir.join(".opencode/opencode.json")).unwrap(), config());
        assert_eq!(std::fs::read_to_string(dir.join(NOTES)).unwrap(), "Prefers worktrees", "Master's notes are its own");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn its_folder_is_known_however_written() {
        let d = dir().to_string_lossy().into_owned();
        assert!(is(&d) && is(&format!("{d}/")));
        assert!(!is("/Users/sam/work/lumen"));
    }
}
