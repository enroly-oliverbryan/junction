//! The `junction` client MCP's `suggest_pr` tool: how agents in Junction's sessions suggest a
//! pull request for the user to open (`pr_suggest.rs`), or an update to the session's open one.
//! The live thread serves it beside `suggest_commit` (`opencode_live`'s `mcp`); this is the
//! tool's definition and what a call does. Opening it (push, then `gh`) is `open`, run by the
//! worker when the user confirms.

use std::path::Path;

use opencode_kit::client_mcp::McpTool;
use serde_json::{Value, json};

use super::{git, github};
use crate::model::{PrState, PrSuggestion, PullRequest};

pub const TOOL: &str = "suggest_pr";

const DESCRIPTION: &str = "Suggest a pull request to the user instead of opening one. You're running in Junction, where the user opens pull requests themselves: \
don't run `gh pr create` or `gh pr edit`, and don't push for one. \
When the user asks for a pull request (as the `pr` skill does, in place of opening it on GitHub), call this with its title, its body (Markdown, in the repository's pull request template when it has one) and the branch to merge into. \
When the session already has an open pull request (`session_context` lists them), pass its `number` to update its title and body instead. \
Suggest the commits first: the pull request takes what's committed. \
The user sees it in Junction, can edit it, and confirms; Junction pushes the branch and opens it as their GitHub account. This returns at once: don't wait for it.";

pub const INSTRUCTIONS: &str = "When the user asks for a pull request, call this server's `suggest_pr` tool with its title, body and base branch \
(or an open pull request's `number` to update it) instead of running `gh pr create` or pushing: Junction pushes the branch and opens it once the user confirms.";

/// Told to every session Junction starts, after `commit_tool`'s briefing.
pub const BRIEFING: &str = " \
When I ask for a pull request, don't push or run `gh pr create`: call the `junction` MCP's `suggest_pr` tool (in code mode: `tools.junction.suggest_pr`) \
with its title, body and base, or an open one's `number` to update it.";

/// Why a session that isn't Junction's can't use the tool.
pub const NOT_JUNCTION: &str = "Only sessions started or connected in Junction can suggest pull requests. Open it with gh as you normally would.";

pub fn tool() -> McpTool {
    let schema = json!({
        "type": "object",
        "properties": {
            "title": {
                "type": "string",
                "description": "The pull request's title, in the repository's style."
            },
            "body": {
                "type": "string",
                "description": "The pull request's description, in Markdown."
            },
            "base": {
                "type": "string",
                "description": "The branch to merge into. Leave it out for the repository's default branch."
            },
            "number": {
                "type": "integer",
                "minimum": 1,
                "description": "An open pull request of this session's to update instead of opening a new one."
            }
        },
        "required": ["title", "body"]
    });
    McpTool::new(TOOL, DESCRIPTION, schema)
}

/// What a call asks for: title, body, base (None: the default) and number.
#[derive(Debug, PartialEq)]
pub struct Args {
    pub title: String,
    pub body: String,
    pub base: Option<String>,
    pub number: Option<u64>,
}

pub fn parse(args: &Value) -> Result<Args, String> {
    let title = args["title"].as_str().map(str::trim).filter(|t| !t.is_empty()).ok_or("`title` is missing or empty.")?;
    let body = match &args["body"] {
        Value::Null => "",
        Value::String(b) => b.trim(),
        _ => return Err("`body` must be text.".into()),
    };
    let base = match &args["base"] {
        Value::Null => None,
        Value::String(b) => Some(b.trim().to_owned()).filter(|b| !b.is_empty()),
        _ => return Err("`base` must be a branch name.".into()),
    };
    let number = match &args["number"] {
        Value::Null => None,
        n => Some(n.as_u64().filter(|n| *n > 0).ok_or("`number` must be a pull request's number.")?),
    };
    Ok(Args { title: title.to_owned(), body: body.to_owned(), base, number })
}

/// What a call from `session` (a recorded root) in `directory` suggests. `prs` are the session's
/// pull requests as last synced (`context_tool::session_prs`): with one open on the branch, a
/// new one is refused in favour of updating it. Blocking (git).
pub fn suggest(directory: &str, session: &str, args: &Value, prs: &[PullRequest], now: i64) -> Result<PrSuggestion, String> {
    let a = parse(args)?;
    let dir = Path::new(directory);
    let branch = git::branch(dir)?;
    if a.number.is_none()
        && let Some(open) = prs.iter().find(|p| !p.merged && branch.as_deref() == Some(p.branch.as_str()))
    {
        return Err(format!(
            "#{} ({}) is already open on {}: pass `number: {}` to update it.",
            open.number,
            open.url,
            open.branch,
            open.number
        ));
    }
    let base = a.base.or_else(|| git::default_branch(dir)).unwrap_or_default();
    Ok(PrSuggestion { id: 0, session: session.to_owned(), directory: directory.to_owned(), title: a.title, body: a.body, base, number: a.number, created_at: now, state: PrState::Pending })
}

/// What the agent is told once it's suggested.
pub fn reply(p: &PrSuggestion) -> String {
    let what = match p.number {
        Some(n) => format!("an update to #{n}, \"{}\"", p.title),
        None if p.base.is_empty() => format!("a pull request, \"{}\"", p.title),
        None => format!("a pull request into {}, \"{}\"", p.base, p.title),
    };
    format!("Suggested to the user: {what}. They review it in Junction, can edit it, and confirm it; Junction pushes the branch first. Don't push or open it yourself.")
}

/// Opens the suggestion (or updates its pull request) as `account`: pushes the branch the folder
/// is on, then `gh`. Blocking. Returns the pull request's URL.
pub fn open(dir: &Path, account: &str, title: &str, body: &str, base: &str, number: Option<u64>) -> Result<String, String> {
    if title.trim().is_empty() {
        return Err("The title is empty.".into());
    }
    let Some(head) = git::branch(dir)? else { return Err("HEAD isn't on a branch: commit on one first.".into()) };
    if base.trim() == head {
        return Err(format!("{head} can't be merged into itself: pick another base."));
    }
    git::push(dir).map_err(|e| format!("Pushing {head} failed: {e}"))?;
    github::open_pr(dir, &github::PrRequest { account, head: &head, title, body, base, number })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::git::tests::Repo;

    #[test]
    fn arguments_need_a_title_and_take_a_base_and_number() {
        let a = parse(&json!({"title": " Copy button ", "body": "Adds it.\n"})).unwrap();
        assert_eq!(a, Args { title: "Copy button".into(), body: "Adds it.".into(), base: None, number: None });
        let a = parse(&json!({"title": "x", "body": "", "base": " main ", "number": 7})).unwrap();
        assert_eq!((a.base.as_deref(), a.number), (Some("main"), Some(7)));
        assert_eq!(parse(&json!({"title": "x", "base": ""})).unwrap().base, None, "an empty base is the default");
        assert!(parse(&json!({"title": "", "body": "b"})).is_err());
        assert!(parse(&json!({"body": "b"})).is_err());
        assert!(parse(&json!({"title": "x", "number": 0})).is_err());
        assert!(parse(&json!({"title": "x", "number": "7"})).is_err());
        assert!(parse(&json!({"title": "x", "body": 1})).is_err());
    }

    fn open_pr(branch: &str, merged: bool) -> PullRequest {
        PullRequest { number: 7, url: "https://github.com/lumen-labs/lumen/pull/7".into(), branch: branch.into(), merged, ..crate::model::pr(7, "Copy button") }
    }

    #[test]
    fn a_suggestion_takes_the_default_base_and_steers_to_an_open_pr() {
        let r = Repo::new("suggest-pr");
        let dir = r.0.to_str().unwrap();
        let p = suggest(dir, "ses_1", &json!({"title": "Copy button", "body": "Adds it."}), &[], 5).unwrap();
        assert_eq!((p.session.as_str(), p.base.as_str(), p.number, p.created_at), ("ses_1", "", None, 5), "no remote: gh's default");
        assert!(reply(&p).contains("a pull request, \"Copy button\""), "{}", reply(&p));

        let e = suggest(dir, "ses_1", &json!({"title": "Copy button", "body": ""}), &[open_pr("main", false)], 5).unwrap_err();
        assert!(e.contains("#7") && e.contains("`number: 7`"), "{e}");
        assert!(suggest(dir, "ses_1", &json!({"title": "Copy button", "body": ""}), &[open_pr("main", true)], 5).is_ok(), "a merged one doesn't count");
        assert!(suggest(dir, "ses_1", &json!({"title": "Copy button", "body": ""}), &[open_pr("elsewhere", false)], 5).is_ok(), "nor one on another branch");
        let p = suggest(dir, "ses_1", &json!({"title": "Copy button", "body": "", "number": 7, "base": "dev"}), &[open_pr("main", false)], 5).unwrap();
        assert_eq!((p.number, p.base.as_str()), (Some(7), "dev"));
        assert!(reply(&p).contains("an update to #7"));

        let e = suggest("/nonexistent/junction", "ses_1", &json!({"title": "x", "body": ""}), &[], 5).unwrap_err();
        assert!(!e.is_empty());
    }

    #[test]
    fn opening_refuses_a_detached_head_and_its_own_base_before_pushing() {
        let r = Repo::new("open-pr");
        assert!(open(&r.0, "sam", "  ", "", "", None).unwrap_err().contains("title"));
        assert!(open(&r.0, "sam", "x", "", "main", None).unwrap_err().contains("into itself"));
        assert!(open(&r.0, "sam", "x", "", "", None).unwrap_err().contains("Pushing main failed"), "no remote");
        r.git(&["switch", "-q", "--detach"]);
        assert!(open(&r.0, "sam", "x", "", "", None).unwrap_err().contains("isn't on a branch"));
    }
}
