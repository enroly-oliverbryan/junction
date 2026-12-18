//! Master's tools on the `junction` client MCP (`docs/MASTER.md`, Tools): `list_sessions`,
//! `start_session`, `send_prompt`, `read_session`, `stop_session`, `close_session` and
//! `answer_question`; PR
//! watching's `list_watches` and `set_watch`; and `notify_user`. Listed
//! only on Master's folder's connection (`opencode_live`'s `mcp`) and answered only for the
//! recorded Master session (its subagents count as it). Each call runs on its own thread, reads
//! the store on its own connection and OpenCode directly; what the UI or the live thread must
//! act on comes back as an `Effect`. Master reads any session but acts only on its own
//! (`Owner::ByMaster`).

use std::collections::HashMap;
use std::fmt::Write as _;

use opencode_kit::client::{Prompt, Server};
use opencode_kit::client_mcp::McpTool;
use opencode_kit::client::AutomationEndpoint;
use opencode_kit::model::{AutomationInfo, Delivery, FieldKind, Message, NoticeKind, Part, Pending, parse_messages};
use serde_json::{Value, json};

use super::context_tool::{self, Reads};
use super::opencode::StartRequest;
use super::opencode_live::LiveSession;
use crate::model::{AgentSession, Owner, PullRequest, SessionState, Ticket};
use crate::settings::{Checkout, ModelChoice, Settings};
use crate::store::Store;

pub const LIST: &str = "list_sessions";
pub const START: &str = "start_session";
pub const SEND: &str = "send_prompt";
pub const READ: &str = "read_session";
pub const STOP: &str = "stop_session";
pub const CLOSE: &str = "close_session";
pub const ANSWER: &str = "answer_question";
pub const WATCHES: &str = "list_watches";
pub const SET_WATCH: &str = "set_watch";
pub const NOTIFY: &str = "notify_user";
pub const CREATE_AUTOMATION: &str = "create_automation";
pub const LIST_AUTOMATIONS: &str = "list_automations";
pub const UPDATE_AUTOMATION: &str = "update_automation";
pub const DELETE_AUTOMATION: &str = "delete_automation";
pub const RUN_AUTOMATION: &str = "run_automation_now";
pub const NAMES: [&str; 15] = [LIST, START, SEND, READ, STOP, CLOSE, ANSWER, WATCHES, SET_WATCH, CREATE_AUTOMATION, LIST_AUTOMATIONS, UPDATE_AUTOMATION, DELETE_AUTOMATION, RUN_AUTOMATION, NOTIFY];

pub const INSTRUCTIONS: &str = "This server's tools are Master's: `list_sessions` and `read_session` to see Junction's sessions; \
`start_session`, `send_prompt`, `stop_session`, `close_session` and `answer_question` to act on the sessions you started. Junction wakes you when one of them ends a run: never poll. \
`list_watches` and `set_watch` see and steer PR watching. `create_automation`, `list_automations`, `update_automation`, `delete_automation` and `run_automation_now` \
manage the user's scheduled automations. Your replies don't notify the user: `notify_user` does, for what needs them.";

/// `notify_user`'s title and message stay about this long.
const TITLE_CHARS: usize = 60;
const NOTIFY_CHARS: usize = 300;

pub const NOT_MASTER: &str = "Only Junction's Master session can use this tool.";

/// `read_session`'s messages by default, and at most.
const READ_DEFAULT: usize = 20;
const READ_MAX: usize = 100;
/// `read_session`'s answer stays about this long (the newest kept), each message's text, and a
/// latest reply alone.
const READ_CHARS: usize = 24_000;
const MESSAGE_CHARS: usize = 2_000;
const REPLY_CHARS: usize = 8_000;

pub fn tools() -> Vec<McpTool> {
    let session = json!({ "type": "string", "description": "The session's id (ses_…), as `list_sessions` gives it." });
    vec![
        McpTool::new(
            LIST,
            "Every session Junction records: yours (started by you) and the user's own, each with its id, title, ticket, checkout and folder, \
live state (running, finished, waiting on a question or a permission, errored, idle), the questions it waits on with their ids, \
and the OpenCode automations it or its subagents set up. No arguments.",
            json!({ "type": "object", "properties": {} }),
        ),
        McpTool::new(
            START,
            "Start a session with an objective, as the user's Start agent dialog does: in one of the user's checkouts (by name), optionally in a new worktree of it, \
on a Jira ticket (it reads the ticket first and the ticket moves as the user's settings say), on a model. Without `checkout` it starts in a new empty folder with no repository. \
It shows on the user's board as yours, and Junction wakes you when its run ends. The objective is its first prompt: make it self-contained.",
            json!({
                "type": "object",
                "properties": {
                    "objective": { "type": "string", "description": "The session's first prompt: what to do, why, and what done looks like." },
                    "checkout": { "type": "string", "description": "A checkout's name (or path) from the user's Junction settings. Leave out for a new empty folder." },
                    "ticket": { "type": "string", "description": "A Jira ticket's key, e.g. LUM-12, to start it on the ticket." },
                    "worktree": { "type": "boolean", "description": "With `checkout`: work in a new worktree of it (default false)." },
                    "model": { "type": "string", "description": "provider/model, e.g. anthropic/claude-sonnet-4-5. Default: the model the user last started a session with." }
                },
                "required": ["objective"]
            }),
        ),
        McpTool::new(
            SEND,
            "Send a prompt to one of your sessions, as the user's composer does. It starts a run when the session is idle; while it runs it's steered into the run, \
or with `queue: true` waits for the run to end.",
            json!({
                "type": "object",
                "properties": {
                    "session": session,
                    "text": { "type": "string", "description": "The prompt." },
                    "queue": { "type": "boolean", "description": "Wait for a running turn to end instead of steering into it (default false)." }
                },
                "required": ["session", "text"]
            }),
        ),
        McpTool::new(
            READ,
            "A session's latest reply in full, or with `messages` its recent messages, oldest first, as compact text (who spoke, what they said, the tools called). Any session Junction records.",
            json!({
                "type": "object",
                "properties": {
                    "session": session,
                    "messages": { "type": "integer", "minimum": 1, "maximum": READ_MAX, "description": format!("Read this many recent messages instead of the latest reply (default {READ_DEFAULT} when given as 0).") }
                },
                "required": ["session"]
            }),
        ),
        McpTool::new(
            STOP,
            "Stop one of your sessions' run and the background jobs (shells, subagents) it left going.",
            json!({ "type": "object", "properties": { "session": session }, "required": ["session"] }),
        ),
        McpTool::new(
            CLOSE,
            "Close one of your sessions once its work is done, so it leaves the user's lists: stops its run and background jobs, deletes the OpenCode automations it or its \
subagents set up, archives it in OpenCode (where it can still be found), and removes the worktree Junction made for it when that has no uncommitted changes \
(its branch and commits stay). A worktree with uncommitted changes is left in place and reported. Junction no longer records the session after this.",
            json!({ "type": "object", "properties": { "session": session }, "required": ["session"] }),
        ),
        McpTool::new(
            ANSWER,
            "Answer a question one of your sessions asked (its id from the note that woke you, or `list_sessions`). Give `answer` for a question with one field, \
else `answers` by field key. A choice can be given by its label or its value; a multiple choice as a list.",
            json!({
                "type": "object",
                "properties": {
                    "question": { "type": "string", "description": "The question's id." },
                    "answer": { "description": "The answer, for a question with one field." },
                    "answers": { "type": "object", "description": "Answers by field key." }
                },
                "required": ["question"]
            }),
        ),
        McpTool::new(
            WATCHES,
            "PR watching, which wakes the session working on one of the user's open pull requests when review feedback comes in, CI fails, it conflicts, or it's merged or closed. \
Lists each of the user's open pull requests with its watch (watching, not watching, paused after too many wakes in a row with no prompt from the user, or watching with no session to wake), \
its wakes in a row, the session it last woke and what woke it. No arguments.",
            json!({ "type": "object", "properties": {} }),
        ),
        McpTool::new(
            SET_WATCH,
            "Watch, stop watching or resume a paused watch on one of the user's open pull requests (any of them, not only your sessions'), as the eye in its ticket's details does: \
the eye shows your change. Junction never starts a session for it: a watch wakes the session already working on the pull request.",
            json!({
                "type": "object",
                "properties": {
                    "pr": { "type": "string", "description": "The pull request: its URL, owner/repo#number, or #number when that's unambiguous." },
                    "action": { "type": "string", "enum": ["watch", "stop", "resume"], "description": "watch and resume both watch it and count its wakes afresh." }
                },
                "required": ["pr", "action"]
            }),
        ),
        McpTool::new(
            CREATE_AUTOMATION,
            "Create one of Junction's automations: a prompt that runs on a schedule, each run in a fresh session, unattended. It's saved pending the user's approval \
(they review it in Settings › Automations and get a toast); nothing runs until they approve. Write the prompt self-contained, as for `start_session`: each run starts with no memory \
of earlier ones, so say how it tells what's already done. The allow-list is what a run may do without asking (OpenCode permission rules: `action` such as edit, shell, \
webfetch, or an MCP tool's name such as jira_addCommentToJiraIssue, and `resource`, with * wildcards). Keep it to what the prompt needs, naming outward actions (comments, \
mentions) explicitly; anything else waits for the user's permission. Times are the user's local time; never show them cron.",
            json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "A short name the user will recognise, e.g. \"Ticket reproduction triage\"." },
                    "prompt": { "type": "string", "description": "Each run's prompt." },
                    "schedule": { "type": "object", "description": "{\"every\": \"2 hours\"} (at least 5 minutes), {\"at\": \"09:00\", \"days\": \"weekdays\"} (days: daily, weekdays, weekends, or a list such as [\"mon\", \"thu\"]; default daily), or {\"once\": \"2026-12-19T09:00\"}." },
                    "checkout": { "type": "string", "description": "A checkout's name from the user's settings. Leave out for a folder of its own with no repository." },
                    "worktree": { "type": "boolean", "description": "With `checkout`: runs work in a worktree of their own, made on approval and shared by every run (default false)." },
                    "model": { "type": "string", "description": "provider/model. Default: the model the user last started a session with." },
                    "allow": { "type": "array", "items": { "type": "object", "properties": { "action": { "type": "string" }, "resource": { "type": "string" } }, "required": ["action"] }, "description": "What runs may do without asking; resource defaults to *." }
                },
                "required": ["name", "prompt", "schedule"]
            }),
        ),
        McpTool::new(
            LIST_AUTOMATIONS,
            "The user's automations: each one's id, name, whether it's pending approval, active, paused or failing, schedule, where it runs, next and last run, \
allow-list, prompt and recent runs (their session ids, for `read_session`). No arguments.",
            json!({ "type": "object", "properties": {} }),
        ),
        McpTool::new(
            UPDATE_AUTOMATION,
            "Change an automation: any of name, prompt, schedule, model and allow-list (as `create_automation` takes them), and `state` to pause or resume it. Changing the prompt \
or allow-list puts it back to pending the user's approval, paused until then. Its checkout and worktree are fixed once approved.",
            json!({
                "type": "object",
                "properties": {
                    "id": { "type": "integer", "description": "Its id, from `list_automations`." },
                    "name": { "type": "string" },
                    "prompt": { "type": "string" },
                    "schedule": { "type": "object" },
                    "model": { "type": "string" },
                    "allow": { "type": "array", "items": { "type": "object" } },
                    "checkout": { "type": "string", "description": "Only before it's approved." },
                    "worktree": { "type": "boolean", "description": "Only before it's approved." },
                    "state": { "type": "string", "enum": ["pause", "resume"] }
                },
                "required": ["id"]
            }),
        ),
        McpTool::new(
            DELETE_AUTOMATION,
            "Delete an automation for good, with its runs' sessions and its worktree. Only when the user asks.",
            json!({ "type": "object", "properties": { "id": { "type": "integer" } }, "required": ["id"] }),
        ),
        McpTool::new(
            RUN_AUTOMATION,
            "Run an approved automation once now, off its schedule (its schedule doesn't move). Junction tells you only if the run fails; read it with `read_session`.",
            json!({ "type": "object", "properties": { "id": { "type": "integer" } }, "required": ["id"] }),
        ),
        McpTool::new(
            NOTIFY,
            "Post the user a system notification; a click opens your chat. Your replies alone don't notify them (they see an unread dot on your button), so use this when \
something needs them: a session is done with what they asked, something failed that you can't fix, or you need a decision. Not for routine progress. \
Shown only while Junction isn't the app in front, and as their notification settings allow.",
            json!({
                "type": "object",
                "properties": {
                    "title": { "type": "string", "description": format!("A few words (about {TITLE_CHARS} characters at most).") },
                    "message": { "type": "string", "description": format!("One or two sentences (about {NOTIFY_CHARS} characters at most).") }
                },
                "required": ["message"]
            }),
        ),
    ]
}

/// What a call asks of the UI or the live thread, besides its answer.
#[derive(Debug)]
pub enum Effect {
    /// Stop the session's run and its jobs (`LiveCommand::Stop`).
    Stop(String),
    /// For the UI, as the worker would send it: the recorded sessions after a start, a ticket
    /// moved.
    Sync(crate::sync::Event),
    /// Master sent the session's latest prompt (a start's first, or `send_prompt`).
    Prompted(String),
    /// Post the user a notification that opens Master's chat (`notify_user`).
    Notify { title: String, message: String },
}

/// Where a call reads from: the store and Jira (`reads`), OpenCode, and the recorded sessions'
/// live state as the live thread has it.
pub struct Env {
    pub reads: Reads,
    pub server: Option<Server>,
    pub live: Vec<LiveSession>,
}

/// The caller (`root`: the calling session's recorded root) is the recorded Master.
pub fn check_caller(root: Option<&str>, sessions: &[AgentSession]) -> Result<(), &'static str> {
    match root.and_then(|r| sessions.iter().find(|s| s.id == r)) {
        Some(s) if s.is_master() => Ok(()),
        _ => Err(NOT_MASTER),
    }
}

/// Answers Master's tool `name`, called by `root`. Blocking.
pub fn handle(name: &str, args: &Value, root: Option<&str>, env: &Env, effect: &dyn Fn(Effect)) -> Result<String, String> {
    let path = env.reads.store.as_deref().ok_or("Junction's cache isn't on disk.")?;
    let store = Store::open(path).map_err(|e| format!("Junction's cache: {e}"))?;
    let sessions = store.agent_sessions().map_err(|e| format!("Junction's cache: {e}"))?;
    check_caller(root, &sessions)?;
    match name {
        LIST => {
            let automations = env.server.as_ref().map(|s| automations_by_root(s, &sessions)).unwrap_or_default();
            Ok(render_list(&sessions, &env.live, &automations))
        }
        READ => {
            let s = target(args, &sessions, false)?;
            let server = env.server.as_ref().ok_or("OpenCode isn't connected.")?;
            let n = args["messages"].as_u64().map(|n| if n == 0 { READ_DEFAULT } else { (n as usize).min(READ_MAX) });
            let limit = n.unwrap_or(READ_DEFAULT);
            let v = server.read(&format!("/api/session/{}/message?limit={limit}&order=desc", s.id)).map_err(|e| format!("reading {}: {e}", s.id))?;
            let messages = parse_messages(&v);
            Ok(match n {
                Some(_) => render_transcript(s, &messages),
                None => match last_reply(&messages) {
                    Some(r) => format!("# {} ({})\n\n{}", s.title, s.id, clip(&r, REPLY_CHARS)),
                    None => format!("# {} ({})\n\nNo reply yet.", s.title, s.id),
                },
            })
        }
        SEND => {
            let s = target(args, &sessions, true)?;
            let text = args["text"].as_str().map(str::trim).filter(|t| !t.is_empty()).ok_or("`text` is missing or empty.")?;
            let server = env.server.as_ref().ok_or("OpenCode isn't connected.")?;
            let queue = args["queue"].as_bool().unwrap_or(false);
            let prompt = Prompt {
                id: Some(opencode_kit::client::message_id()),
                text: text.to_owned(),
                display_text: Some(text.to_owned()),
                delivery: queue.then_some(Delivery::Queue),
                ..Prompt::default()
            };
            server.send(&s.id, &prompt).map_err(|e| format!("sending to {}: {e}", s.id))?;
            effect(Effect::Prompted(s.id.clone()));
            Ok(format!("Sent to {} ({}). Junction wakes you when its run ends.", s.title, s.id))
        }
        STOP => {
            let s = target(args, &sessions, true)?;
            effect(Effect::Stop(s.id.clone()));
            Ok(format!("Stopping {} ({}): its run and the background jobs it left.", s.title, s.id))
        }
        ANSWER => answer(args, &sessions, env),
        CLOSE => {
            let s = target(args, &sessions, true)?;
            let server = env.server.as_ref().ok_or("OpenCode isn't connected.")?;
            close(s, server, &store, env, &sessions, effect)
        }
        WATCHES => {
            let prs = store.prs().map_err(|e| format!("Junction's cache: {e}"))?;
            let rows = store.pr_watch_rows().map_err(|e| format!("Junction's cache: {e}"))?;
            Ok(render_watches(&prs, &rows, &Settings::stored(&store).pr_watch, &sessions))
        }
        SET_WATCH => {
            let prs = store.prs().map_err(|e| format!("Junction's cache: {e}"))?;
            let pr = find_pr(args["pr"].as_str().unwrap_or_default(), &prs)?;
            let (watch, done) = match args["action"].as_str() {
                Some("watch") => (true, "Watching"),
                Some("resume") => (true, "Resumed watching"),
                Some("stop") => (false, "Stopped watching"),
                _ => return Err("`action` is watch, stop or resume.".into()),
            };
            store.set_pr_watch(&pr.id, Some(watch)).map_err(|e| format!("Junction's cache: {e}"))?;
            if let Ok(rows) = store.pr_watch_rows() {
                effect(Effect::Sync(crate::sync::Event::PrWatch(rows)));
            }
            Ok(format!("{done} #{} \"{}\" ({}).", pr.number, pr.title, pr.url))
        }
        NOTIFY => {
            let message = args["message"].as_str().map(str::trim).filter(|m| !m.is_empty()).ok_or("`message` is missing or empty.")?;
            let title = args["title"].as_str().map(str::trim).filter(|t| !t.is_empty()).unwrap_or("Master");
            effect(Effect::Notify { title: clip(title, TITLE_CHARS), message: clip(message, NOTIFY_CHARS) });
            Ok("Posted, if Junction isn't the app in front and the user's notification settings allow it.".into())
        }
        START => start(args, &store, env, effect),
        CREATE_AUTOMATION | LIST_AUTOMATIONS | UPDATE_AUTOMATION | DELETE_AUTOMATION | RUN_AUTOMATION => automation(name, args, &store, env, effect),
        _ => Err(format!("Unknown tool: {name}")),
    }
}

/// The recorded session `args.session` names; only one of Master's own when `acting`.
fn target<'a>(args: &Value, sessions: &'a [AgentSession], acting: bool) -> Result<&'a AgentSession, String> {
    let id = args["session"].as_str().map(str::trim).filter(|s| !s.is_empty()).ok_or("`session` is missing.")?;
    let s = sessions.iter().find(|s| s.id == id).ok_or_else(|| format!("{id} isn't a session Junction records. `list_sessions` lists them."))?;
    if s.is_master() {
        return Err("That's you.".into());
    }
    if acting && !s.by_master() {
        return Err(format!("{} ({id}) is the user's own session: you can read it, but act only on sessions you started. The user can hand it to you.", s.title));
    }
    Ok(s)
}

/// The OpenCode automations each recorded session set up, by session: those it created, and its
/// subagents' (found up their parents). Empty when the server has no automations API.
pub fn automations_by_root(server: &Server, sessions: &[AgentSession]) -> HashMap<String, Vec<AutomationInfo>> {
    let list = match server.list_automations() {
        Ok(AutomationEndpoint::Supported(list)) => list,
        Ok(AutomationEndpoint::Unsupported) => return HashMap::new(),
        Err(e) => {
            crate::log::error(format_args!("listing OpenCode's automations: {e}"));
            return HashMap::new();
        }
    };
    let roots: Vec<String> = sessions.iter().map(|s| s.id.clone()).collect();
    let mut by: HashMap<String, Vec<AutomationInfo>> = HashMap::new();
    for a in list {
        let Some(sid) = a.session_id.as_deref() else { continue };
        let root = if roots.iter().any(|r| r == sid) { Some(sid.to_owned()) } else { super::opencode_live::root_by_parents(server, sid, &roots) };
        if let Some(root) = root {
            by.entry(root).or_default().push(a);
        }
    }
    by
}

/// An automation in a line: its id, name, when it runs and whether it's active.
fn automation_line(a: &AutomationInfo) -> String {
    format!("OpenCode automation {} \"{}\": {}, {}", a.id, a.name, crate::chat::automation_schedule(&a.trigger).to_lowercase(), a.status.as_str())
}

/// `close_session`: stops `s`, deletes its automations, archives it, forgets it, and removes its
/// worktree when it's clean. What it did, in a few lines.
fn close(s: &AgentSession, server: &Server, store: &Store, env: &Env, sessions: &[AgentSession], effect: &dyn Fn(Effect)) -> Result<String, String> {
    let mut done = vec![format!("Closed {} ({}).", s.title, s.id)];
    let state = env.live.iter().find(|l| l.id == s.id).map(|l| l.state);
    if !matches!(state, Some(SessionState::Idle | SessionState::Finished) | None) {
        effect(Effect::Stop(s.id.clone()));
        done.push("Stopped its run and background jobs.".into());
    }
    let mine = automations_by_root(server, std::slice::from_ref(s)).remove(&s.id).unwrap_or_default();
    for a in &mine {
        match server.delete_automation(&a.id) {
            Ok(()) => done.push(format!("Deleted its {}.", automation_line(a))),
            Err(e) => done.push(format!("Couldn't delete its {} ({e}): it still runs.", automation_line(a))),
        }
    }
    server.archive(&s.id).map_err(|e| format!("archiving {}: {e}. Nothing else was changed{}.", s.id, if mine.is_empty() { "" } else { " but its automations" }))?;
    done.push("Archived it in OpenCode.".into());
    store.delete_agent_session(&s.id).map_err(|e| format!("Archived {}, but Junction couldn't forget it: {e}", s.id))?;
    if let Some((seq, sessions)) = crate::sync::read_sessions(store) {
        effect(Effect::Sync(crate::sync::Event::AgentSessions { seq, sessions }));
    }
    if let Some(name) = s.worktree_name() {
        // Another recorded session working in it keeps it.
        let shared = sessions.iter().any(|o| o.id != s.id && o.directory == s.directory);
        done.push(if shared { format!("Left its worktree {name}: another session works in it.") } else { remove_worktree(server, &s.directory, &name) });
    }
    Ok(done.join("\n"))
}

/// Removes the worktree at `dir` when it has no uncommitted changes; what happened, in a line.
fn remove_worktree(server: &Server, dir: &str, name: &str) -> String {
    let path = std::path::Path::new(dir);
    if !path.exists() {
        return format!("Its worktree {name} was already gone.");
    }
    let branch = super::git::branch(path).ok().flatten();
    match super::git::uncommitted(path) {
        Ok(files) if !files.is_empty() => {
            let shown: Vec<&str> = files.iter().take(5).map(String::as_str).collect();
            let more = if files.len() > shown.len() { format!(" and {} more", files.len() - shown.len()) } else { String::new() };
            format!("Left its worktree {name} ({dir}) in place: {} uncommitted file{} ({}{more}). Tell the user.", files.len(), if files.len() == 1 { "" } else { "s" }, shown.join(", "))
        }
        Err(e) => format!("Left its worktree {name} ({dir}) in place: couldn't read its changes ({e})."),
        Ok(_) => {
            let unpushed = super::git::unpushed(path).unwrap_or(0);
            let removed = server.resolve_location(dir).map_err(|e| e.to_string()).and_then(|l| server.remove_worktree(&l.project_id, dir).map_err(|e| e.to_string()));
            match removed {
                Err(e) => format!("Couldn't remove its worktree {name} ({dir}): {e}."),
                Ok(()) => {
                    let kept = match (branch, unpushed) {
                        (Some(b), 0) => format!(" Its branch {b} stays."),
                        (Some(b), n) => format!(" Its branch {b} stays, with {n} unpushed commit{}.", if n == 1 { "" } else { "s" }),
                        (None, _) => String::new(),
                    };
                    format!("Removed its worktree {name}.{kept}")
                }
            }
        }
    }
}

/// The user's open pull request `want` names: a URL, `owner/repo#n`, or `#n` / `n` when only
/// one has that number.
fn find_pr<'a>(want: &str, prs: &'a [PullRequest]) -> Result<&'a PullRequest, String> {
    let want = want.trim();
    if want.is_empty() {
        return Err("`pr` is missing.".into());
    }
    let open: Vec<&PullRequest> = prs.iter().filter(|p| super::pr_watch::watchable(p)).collect();
    let url = want.trim_end_matches('/');
    let found: Vec<&PullRequest> = if let Some(n) = want.trim_start_matches('#').parse::<u64>().ok().filter(|_| !want.contains('/')) {
        open.iter().copied().filter(|p| p.number == n).collect()
    } else {
        open.iter().copied().filter(|p| p.url.trim_end_matches('/').eq_ignore_ascii_case(url) || p.id.eq_ignore_ascii_case(want)).collect()
    };
    match found.as_slice() {
        [one] => Ok(one),
        [] => Err(format!("{want} isn't one of the user's open pull requests: only those can be watched. `list_watches` lists them.")),
        many => Err(format!("Several open pull requests are {want}: name one as owner/repo#number ({}).", many.iter().map(|p| p.id.as_str()).collect::<Vec<_>>().join(", "))),
    }
}

/// `list_watches`'s answer: the user's open pull requests, each with its watch.
pub fn render_watches(prs: &[PullRequest], rows: &[super::pr_watch::Row], on: &crate::settings::PrWatch, sessions: &[AgentSession]) -> String {
    let mut o = String::from("# PR watching\n");
    let kinds: Vec<&str> = [(on.feedback, "review feedback"), (on.ci, "failing CI"), (on.conflicts, "conflicts")].into_iter().filter(|(b, _)| *b).map(|(_, l)| l).collect();
    let kinds = match kinds.as_slice() {
        [] => "nothing but a merge or close".to_owned(),
        [one] => format!("{one}, and once on a merge or close"),
        [rest @ .., last] => format!("{} and {last}, and once on a merge or close", rest.join(", ")),
    };
    let _ = writeln!(
        o,
        "\nWatched pull requests wake their session for {kinds}. New pull requests are {} by default; a watch pauses after {}.\n",
        if on.default_on { "watched" } else { "not watched" },
        if on.pause_after == 0 { "no number of wakes".to_owned() } else { format!("{} wakes in a row with no prompt from the user", on.pause_after) },
    );
    let mut any = false;
    for pr in prs {
        let Some(standing) = super::pr_watch::standing(pr, rows, on) else { continue };
        any = true;
        let _ = write!(o, "- {} #{} \"{}\" ({}): {}", pr.id, pr.number, pr.title, pr.url, standing.label());
        if let Some(r) = rows.iter().find(|r| r.pr == pr.id) {
            if r.wakes > 0 {
                let _ = write!(o, ", {} wake{} in a row", r.wakes, if r.wakes == 1 { "" } else { "s" });
            }
            if let Some(id) = &r.session {
                let whose = match sessions.iter().find(|s| &s.id == id) {
                    Some(s) if s.by_master() => format!("your session {id} \"{}\"", s.title),
                    Some(s) => format!("the user's session {id} \"{}\"", s.title),
                    None => format!("session {id}, no longer recorded"),
                };
                let _ = write!(o, ", last woke {whose}");
                if !r.last_woke.is_empty() {
                    let _ = write!(o, " ({})", r.last_woke);
                }
            }
        }
        o.push('\n');
    }
    if !any {
        o.push_str("\nThe user has no open pull requests.");
    }
    o.trim_end().to_owned()
}

/// `s` cut to about `max` characters, on a character boundary, with an ellipsis.
pub fn clip(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", s[..i].trim_end()),
        None => s.to_owned(),
    }
}

/// The text of the newest assistant message that has any.
pub fn last_reply(messages: &[Message]) -> Option<String> {
    messages.iter().rev().find_map(|m| match m {
        Message::Assistant(a) => {
            let text: Vec<String> = a.parts.iter().filter_map(|p| if let Part::Text { text } = p { Some(text.as_cow().trim().to_owned()) } else { None }).filter(|t| !t.is_empty()).collect();
            (!text.is_empty()).then(|| text.join("\n\n"))
        }
        _ => None,
    })
}

/// A session's state as listed, from the live thread's view; "unknown" while it hasn't reported.
fn state_of(id: &str, live: &[LiveSession]) -> String {
    live.iter().find(|l| l.id == id).map_or_else(|| "unknown".to_owned(), |l| l.state.label().to_lowercase())
}

/// `list_sessions`'s answer: Markdown, Master's sessions first.
pub fn render_list(sessions: &[AgentSession], live: &[LiveSession], automations: &HashMap<String, Vec<AutomationInfo>>) -> String {
    let mut o = String::from("# Sessions\n");
    type Pick = fn(&AgentSession) -> bool;
    let groups: [(&str, Pick); 2] = [("Yours (started by you)", |s| s.by_master()), ("The user's own (read only)", |s| !s.by_master() && !s.is_master())];
    for (title, pick) in groups {
        let _ = writeln!(o, "\n## {title}");
        let mine: Vec<&AgentSession> = sessions.iter().filter(|s| pick(s)).collect();
        if mine.is_empty() {
            o.push_str("- none\n");
        }
        for s in mine {
            let mut line = format!("- {} \"{}\": {}", s.id, s.title, state_of(&s.id, live));
            if let Some(k) = s.ticket() {
                let _ = write!(line, ", ticket {k}");
            }
            let worktree = s.worktree_name().map(|w| format!(", worktree {w}")).unwrap_or_default();
            let _ = write!(line, ", in {}{worktree} ({})", s.checkout, s.directory);
            let _ = writeln!(o, "{line}");
            for p in live.iter().find(|l| l.id == s.id).map(|l| l.pending.as_slice()).unwrap_or_default() {
                let _ = writeln!(o, "  - {}", pending_line(p));
            }
            for a in automations.get(&s.id).map(Vec::as_slice).unwrap_or_default() {
                let _ = writeln!(o, "  - {}", automation_line(a));
            }
        }
    }
    o.trim_end().to_owned()
}

/// What a session waits on, in a line: a question with its id and fields, or a permission.
pub fn pending_line(p: &Pending) -> String {
    match p {
        Pending::Permission { action, resources, message, .. } => {
            let what = if message.trim().is_empty() { format!("{action} {}", resources.join(", ")) } else { message.trim().to_owned() };
            format!("waiting on the user's permission: {}", clip(what.trim(), 300))
        }
        Pending::Form { id, title, fields, .. } => {
            let mut l = format!("question {id}: {}", if title.is_empty() { "(untitled)" } else { title });
            for f in fields {
                let _ = write!(l, "\n    - field `{}`", f.key);
                let kind = match f.kind {
                    FieldKind::Text if f.options.is_empty() => "text",
                    FieldKind::Text => "one of",
                    FieldKind::Number => "number",
                    FieldKind::Boolean => "yes or no",
                    FieldKind::Multi => "any of",
                };
                let _ = write!(l, " ({kind})");
                if !f.title.is_empty() {
                    let _ = write!(l, ": {}", f.title);
                }
                if !f.description.is_empty() {
                    let _ = write!(l, " ({})", clip(&f.description, 300));
                }
                if !f.options.is_empty() {
                    let opts: Vec<String> = f.options.iter().map(|o| if o.description.is_empty() { o.label.clone() } else { format!("{} ({})", o.label, clip(&o.description, 120)) }).collect();
                    let _ = write!(l, "; options: {}", opts.join("; "));
                    if f.custom {
                        l.push_str("; or a custom answer");
                    }
                }
            }
            l
        }
    }
}

/// `answer_question`: the question among Master's sessions' pending ones, answered on the server.
fn answer(args: &Value, sessions: &[AgentSession], env: &Env) -> Result<String, String> {
    let id = args["question"].as_str().map(str::trim).filter(|s| !s.is_empty()).ok_or("`question` is missing.")?;
    let found = env.live.iter().find_map(|l| l.pending.iter().find(|p| p.id() == id).map(|p| (l.id.as_str(), p)));
    let Some((root, Pending::Form { session, directory, fields, .. })) = found else {
        return Err(format!("No question {id} is waiting. It may have been answered already: `list_sessions` shows what's waiting."));
    };
    let owner = sessions.iter().find(|s| s.id == root);
    if !owner.is_some_and(AgentSession::by_master) {
        return Err("That question is from one of the user's own sessions: leave it to them.".into());
    }
    let value = form_answer(fields, args)?;
    let server = env.server.as_ref().ok_or("OpenCode isn't connected.")?;
    server.reply_form_in(session, id, value, directory.as_deref()).map_err(|e| format!("answering {id}: {e}"))?;
    Ok(format!("Answered {id}."))
}

/// The answer the server takes for `fields` (as the chat's dock sends one): each field's value by
/// key, a choice by its option's value (Master may give the label), a multiple choice as a list.
pub fn form_answer(fields: &[opencode_kit::model::Field], args: &Value) -> Result<Value, String> {
    let given: serde_json::Map<String, Value> = match (&args["answers"], &args["answer"]) {
        (Value::Object(m), _) => m.clone(),
        (_, Value::Null) => return Err("Give `answer` (one field) or `answers` (by field key).".into()),
        (_, v) if fields.len() == 1 => [(fields[0].key.clone(), v.clone())].into_iter().collect(),
        _ => {
            let keys: Vec<&str> = fields.iter().map(|f| f.key.as_str()).collect();
            return Err(format!("This question has several fields: give `answers` by key ({}).", keys.join(", ")));
        }
    };
    let mut out = serde_json::Map::new();
    for f in fields {
        let Some(v) = given.get(&f.key) else {
            if f.required {
                return Err(format!("Field `{}` needs an answer.", f.key));
            }
            continue;
        };
        let option = |s: &str| -> Result<String, String> {
            let hit = f.options.iter().find(|o| o.value == s || o.label.eq_ignore_ascii_case(s));
            match hit {
                Some(o) => Ok(o.value.clone()),
                None if f.options.is_empty() || f.custom => Ok(s.to_owned()),
                None => Err(format!("`{s}` isn't one of field `{}`'s options: {}.", f.key, f.options.iter().map(|o| o.label.as_str()).collect::<Vec<_>>().join(", "))),
            }
        };
        let value = match f.kind {
            FieldKind::Multi => {
                let items: Vec<String> = match v {
                    Value::Array(a) => a.iter().map(|x| x.as_str().map(str::to_owned).unwrap_or_else(|| x.to_string())).collect(),
                    Value::String(s) => vec![s.clone()],
                    other => vec![other.to_string()],
                };
                Value::from(items.iter().map(|s| option(s)).collect::<Result<Vec<_>, _>>()?)
            }
            FieldKind::Boolean => match v {
                Value::Bool(b) => Value::Bool(*b),
                Value::String(s) => Value::Bool(matches!(s.to_lowercase().as_str(), "true" | "yes" | "y")),
                _ => return Err(format!("Field `{}` takes true or false.", f.key)),
            },
            FieldKind::Number => match v {
                Value::Number(_) => v.clone(),
                Value::String(s) => s.trim().parse::<f64>().map(Value::from).map_err(|_| format!("Field `{}` takes a number.", f.key))?,
                _ => return Err(format!("Field `{}` takes a number.", f.key)),
            },
            FieldKind::Text => {
                let s = v.as_str().map(str::to_owned).unwrap_or_else(|| v.to_string());
                Value::from(option(&s)?)
            }
        };
        out.insert(f.key.clone(), value);
    }
    Ok(Value::Object(out))
}

/// A transcript as `read_session` answers it: a line or paragraph per message, the briefing off
/// the first prompt, the newest kept when it's long.
pub fn render_transcript(s: &AgentSession, messages: &[Message]) -> String {
    let mut parts: Vec<String> = Vec::new();
    for m in messages {
        let line = match m {
            Message::User { text, .. } => format!("**User:** {}", clip(super::commit_tool::unbriefed(&text.as_cow()).trim(), MESSAGE_CHARS)),
            Message::Assistant(a) => {
                let texts: Vec<std::borrow::Cow<str>> = a.parts.iter().filter_map(|p| if let Part::Text { text } = p { Some(text.as_cow()) } else { None }).collect();
                let text: Vec<&str> = texts.iter().map(|t| t.trim()).filter(|t| !t.is_empty()).collect();
                let tools: Vec<&str> = a.parts.iter().filter_map(|p| if let Part::Tool(t) = p { Some(t.name.as_str()) } else { None }).collect();
                let mut l = String::from("**Agent:**");
                if !text.is_empty() {
                    let _ = write!(l, " {}", clip(&text.join("\n\n"), MESSAGE_CHARS));
                }
                if !tools.is_empty() {
                    let _ = write!(l, " [tools: {}]", tools.join(", "));
                }
                if let Some(e) = a.error() {
                    let _ = write!(l, " [error: {}]", clip(e, 300));
                }
                if text.is_empty() && tools.is_empty() && !a.has_error() {
                    continue;
                }
                l
            }
            Message::Note { text, failed, .. } => format!("**Shell:** {}{}", clip(text, 300), if *failed { " (failed)" } else { "" }),
            Message::Compaction(_) => "**Compacted:** the history before this was summarised.".into(),
            Message::Notice(n) => match &n.kind {
                NoticeKind::Text(t) => format!("**Notice:** {}", clip(t, MESSAGE_CHARS)),
                _ => continue,
            },
        };
        parts.push(line);
    }
    let head = format!("# {} ({}), {} message{}\n", s.title, s.id, parts.len(), if parts.len() == 1 { "" } else { "s" });
    // Newest last: drop the oldest until it fits.
    let mut total: usize = parts.iter().map(|p| p.len() + 2).sum();
    let mut dropped = 0;
    while total > READ_CHARS && dropped < parts.len() {
        total -= parts[dropped].len() + 2;
        dropped += 1;
    }
    let mut o = head;
    if dropped > 0 {
        let _ = writeln!(o, "({dropped} older messages left out for length)");
    }
    if parts.is_empty() {
        o.push_str("\nNo messages.");
    }
    for p in &parts[dropped..] {
        let _ = write!(o, "\n{p}\n");
    }
    o.trim_end().to_owned()
}

/// The checkout `args.checkout` names, by name or path; None (a new empty folder) when it's left
/// out.
fn checkout(args: &Value, checkouts: &[Checkout]) -> Result<Option<Checkout>, String> {
    let Some(want) = args["checkout"].as_str().map(str::trim).filter(|v| !v.is_empty()) else { return Ok(None) };
    let path = |p: &str| std::path::Path::new(p).components().collect::<std::path::PathBuf>();
    let found = checkouts.iter().find(|c| c.name.eq_ignore_ascii_case(want) || path(&c.path) == path(want));
    let names: Vec<&str> = checkouts.iter().map(|c| c.name.as_str()).collect();
    found.cloned().map(Some).ok_or_else(|| format!("No checkout named {want}. The user's checkouts: {}.", if names.is_empty() { "none".into() } else { names.join(", ") }))
}

/// `args.model` as `provider/id`; None for the user's last start's model.
fn model(args: &Value) -> Result<Option<ModelChoice>, String> {
    let Some(m) = args["model"].as_str().map(str::trim).filter(|v| !v.is_empty()) else { return Ok(None) };
    let (provider, id) = m.split_once('/').filter(|(p, i)| !p.is_empty() && !i.is_empty()).ok_or_else(|| format!("`model` takes provider/model, not {m}."))?;
    Ok(Some(ModelChoice { provider: provider.to_owned(), id: id.to_owned() }))
}

fn start(args: &Value, store: &Store, env: &Env, effect: &dyn Fn(Effect)) -> Result<String, String> {
    let objective = args["objective"].as_str().map(str::trim).filter(|p| !p.is_empty()).ok_or("`objective` is missing or empty.")?;
    let settings = Settings::stored(store);
    let checkout = checkout(args, &settings.checkouts)?;
    let worktree = checkout.is_some() && args["worktree"].as_bool().unwrap_or(false);
    let ticket = match args["ticket"].as_str().map(str::trim).filter(|k| !k.is_empty()) {
        None => None,
        Some(key) => Some(ticket(&env.reads, store, &key.to_uppercase())?),
    };
    let model = model(args)?.or_else(|| settings.agent_model.clone());
    let req = StartRequest { ticket, checkout, worktree, instructions: objective.to_owned(), model, files: Vec::new(), paths: Vec::new(), owner: Owner::ByMaster };
    let moves = settings.jira_moves.on.then(|| (crate::sync::Mover::new(env.reads.jira.clone(), env.reads.rt.clone()), settings.jira_moves.started.clone(), settings.columns.clone()));
    let emit = |e: crate::sync::Event| effect(Effect::Sync(e));
    let (session, sent) = crate::sync::start_and_move(store, &emit, req, moves)?;
    let mut answer = format!("Started session {} \"{}\" in {}.", session.id, session.title, session.directory);
    match sent {
        Ok(()) => {
            effect(Effect::Prompted(session.id.clone()));
            answer.push_str(" Junction wakes you when its run ends.");
        }
        Err(e) => {
            let _ = write!(answer, " Its first prompt didn't send ({e}): send it again with `send_prompt`.");
        }
    }
    Ok(answer)
}

/// Master's automation tools (`sources/automations.rs`). The UI hears of each change.
fn automation(name: &str, args: &Value, store: &Store, env: &Env, effect: &dyn Fn(Effect)) -> Result<String, String> {
    use super::automations as au;
    let now = chrono::Utc::now().timestamp();
    let id = || args["id"].as_i64().ok_or("`id` is missing: `list_automations` gives each one's.");
    let tell = |snap: Option<au::Snapshot>| {
        if let Some(s) = snap {
            effect(Effect::Sync(crate::sync::Event::Automations(Box::new(s))));
        }
    };
    let answer = match name {
        LIST_AUTOMATIONS => {
            let snap = au::snapshot(store, env.server.as_ref()).ok_or("Couldn't read the automations.")?;
            return Ok(au::render_list(&snap, now));
        }
        CREATE_AUTOMATION => {
            let a = au::from_args(args, &Settings::stored(store), now)?;
            let id = store.add_automation(&a).map_err(|e| format!("Junction's cache: {e}"))?;
            format!(
                "Saved \"{}\" (id {id}): {}, in {}. It waits for the user's approval in Settings › Automations (they got a toast); nothing runs until then. \
Tell them what it does and what it may do without asking.",
                a.name,
                a.schedule_label(),
                a.place()
            )
        }
        UPDATE_AUTOMATION => au::update(store, env.server.as_ref(), id()?, args, now)?,
        DELETE_AUTOMATION | RUN_AUTOMATION => {
            let id = id()?;
            let job = if name == DELETE_AUTOMATION { au::Job::Delete(id) } else { au::Job::RunNow(id) };
            let (done, _, snap) = au::run(store, job);
            tell(snap);
            if let Some((seq, sessions)) = crate::sync::read_sessions(store) {
                effect(Effect::Sync(crate::sync::Event::AgentSessions { seq, sessions }));
            }
            let done = done.ok_or_else(|| format!("No automation {id}: `list_automations` lists them."))?;
            return done.result.map(|what| format!("{what}: \"{}\".", done.name));
        }
        _ => return Err(format!("Unknown tool: {name}")),
    };
    tell(au::snapshot(store, env.server.as_ref()));
    Ok(answer)
}

/// Ticket `key` as a start needs it: the board's, else read from Jira.
fn ticket(reads: &Reads, store: &Store, key: &str) -> Result<Ticket, String> {
    if let Some(t) = store.tickets().unwrap_or_default().into_iter().find(|t| t.key == key) {
        return Ok(t);
    }
    match context_tool::read_ticket(reads, store, key) {
        context_tool::TicketRead::Jira(i) => Ok(Ticket {
            key: i.key,
            summary: i.summary,
            status: i.status,
            status_category: String::new(),
            issue_type: i.issue_type,
            priority: i.priority,
            flagged: false,
            updated: None,
            url: i.url,
            assignee: i.assignee,
            mine: false,
            description: i.description,
        }),
        context_tool::TicketRead::Board { ticket, .. } => Ok(*ticket),
        context_tool::TicketRead::Unread { error, .. } => Err(format!("Couldn't read {key}: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::SessionState;
    use opencode_kit::model::{Field, FieldOption};

    fn session(id: &str, owner: Owner) -> AgentSession {
        AgentSession { id: id.into(), ticket_key: "LUM-1".into(), title: format!("LUM-1: {id}"), checkout: "lumen".into(), directory: "/w/lumen".into(), owner, ..Default::default() }
    }

    #[test]
    fn only_the_recorded_master_may_call() {
        let sessions = vec![session("ses_1", Owner::User), session("ses_m", Owner::Master), session("ses_c", Owner::ByMaster)];
        assert_eq!(check_caller(Some("ses_m"), &sessions), Ok(()));
        assert_eq!(check_caller(Some("ses_c"), &sessions), Err(NOT_MASTER), "a session Master started gets nothing");
        assert_eq!(check_caller(Some("ses_1"), &sessions), Err(NOT_MASTER));
        assert_eq!(check_caller(None, &sessions), Err(NOT_MASTER), "nor a session Junction doesn't know");
    }

    #[test]
    fn master_reads_any_session_but_acts_only_on_its_own() {
        let sessions = vec![session("ses_1", Owner::User), session("ses_m", Owner::Master), session("ses_c", Owner::ByMaster)];
        let args = |id: &str| json!({ "session": id });
        assert!(target(&args("ses_1"), &sessions, false).is_ok());
        assert!(target(&args("ses_1"), &sessions, true).unwrap_err().contains("user's own"));
        assert!(target(&args("ses_c"), &sessions, true).is_ok());
        assert_eq!(target(&args("ses_m"), &sessions, false).unwrap_err(), "That's you.");
        assert!(target(&args("ses_x"), &sessions, false).unwrap_err().contains("list_sessions"));
    }

    fn form(fields: Vec<Field>) -> Pending {
        Pending::Form { id: "frm_1".into(), session: "ses_c".into(), directory: None, title: "Which store?".into(), fields, secret: None, kind: Some("question".into()) }
    }

    fn field(key: &str, kind: FieldKind, options: &[(&str, &str)], custom: bool) -> Field {
        Field {
            key: key.into(),
            title: format!("Pick {key}"),
            description: String::new(),
            kind,
            options: options.iter().map(|(v, l)| FieldOption { value: (*v).into(), label: (*l).into(), description: String::new() }).collect(),
            custom,
            required: true,
            min_items: None,
            max_items: None,
        }
    }

    #[test]
    fn the_list_puts_masters_sessions_first_with_their_questions() {
        let sessions = vec![session("ses_1", Owner::User), session("ses_m", Owner::Master), session("ses_c", Owner::ByMaster)];
        let live = vec![LiveSession {
            id: "ses_c".into(),
            title: String::new(),
            directory: String::new(),
            state: SessionState::WaitingInput,
            pending: vec![form(vec![field("store", FieldKind::Text, &[("pg", "Postgres"), ("dy", "DynamoDB")], true)])],
            model: None,
            agent: String::new(),
            updated: 0,
            idle: None,
            busy: None,
            revert: None,
        }];
        let trigger = opencode_kit::model::AutomationTrigger::Every { every: "5 minutes".into(), tz: None };
        let automation = opencode_kit::model::parse_automation(&json!({
            "id": "aut_1", "name": "Poll CI", "sessionID": "ses_c", "trigger": { "type": "every", "every": "5 minutes" },
            "action": { "type": "prompt", "prompt": "check", "to": { "session": "ses_c" } }, "status": "active"
        }))
        .unwrap();
        assert_eq!(automation.trigger, trigger);
        let automations = HashMap::from([("ses_c".to_owned(), vec![automation])]);
        let out = render_list(&sessions, &live, &automations);
        let yours = out.find("## Yours").unwrap();
        let theirs = out.find("## The user's own").unwrap();
        assert!(yours < theirs);
        assert!(out.contains("- ses_c \"LUM-1: ses_c\": waiting for input, ticket LUM-1, in lumen (/w/lumen)"), "{out}");
        assert!(out.contains("question frm_1: Which store?\n    - field `store` (one of): Pick store; options: Postgres; DynamoDB; or a custom answer"), "{out}");
        assert!(out.contains("- ses_1 \"LUM-1: ses_1\": unknown"), "{out}");
        assert!(out.contains("  - OpenCode automation aut_1 \"Poll CI\": every 5 minutes, active"), "{out}");
        assert!(!out.contains("ses_m"), "not Master itself");
    }

    #[test]
    fn an_answer_takes_labels_values_and_lists() {
        let one = vec![field("store", FieldKind::Text, &[("pg", "Postgres"), ("dy", "DynamoDB")], false)];
        assert_eq!(form_answer(&one, &json!({ "answer": "postgres" })).unwrap(), json!({ "store": "pg" }), "by label, any case");
        assert_eq!(form_answer(&one, &json!({ "answer": "dy" })).unwrap(), json!({ "store": "dy" }), "by value");
        assert!(form_answer(&one, &json!({ "answer": "Redis" })).unwrap_err().contains("Postgres"), "not an option, no custom answers");
        let custom = vec![field("store", FieldKind::Text, &[("pg", "Postgres")], true)];
        assert_eq!(form_answer(&custom, &json!({ "answer": "Redis" })).unwrap(), json!({ "store": "Redis" }));
        let many = vec![field("tags", FieldKind::Multi, &[("a", "Alpha"), ("b", "Beta")], false), field("ok", FieldKind::Boolean, &[], false)];
        assert_eq!(form_answer(&many, &json!({ "answers": { "tags": ["Alpha", "b"], "ok": "yes" } })).unwrap(), json!({ "tags": ["a", "b"], "ok": true }));
        assert!(form_answer(&many, &json!({ "answer": "x" })).unwrap_err().contains("tags, ok"));
        assert!(form_answer(&many, &json!({ "answers": { "ok": true } })).unwrap_err().contains("`tags`"), "a required field");
    }

    #[test]
    fn a_start_names_a_checkout_and_a_model() {
        let checkouts = vec![Checkout { name: "lumen".into(), path: "/Users/sam/work/lumen".into() }];
        assert_eq!(checkout(&json!({ "checkout": "Lumen" }), &checkouts).unwrap(), Some(checkouts[0].clone()));
        assert_eq!(checkout(&json!({ "checkout": "/Users/sam/work/lumen/" }), &checkouts).unwrap(), Some(checkouts[0].clone()));
        assert_eq!(checkout(&json!({}), &checkouts).unwrap(), None, "a new empty folder");
        assert!(checkout(&json!({ "checkout": "nope" }), &checkouts).unwrap_err().contains("lumen"));
        assert_eq!(model(&json!({ "model": "anthropic/claude-sonnet-4-5" })).unwrap(), Some(ModelChoice { provider: "anthropic".into(), id: "claude-sonnet-4-5".into() }));
        assert!(model(&json!({ "model": "sonnet" })).is_err());
    }

    fn pr(repo: &str, number: u64, mine: bool) -> PullRequest {
        PullRequest { id: format!("{repo}#{number}"), repo: repo.into(), url: format!("https://github.com/{repo}/pull/{number}"), mine, ..crate::model::pr(number, &format!("PR {number}")) }
    }

    #[test]
    fn a_pull_request_is_named_by_url_id_or_number() {
        let prs = vec![pr("lumen-labs/lumen", 7, true), pr("lumen-labs/docs", 7, true), pr("lumen-labs/lumen", 9, true), pr("lumen-labs/lumen", 11, false)];
        assert_eq!(find_pr("https://github.com/lumen-labs/lumen/pull/9/", &prs).unwrap().id, "lumen-labs/lumen#9");
        assert_eq!(find_pr("#9", &prs).unwrap().id, "lumen-labs/lumen#9");
        assert_eq!(find_pr("lumen-labs/docs#7", &prs).unwrap().id, "lumen-labs/docs#7");
        assert!(find_pr("7", &prs).unwrap_err().contains("lumen-labs/lumen#7, lumen-labs/docs#7"), "ambiguous");
        assert!(find_pr("#11", &prs).unwrap_err().contains("only those can be watched"), "not the user's");
    }

    #[test]
    fn the_watch_list_says_how_each_stands_and_what_woke_it() {
        use super::super::pr_watch::Row;
        let prs = vec![pr("lumen-labs/lumen", 7, true), pr("lumen-labs/lumen", 9, true), pr("lumen-labs/lumen", 11, false)];
        let rows = vec![
            Row { pr: "lumen-labs/lumen#7".into(), looked: true, wakes: 2, session: Some("ses_c".into()), last_woke: "From GitHub: #7 CI failing: Test".into(), ..Default::default() },
            Row { pr: "lumen-labs/lumen#9".into(), watch: Some(false), ..Default::default() },
        ];
        let on = crate::settings::PrWatch::default();
        let sessions = vec![session("ses_c", Owner::ByMaster)];
        let out = render_watches(&prs, &rows, &on, &sessions);
        assert!(out.contains("- lumen-labs/lumen#7 #7 \"PR 7\" (https://github.com/lumen-labs/lumen/pull/7): watching, 2 wakes in a row, last woke your session ses_c \"LUM-1: ses_c\" (From GitHub: #7 CI failing: Test)"), "{out}");
        assert!(out.ends_with("#9 \"PR 9\" (https://github.com/lumen-labs/lumen/pull/9): not watching"), "{out}");
        assert!(out.contains("for review feedback, failing CI and conflicts, and once on a merge or close."), "{out}");
        assert!(!out.contains("#11"), "not the user's");
    }

    #[test]
    fn closing_leaves_a_dirty_worktree_in_place() {
        let r = super::super::git::tests::Repo::new("close-dirty");
        let server = Server::anonymous("http://127.0.0.1:9");
        let dir = r.0.to_string_lossy().into_owned();
        r.write("a.txt", "changed\n");
        let out = remove_worktree(&server, &dir, "lum-1-fix");
        assert!(out.starts_with("Left its worktree lum-1-fix") && out.contains("1 uncommitted file (a.txt)"), "{out}");
        assert!(r.0.exists());
        assert!(remove_worktree(&server, "/nowhere/at/all", "gone").contains("already gone"));
    }

    #[test]
    fn clip_keeps_short_text_and_cuts_long() {
        assert_eq!(clip("short", 10), "short");
        assert_eq!(clip("abcdef", 3), "abc…");
    }
}
