//! The `junction` client MCP's `retract_suggestion` tool, beside `suggest_commit` and
//! `suggest_pr` (`opencode_live`'s `mcp`): an agent takes back commit suggestions (by the ids
//! `suggest_commit` answered with) or its session's pull request suggestion, so a suggestion
//! changes made since overtook doesn't sit in the tray beside its replacement. Answered on the
//! call's thread against the store, which says which the user already committed, opened or
//! dismissed; the UI then drops the retracted ones from the tray (`LiveEvent::Retracted`).

use std::fmt::Write;

use opencode_kit::client_mcp::McpTool;
use serde_json::{Value, json};

use crate::model::{CommitState, PrState};
use crate::store::Store;

pub const TOOL: &str = "retract_suggestion";

const DESCRIPTION: &str = "Take back commit suggestions (`suggest_commit`) or this session's pull request suggestion (`suggest_pr`) the user hasn't acted on yet. \
Use it when files change after you suggested them, for example when the user asks for more changes: retract the suggestions that no longer fit, then suggest again, \
so the user doesn't see the old suggestion beside the new one. \
Pass `commits` with the ids `suggest_commit` answered with (`session_context` lists the ones still waiting), and/or `pr: true`. \
The answer says, for each, whether it was retracted or whether the user had already committed, opened or dismissed it: \
changes already committed are in git, so suggest only what's left.";

pub const INSTRUCTIONS: &str = "When files change after you suggested commits or a pull request, call this server's `retract_suggestion` tool with the stale commit suggestions' ids (and/or `pr: true`) before suggesting again: \
it also tells you which ones the user already committed or opened.";

/// Told to every session Junction starts, after `pr_tool`'s line (`commit_tool::send_briefing`).
pub const BRIEFING: &str = " \
When files change after you suggested commits or a pull request, retract the stale suggestions with the `junction` MCP's `retract_suggestion` tool \
(in code mode: `tools.junction.retract_suggestion`) before suggesting again: it tells you which ones I'd already committed or opened.";

pub const NOT_JUNCTION: &str = "Only sessions started or connected in Junction have suggestions to retract.";

pub fn tool() -> McpTool {
    let schema = json!({
        "type": "object",
        "properties": {
            "commits": {
                "type": "array",
                "items": { "type": "integer", "minimum": 1 },
                "description": "Ids of this session's commit suggestions to retract, as `suggest_commit` answered with them."
            },
            "pr": {
                "type": "boolean",
                "description": "Retract this session's pull request suggestion."
            }
        }
    });
    McpTool::new(TOOL, DESCRIPTION, schema)
}

/// A call's arguments: the commit suggestions' ids and whether the pull request's goes too.
pub fn parse(args: &Value) -> Result<(Vec<i64>, bool), String> {
    let commits: Vec<i64> = match &args["commits"] {
        Value::Null => Vec::new(),
        Value::Array(list) => list.iter().map(|v| v.as_i64().filter(|n| *n > 0).ok_or("`commits` must be a list of suggestion ids.")).collect::<Result<_, _>>()?,
        _ => return Err("`commits` must be a list of suggestion ids.".into()),
    };
    let pr = match &args["pr"] {
        Value::Null => false,
        Value::Bool(b) => *b,
        _ => return Err("`pr` must be true or false.".into()),
    };
    if commits.is_empty() && !pr {
        return Err("Nothing to retract: pass `commits` (suggestion ids) and/or `pr: true`.".into());
    }
    Ok((commits, pr))
}

/// What a call retracted, for the UI, and what the agent is told.
#[derive(Debug, PartialEq)]
pub struct Retraction {
    pub commits: Vec<i64>,
    pub pr: Option<i64>,
    pub reply: String,
}

/// Retracts what a call from `session` (a recorded root) asks for, in the store: only its own
/// suggestions, and only pending ones.
pub fn retract(store: &Store, session: &str, args: &Value) -> Result<Retraction, String> {
    let (ids, pr) = parse(args)?;
    let db = |e: rusqlite::Error| format!("Junction's cache: {e}");
    let (mut out, mut commits, mut retracted_pr) = (String::new(), Vec::new(), None);
    for id in ids {
        let Some(c) = store.commit_suggestion(id).map_err(db)?.filter(|c| c.session == session) else {
            let _ = writeln!(out, "- Commit suggestion {id}: not one of this session's.");
            continue;
        };
        let what = format!("Commit suggestion {id} (\"{}\")", c.message);
        let line = match &c.state {
            CommitState::Pending if store.retract_commit(id).map_err(db)? => {
                commits.push(id);
                "retracted.".to_owned()
            }
            // Settled between the read and the write.
            CommitState::Pending => "the user acted on it just now; call `session_context` to see where it stands.".to_owned(),
            CommitState::Committed(sha) => format!("already committed by the user as {sha}. Those changes are in git; suggest only what's changed since."),
            CommitState::Dismissed => "already dismissed by the user.".to_owned(),
            CommitState::Retracted => "already retracted.".to_owned(),
        };
        let _ = writeln!(out, "- {what}: {line}");
    }
    if pr {
        let line = match store.last_pr(session).map_err(db)? {
            None => "- Pull request suggestion: this session hasn't suggested one.".to_owned(),
            Some(p) => {
                let what = format!("Pull request suggestion \"{}\"", p.title);
                let line = match &p.state {
                    PrState::Pending if store.retract_pr(p.id).map_err(db)? => {
                        retracted_pr = Some(p.id);
                        "retracted.".to_owned()
                    }
                    PrState::Pending => "the user acted on it just now; call `session_context` to see where it stands.".to_owned(),
                    PrState::Opened(url) if p.number.is_some() => format!("already applied by the user ({url})."),
                    PrState::Opened(url) => format!("already opened by the user: {url}. Suggest an update to it (`number`) instead."),
                    PrState::Dismissed => "already dismissed by the user.".to_owned(),
                    PrState::Replaced | PrState::Retracted => "none waiting: the last one was already replaced or retracted.".to_owned(),
                };
                format!("- {what}: {line}")
            }
        };
        let _ = writeln!(out, "{line}");
    }
    Ok(Retraction { commits, pr: retracted_pr, reply: out.trim_end().to_owned() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{CommitSuggestion, PrSuggestion};

    fn commit(store: &Store, session: &str, message: &str) -> i64 {
        let c = CommitSuggestion {
            id: 0,
            session: session.into(),
            directory: "/w/lumen".into(),
            message: message.into(),
            files: vec!["a.txt".into()],
            fingerprint: "f".into(),
            created_at: 1,
            state: CommitState::Pending,
        };
        store.add_commit(&c).unwrap()
    }

    #[test]
    fn arguments_need_something_to_retract() {
        assert_eq!(parse(&json!({"commits": [3, 4]})), Ok((vec![3, 4], false)));
        assert_eq!(parse(&json!({"pr": true})), Ok((vec![], true)));
        assert!(parse(&json!({})).is_err());
        assert!(parse(&json!({"commits": [], "pr": false})).is_err());
        assert!(parse(&json!({"commits": ["3"]})).is_err());
        assert!(parse(&json!({"commits": [0]})).is_err());
        assert!(parse(&json!({"pr": "yes"})).is_err());
    }

    #[test]
    fn only_the_sessions_pending_suggestions_are_retracted() {
        let s = Store::in_memory().unwrap();
        let (a, b, c, other) = (commit(&s, "ses_1", "Change a"), commit(&s, "ses_1", "Change b"), commit(&s, "ses_1", "Change c"), commit(&s, "ses_2", "Theirs"));
        s.settle_commit(b, &CommitState::Committed("1a2b3c4".into())).unwrap();
        s.settle_commit(c, &CommitState::Dismissed).unwrap();
        let r = retract(&s, "ses_1", &json!({"commits": [a, b, c, other, 999]})).unwrap();
        assert_eq!((r.commits.clone(), r.pr), (vec![a], None));
        assert!(r.reply.contains(&format!("Commit suggestion {a} (\"Change a\"): retracted.")), "{}", r.reply);
        assert!(r.reply.contains("committed by the user as 1a2b3c4"), "{}", r.reply);
        assert!(r.reply.contains("dismissed by the user"), "{}", r.reply);
        assert!(r.reply.contains(&format!("{other}: not one of this session's")) && r.reply.contains("999: not one"), "{}", r.reply);
        assert_eq!(s.pending_commits().unwrap().iter().map(|c| c.id).collect::<Vec<_>>(), [other]);
        assert_eq!(s.commit_suggestion(a).unwrap().unwrap().state, CommitState::Retracted);
        let again = retract(&s, "ses_1", &json!({"commits": [a]})).unwrap();
        assert!(again.commits.is_empty() && again.reply.contains("already retracted"), "{}", again.reply);
    }

    #[test]
    fn the_pull_request_suggestion_is_retracted_unless_its_opened() {
        let s = Store::in_memory().unwrap();
        assert!(retract(&s, "ses_1", &json!({"pr": true})).unwrap().reply.contains("hasn't suggested one"));
        let p = PrSuggestion {
            id: 0,
            session: "ses_1".into(),
            directory: "/w/lumen".into(),
            title: "Copy button".into(),
            body: String::new(),
            base: "main".into(),
            number: None,
            created_at: 1,
            state: PrState::Pending,
        };
        let id = s.add_pr(&p).unwrap();
        let r = retract(&s, "ses_1", &json!({"pr": true})).unwrap();
        assert_eq!(r.pr, Some(id));
        assert!(r.reply.contains("\"Copy button\": retracted."), "{}", r.reply);
        assert!(s.pending_prs().unwrap().is_empty());

        let id = s.add_pr(&PrSuggestion { created_at: 2, ..p }).unwrap();
        s.settle_pr(id, &PrState::Opened("https://github.com/lumen-labs/lumen/pull/7".into())).unwrap();
        let r = retract(&s, "ses_1", &json!({"pr": true})).unwrap();
        assert_eq!(r.pr, None);
        assert!(r.reply.contains("already opened by the user: https://github.com/lumen-labs/lumen/pull/7"), "{}", r.reply);
    }
}
