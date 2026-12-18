//! The `junction` client MCP's `suggest_commit` tool: how agents in Junction's sessions
//! suggest a commit for the user to make (`commits.rs`). The live thread serves it on each
//! recorded session's folder (`opencode_live`); this is the tool's definition and what a call does.
//!
//! The tool's description is what tells agents about it from the start of every session in the
//! folder: OpenCode lists it in the system prompt (with code mode on, in `execute`'s catalog, as
//! `tools.junction.suggest_commit`). `live_commit_tool` checks a model can quote it unprompted.
//! The MCP's `instructions` say the same, for an OpenCode that passes those on too. Code mode
//! lists a namespace's tools without their descriptions, so every session's first prompt also
//! goes after `BRIEFING`, `pr_tool`'s line on `suggest_pr`, `retract_tool`'s on
//! `retract_suggestion`, while reactions are on `react_tool`'s on `react`, and `TODO_BRIEFING` on
//! keeping the todo list current, in a Junction
//! checkout followed by `BUILD_BRIEFING` on `self_update`'s `install_build` (`send_briefing`). It goes as a synthetic message of its own, not in the
//! prompt's text: OpenCode titles a session from its first user message, which synthetic ones
//! aren't, and the timeline doesn't show a synthetic without a description. Older sessions have
//! it in their first prompt's text, which the live thread takes out of the transcripts it hands
//! the chat (`unbriefed`).

use std::path::Path;

use opencode_kit::client_mcp::McpTool;
use serde_json::{Value, json};

use super::pr_tool::BRIEFING as PR_BRIEFING;
use super::react_tool::BRIEFING as REACT_BRIEFING;
use super::retract_tool::BRIEFING as RETRACT_BRIEFING;
use super::{git, self_update};
use crate::model::{CommitState, CommitSuggestion};

pub const MCP_NAME: &str = "junction";
pub const TOOL: &str = "suggest_commit";

const DESCRIPTION: &str = "Suggest a commit to the user. You're running in Junction, where the user commits your work themselves: don't run `git commit`. \
When work is ready to commit, or the user asks for commits (as the `commits` skill does), group your changes by area of work (for example \"frontend screen 1\", \"backend\", \"shared types\") and call this once per group, with a one-line commit message in the repository's style (no body) and the files in that group. \
Each file goes in one suggestion only, and a renamed file needs both its old and new path. \
The user sees each suggestion in Junction with its diff, can edit the message, and commits it. This returns at once: don't wait for the commit.";

pub const INSTRUCTIONS: &str = "You're running in Junction, where the user commits your work themselves: don't run `git commit`. \
When work is ready to commit, or the user asks for commits (as the `commits` skill does), group your changes by area of work and call this server's `suggest_commit` tool once per group, with a one-line commit message in the repository's style (no body) and the group's files (each file in one suggestion only; a renamed file needs both paths). \
The user reviews each suggestion's diff in Junction, can edit its message, and commits it. The tool returns at once: don't wait for the commit.";

/// Told to every session Junction starts, with its first prompt: with code mode on, the tool's
/// description isn't in the system prompt until the agent searches for it, so it wouldn't know.
const BRIEFING: &str = "## Committing in Junction\n\n\
You're running in Junction, where I commit your work myself: don't run `git commit`. \
Whenever you finish work that needs committing, without being asked, call the `junction` MCP's `suggest_commit` tool \
(in code mode: `tools.junction.suggest_commit`) once per group of files by area of work, with a one-line message in the repository's style (no body). \
Don't write commit messages in the chat instead.";

/// `BRIEFING` as sessions were sent it before messages were one line, still taken off their
/// first prompts.
const BRIEFING_BEFORE_ONE_LINE: &str = "## Committing in Junction\n\n\
You're running in Junction, where I commit your work myself: don't run `git commit`. \
Whenever you finish work that needs committing, without being asked, call the `junction` MCP's `suggest_commit` tool \
(in code mode: `tools.junction.suggest_commit`) once per group of files by area of work, with a message in the repository's style. \
Don't write commit messages in the chat instead.";

/// After `BRIEFING` in Junction's main checkout (`self_update::builds_updates`, not a worktree): the build comes before
/// the commits, so finishing a change brings both to mind.
const BUILD_BRIEFING: &str = "\n\n\
This folder is a Junction checkout. Once a change is done and `cargo test` passes, before suggesting commits, \
call the `junction` MCP's `install_build` tool (in code mode: `tools.junction.install_build`): \
Junction builds this checkout as it is on disk and offers me a restart onto it. \
Don't run `scripts/install-app`: it restarts Junction under me.";

/// In place of `BRIEFING` and the pull request and retract lines for a session started without a
/// checkout (`session_folders`): there's no repository to commit to.
const NO_CHECKOUT_BRIEFING: &str = "## Working in Junction\n\n\
You're running in Junction, started without a checkout: this folder is a new empty one of your own, with no git repository. \
Keep the files you make here. There's nothing to commit, so don't suggest commits or pull requests.";

/// After the tools' lines in every briefing: Junction shows the plan over the composer until each
/// todo is finished, so one left behind stays there after the work is done.
const TODO_BRIEFING: &str = "\n\n\
When you keep a todo list, it shows over my composer: mark each item completed as soon as you finish it, not in a batch at the end, \
and before ending your turn finish or cancel what's left, so the list never shows work that's already done.";

/// The line on the master's `tell_master` tool briefings carried while there was a master, still
/// taken off the first prompts older Junctions put the briefing in.
const MASTER_BRIEFING: &str = " \
When you're blocked, or finish something Junction's master session should know about, tell it with the `junction` MCP's `tell_master` tool (in code mode: `tools.junction.tell_master`).";

/// Between the briefing and the prompt in first prompts older Junctions sent.
const BRIEFING_END: &str = "\n\n---\n\n";

/// The briefing for a session in `dir`: `BRIEFING`, the other tools' lines (`react`'s while
/// `reactions` are on), and `BUILD_BRIEFING` when `dir` is a Junction checkout. A folder without
/// a checkout gets `NO_CHECKOUT_BRIEFING` and `react`'s line.
fn briefing(dir: &Path, reactions: bool) -> String {
    let react = if reactions { REACT_BRIEFING } else { "" };
    if super::session_folders::owns(&dir.to_string_lossy()) {
        return format!("{NO_CHECKOUT_BRIEFING}{react}{TODO_BRIEFING}");
    }
    let build = if self_update::builds_updates(dir) { BUILD_BRIEFING } else { "" };
    format!("{BRIEFING}{PR_BRIEFING}{RETRACT_BRIEFING}{react}{TODO_BRIEFING}{build}")
}

/// The briefing's synthetic message, sent ahead of the first prompt `prompt_id`. Its id comes
/// from the prompt's, so sending the two again doesn't brief twice. No description, so the
/// timeline doesn't show it; no resume, so it waits for the prompt, which is delivered with it
/// (both steer, promoted in the order sent).
fn briefing_body(prompt_id: &str, dir: &Path, reactions: bool) -> Value {
    json!({
        "id": format!("{prompt_id}_briefing"),
        "text": briefing(dir, reactions),
        "metadata": { "source": "junction", "kind": "briefing" },
        "delivery": "steer",
        "resume": false,
    })
}

/// Sends the briefing to `session`, in `dir`, for its first prompt `prompt_id`, which goes next.
pub fn send_briefing(server: &opencode_kit::client::Server, session: &str, prompt_id: &str, dir: &Path, reactions: bool) -> Result<(), String> {
    server.write("POST", &format!("/api/session/{session}/synthetic"), Some(briefing_body(prompt_id, dir, reactions))).map(|_| ()).map_err(|e| format!("briefing {session}: {e}"))
}

/// A user message's text as the chat shows it: without the briefing, which older Junctions put
/// ahead of a first prompt (or, before that, after it).
pub fn unbriefed(text: &str) -> &str {
    for briefing in [BRIEFING, BRIEFING_BEFORE_ONE_LINE] {
        if let Some(rest) = text.strip_prefix(briefing) {
            // Briefings from before `suggest_pr` or `tell_master` lack their lines.
            let rest = rest.strip_prefix(PR_BRIEFING).unwrap_or(rest);
            let rest = rest.strip_prefix(RETRACT_BRIEFING).unwrap_or(rest);
            let rest = rest.strip_prefix(MASTER_BRIEFING).unwrap_or(rest);
            let rest = rest.strip_prefix(TODO_BRIEFING).unwrap_or(rest);
            let rest = rest.strip_prefix(BUILD_BRIEFING).unwrap_or(rest);
            return rest.strip_prefix(BRIEFING_END).unwrap_or(rest).trim_start();
        }
    }
    text.trim_end().strip_suffix(BRIEFING_BEFORE_ONE_LINE).map_or(text, str::trim_end)
}

/// Why a session that isn't Junction's can't use the tool.
pub const NOT_JUNCTION: &str = "Only sessions started from a ticket in Junction can suggest commits. Commit with git as you normally would.";

pub fn tools() -> Vec<McpTool> {
    let schema = json!({
        "type": "object",
        "properties": {
            "message": {
                "type": "string",
                "description": "The commit message: one line, no body. Only the first line is kept."
            },
            "files": {
                "type": "array",
                "items": { "type": "string" },
                "minItems": 1,
                "description": "The files to commit, relative to the repository's root (absolute paths inside it work too). Only files with uncommitted changes."
            }
        },
        "required": ["message", "files"]
    });
    vec![McpTool::new(TOOL, DESCRIPTION, schema)]
}

/// The message a suggestion keeps: the first non-empty line of what the agent sent, so a body
/// written anyway doesn't land in the commit.
pub fn subject(message: &str) -> &str {
    message.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("")
}

/// A call's arguments: its message (`subject`) and files.
pub fn parse(args: &Value) -> Result<(String, Vec<String>), String> {
    let message = args["message"].as_str().map(subject).filter(|m| !m.is_empty()).ok_or("`message` is missing or empty.")?;
    let files: Vec<String> = match &args["files"] {
        Value::Array(list) => list.iter().map(|f| f.as_str().map(str::to_owned).ok_or("`files` must be a list of paths.")).collect::<Result<_, _>>()?,
        _ => return Err("`files` must be a list of paths.".into()),
    };
    Ok((message.to_owned(), files))
}

/// What a call from `session` (a recorded root) in `directory` suggests, checked against git:
/// every file must have changes. Blocking (git).
pub fn suggest(directory: &str, session: &str, args: &Value, now: i64) -> Result<CommitSuggestion, String> {
    let (message, files) = parse(args)?;
    let dir = Path::new(directory);
    let files = git::relative(dir, &files)?;
    let (diff, changed) = git::diff(dir, &files)?;
    // A folder given as a path counts when something under it changed.
    let unchanged: Vec<&str> = files.iter().filter(|f| !changed.iter().any(|c| c == *f || c.starts_with(&format!("{f}/")))).map(String::as_str).collect();
    if !unchanged.is_empty() {
        return Err(format!("No uncommitted changes in: {}. Suggest only files with changes.", unchanged.join(", ")));
    }
    Ok(CommitSuggestion { id: 0, session: session.to_owned(), directory: directory.to_owned(), message, files: changed, fingerprint: git::fingerprint(&diff), created_at: now, state: CommitState::Pending })
}

/// What the agent is told once it's suggested: with its id once stored, for
/// `retract_suggestion`.
pub fn reply(c: &CommitSuggestion) -> String {
    let n = c.files.len();
    let id = if c.id > 0 { format!(" (suggestion id {}, for `retract_suggestion` if these files change before the user commits)", c.id) } else { String::new() };
    format!(
        "Suggested to the user{id}: a commit of {n} file{} ({}). They review it in Junction and commit it themselves. Don't commit these changes; suggest the next group or carry on.",
        if n == 1 { "" } else { "s" },
        c.files.join(", ")
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::sources::git::tests::Repo;

    #[test]
    fn arguments_need_a_message_and_a_list_of_files() {
        assert_eq!(parse(&json!({"message": " Fix it ", "files": ["a"]})), Ok(("Fix it".into(), vec!["a".into()])));
        assert_eq!(parse(&json!({"message": "\n Fix it \n\nBecause reasons.", "files": ["a"]})), Ok(("Fix it".into(), vec!["a".into()])));
        assert!(parse(&json!({"message": "", "files": ["a"]})).is_err());
        assert!(parse(&json!({"message": " \n ", "files": ["a"]})).is_err());
        assert!(parse(&json!({"files": ["a"]})).is_err());
        assert!(parse(&json!({"message": "x", "files": "a"})).is_err());
        assert!(parse(&json!({"message": "x", "files": [1]})).is_err());
    }

    /// A first prompt as Junctions before `send_briefing` sent it: the briefing leading its text.
    pub fn briefed(text: &str, dir: &Path) -> String {
        format!("{}{BRIEFING_END}{text}", briefing(dir, false))
    }

    #[test]
    fn a_session_is_briefed_on_reactions_while_theyre_on() {
        let p = briefing(Path::new("/nowhere"), true);
        assert!(p.contains("tools.junction.react"), "{p}");
        assert!(!briefing(Path::new("/nowhere"), false).contains("react"));
    }

    #[test]
    fn a_session_is_briefed_on_suggesting_commits() {
        let elsewhere = Repo::new("briefed");
        let p = briefing(&elsewhere.0, false);
        assert!(p.starts_with("## Committing in Junction"), "{p}");
        assert!(p.contains("tools.junction.suggest_commit") && p.contains("without being asked"));
        assert!(p.contains("tools.junction.suggest_pr"), "{p}");
        assert!(p.contains("tools.junction.retract_suggestion"), "{p}");
        assert!(p.contains("mark each item completed"), "{p}");
        assert!(!p.contains("tell_master"), "{p}");
        assert!(!p.contains("install_build"), "only a Junction checkout builds: {p}");
    }

    #[test]
    fn a_session_without_a_checkout_isnt_briefed_on_commits() {
        let dir = super::super::session_folders::root().join("briefed-no-checkout");
        let p = briefing(&dir, true);
        assert!(p.starts_with("## Working in Junction") && p.contains("no git repository"), "{p}");
        assert!(!p.contains("tools.junction.suggest_commit") && !p.contains("tools.junction.suggest_pr"), "{p}");
        assert!(p.contains("tools.junction.react") && p.contains("mark each item completed"), "{p}");
    }

    #[test]
    fn a_session_in_junctions_main_checkout_is_briefed_on_building_it() {
        let c = self_update::tests::checkouts("briefed-build");
        let p = briefing(&c.main.0, true);
        assert!(p.contains("tools.junction.suggest_commit") && p.contains("tools.junction.install_build"), "{p}");
        let wt = briefing(&c.worktree, true);
        assert!(wt.contains("tools.junction.suggest_commit") && !wt.contains("install_build"), "a worktree isn't: {wt}");
    }

    #[test]
    fn the_briefing_is_a_hidden_synthetic_ahead_of_the_prompt() {
        let b = briefing_body("msg_1", Path::new("/nowhere"), true);
        assert_eq!(b["id"], "msg_1_briefing", "the same id each time the prompt is sent");
        assert!(b.get("description").is_none(), "the timeline shows a synthetic only with one");
        assert_eq!((b["resume"].as_bool(), b["delivery"].as_str()), (Some(false), Some("steer")), "it waits for the prompt and goes with it");
        assert!(b["text"].as_str().unwrap().starts_with("## Committing in Junction"));
        let shown = opencode_kit::model::parse_message(&json!({ "id": b["id"], "type": "synthetic", "text": b["text"], "metadata": b["metadata"] }));
        assert!(shown.is_none(), "the chat doesn't show it: {shown:?}");
    }

    #[test]
    fn the_chat_shows_a_briefed_prompt_as_typed() {
        let elsewhere = Repo::new("unbriefed");
        assert_eq!(unbriefed(&briefed("Add a copy button", &elsewhere.0)), "Add a copy button");
        assert_eq!(unbriefed(&briefed("Add a copy button", Path::new(env!("CARGO_MANIFEST_DIR")))), "Add a copy button");
        assert_eq!(unbriefed(&format!("Add a copy button\n\n{BRIEFING_BEFORE_ONE_LINE}\n")), "Add a copy button", "as an older Junction sent it");
        assert_eq!(unbriefed(&format!("{BRIEFING_BEFORE_ONE_LINE}{BUILD_BRIEFING}{BRIEFING_END}Add a copy button")), "Add a copy button", "from before suggest_pr");
        assert_eq!(unbriefed(&format!("{BRIEFING_BEFORE_ONE_LINE}{PR_BRIEFING}{BRIEFING_END}Add a copy button")), "Add a copy button", "from before one-line messages");
        assert_eq!(unbriefed(&format!("{BRIEFING}{PR_BRIEFING}{BUILD_BRIEFING}{BRIEFING_END}Add a copy button")), "Add a copy button", "from before tell_master");
        assert_eq!(unbriefed(&format!("{BRIEFING}{PR_BRIEFING}{RETRACT_BRIEFING}{MASTER_BRIEFING}{BRIEFING_END}Add a copy button")), "Add a copy button", "from while there was a master");
        assert_eq!(unbriefed("Add a copy button"), "Add a copy button");
    }

    #[test]
    fn a_suggestion_takes_files_with_changes_and_refuses_ones_without() {
        let r = Repo::new("suggest");
        r.write("a.txt", "changed\n");
        r.write("src/new.rs", "fn main() {}\n");
        let dir = r.0.to_str().unwrap();
        let abs = r.0.join("a.txt").to_string_lossy().into_owned();
        let c = suggest(dir, "ses_1", &json!({"message": "Change a", "files": [abs, "src"]}), 5).unwrap();
        assert_eq!(c.files, ["a.txt", "src/new.rs"], "relative, and a folder becomes its changed files");
        assert_eq!((c.session.as_str(), c.created_at, c.state.clone()), ("ses_1", 5, CommitState::Pending));
        assert_eq!(git::freshness(&r.0, &c.files, &c.fingerprint), Ok(git::Freshness::Same));
        assert!(reply(&c).contains("2 files (a.txt, src/new.rs)"));
        assert!(!reply(&c).contains("suggestion id"), "unstored: no id");
        assert!(reply(&CommitSuggestion { id: 12, ..c.clone() }).contains("suggestion id 12"));

        let e = suggest(dir, "ses_1", &json!({"message": "Change b", "files": ["a.txt", "b.txt", "nope.txt"]}), 5).unwrap_err();
        assert!(e.contains("b.txt, nope.txt"), "{e}");
    }
}
