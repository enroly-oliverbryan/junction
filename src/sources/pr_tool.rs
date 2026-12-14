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
When the session already has an open pull request (`session_context` lists them), pass its `number` to update its title and body instead, \
leaving `base` out to keep the base it has (always leave it out for a pull request in a stack, whose base is another pull request's branch). \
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
                "description": "The branch to merge into. Opening one, leave it out for the repository's default branch. Updating one (`number`), leave it out to keep its current base; pass it only to move the pull request onto another base."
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

/// What a call asks for: title, body, base (None: the default branch, or, updating, the base it
/// has) and number.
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
    // An update without a base keeps the one it has: the default branch would retarget it.
    let base = match a.number {
        Some(_) => a.base.unwrap_or_default(),
        None => a.base.or_else(|| git::default_branch(dir)).unwrap_or_default(),
    };
    Ok(PrSuggestion { id: 0, session: session.to_owned(), directory: directory.to_owned(), title: a.title, body: a.body, base, number: a.number, created_at: now, state: PrState::Pending })
}

/// What the agent is told once it's suggested.
pub fn reply(p: &PrSuggestion) -> String {
    let what = match p.number {
        Some(n) if p.base.is_empty() => format!("an update to #{n}, \"{}\", keeping its base", p.title),
        Some(n) => format!("an update to #{n}, \"{}\", onto {}", p.title, p.base),
        None if p.base.is_empty() => format!("a pull request, \"{}\"", p.title),
        None => format!("a pull request into {}, \"{}\"", p.base, p.title),
    };
    format!("Suggested to the user: {what}. They review it in Junction, can edit it, and confirm it; Junction pushes the branch first. Don't push or open it yourself.")
}

/// What the popover goes from: the branch the folder is on (None: detached) and, for an update,
/// the pull request's own branches.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub branch: Option<String>,
    pub pr: Option<github::PrRefs>,
}

impl Target {
    /// The branch a confirm pushes: the folder's for a new pull request; for an update, its head,
    /// and only when the folder is on it (another branch may hold other work).
    pub fn pushes(&self) -> Option<&str> {
        match &self.pr {
            None => self.branch.as_deref(),
            Some(pr) => self.branch.as_deref().filter(|b| *b == pr.head),
        }
    }

    /// The branch the pull request merges from, which can't be its base.
    pub fn head(&self) -> Option<&str> {
        self.pr.as_ref().map(|p| p.head.as_str()).or(self.branch.as_deref())
    }
}

/// The folder's branch and, updating `number`, its branches on GitHub as `account`. Blocking.
pub fn target(dir: &Path, account: Option<&str>, number: Option<u64>) -> Result<Target, String> {
    let branch = git::branch(dir)?;
    let pr = match (number, account) {
        (None, _) => None,
        (Some(n), Some(account)) => Some(github::pr_refs(dir, account, n)?),
        (Some(n), None) => return Err(format!("pick a GitHub account in Settings to read #{n}")),
    };
    Ok(Target { branch, pr })
}

/// A pull request opened or updated: its URL, and what didn't go as asked.
#[derive(Clone, Debug, PartialEq)]
pub struct Opened {
    pub url: String,
    pub note: Option<String>,
}

/// Opens the suggestion as `account`: pushes the branch the folder is on, then `gh pr create`.
/// Updating `number`: pushes its head when the folder is on it, then `gh pr edit`, with the base
/// only when it differs from the one it has. A base GitHub refuses for a stack leaves the base
/// as it was and still updates the title and body. Blocking.
pub fn open(dir: &Path, account: &str, title: &str, body: &str, base: &str, number: Option<u64>) -> Result<Opened, String> {
    if title.trim().is_empty() {
        return Err("The title is empty.".into());
    }
    let base = base.trim();
    let Some(n) = number else {
        let Some(head) = git::branch(dir)? else { return Err("HEAD isn't on a branch: commit on one first.".into()) };
        if base == head {
            return Err(format!("{head} can't be merged into itself: pick another base."));
        }
        git::push(dir).map_err(|e| format!("Pushing {head} failed: {e}"))?;
        let url = github::open_pr(dir, &github::PrRequest { account, head: &head, title, body, base, number })?;
        return Ok(Opened { url, note: None });
    };
    let target = target(dir, Some(account), number)?;
    let pr = target.pr.clone().expect("an update reads its pull request");
    if base == pr.head {
        return Err(format!("{} can't be merged into itself: pick another base.", pr.head));
    }
    if let Some(head) = target.pushes() {
        git::push(dir).map_err(|e| format!("Pushing {head} failed: {e}"))?;
    }
    let moving = !base.is_empty() && base != pr.base;
    let request = |base| github::PrRequest { account, head: &pr.head, title, body, base, number };
    match github::open_pr(dir, &request(if moving { base } else { "" })) {
        Ok(url) => Ok(Opened { url, note: None }),
        Err(e) if moving && github::refused_for_stack(&e) => {
            let url = github::open_pr(dir, &request(""))?;
            let note = format!("GitHub won't move #{n} onto {base} because it's part of a stack: it stays on {}. Its title and description are updated.", pr.base);
            Ok(Opened { url, note: Some(note) })
        }
        Err(e) => Err(e),
    }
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
        assert!(reply(&p).contains("an update to #7") && reply(&p).contains("onto dev"), "{}", reply(&p));
        let p = suggest(dir, "ses_1", &json!({"title": "Copy button", "body": "", "number": 7}), &[open_pr("main", false)], 5).unwrap();
        assert_eq!(p.base, "", "an update without a base keeps its own");
        assert!(reply(&p).contains("keeping its base"), "{}", reply(&p));

        let e = suggest("/nonexistent/junction", "ses_1", &json!({"title": "x", "body": ""}), &[], 5).unwrap_err();
        assert!(!e.is_empty());
    }

    #[test]
    fn an_update_pushes_its_own_head_only_from_it() {
        let refs = github::PrRefs { head: "audit-m2".into(), base: "audit-m1".into(), ..Default::default() };
        let t = |branch: Option<&str>, pr: Option<github::PrRefs>| Target { branch: branch.map(str::to_owned), pr };
        assert_eq!(t(Some("feature/x"), None).pushes(), Some("feature/x"), "a new one pushes the folder's branch");
        assert_eq!(t(Some("audit-m2"), Some(refs.clone())).pushes(), Some("audit-m2"));
        assert_eq!(t(Some("feature/x"), Some(refs.clone())).pushes(), None, "not another branch in its place");
        assert_eq!(t(None, Some(refs.clone())).pushes(), None);
        assert_eq!(t(Some("feature/x"), Some(refs)).head(), Some("audit-m2"));
        assert!(target(Path::new("."), None, Some(7)).unwrap_err().contains("GitHub account"));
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
