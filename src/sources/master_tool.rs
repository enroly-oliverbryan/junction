//! The master's tools on the `junction` client MCP (`JUNCTION-MASTER.md`, Tools), listed only on
//! the master folder's connection (`opencode_live`'s `mcp`) and answered only for the recorded
//! master (`Role::Master`; its subagents count as it): `board`, `session_transcript`, `ticket`,
//! `message_session`, `start_session` (refused in a busy folder, `master::busy`),
//! `stop_session` and `recommend_reset`. Each call runs on its own thread, reads the store on its
//! own connection and OpenCode directly, and goes in the master's timeline with its result's
//! first line. What the UI must act on comes back as an `Effect`.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use opencode_kit::client::Server;
use opencode_kit::client_mcp::McpTool;
use opencode_kit::model::{Message, NoticeKind, Part, parse_messages};
use serde_json::{Value, json};

use super::context_tool::{self, Reads};
use super::opencode::{self, StartRequest};
use super::opencode_live::LiveSession;
use crate::master::busy::{self, Activity, Reason, Seen, World};
use crate::master::digest::clip;
use crate::master::timeline;
use crate::model::{AgentSession, Ci, CommitSuggestion, PrSuggestion, PullRequest, Review, Role, SessionState, Ticket};
use crate::settings::{Checkout, Settings};
use crate::store::Store;

pub const BOARD: &str = "board";
pub const TRANSCRIPT: &str = "session_transcript";
pub const TICKET: &str = "ticket";
pub const MESSAGE: &str = "message_session";
pub const START: &str = "start_session";
pub const STOP: &str = "stop_session";
pub const RESET: &str = "recommend_reset";
pub const NAMES: [&str; 7] = [BOARD, TRANSCRIPT, TICKET, MESSAGE, START, STOP, RESET];

pub const INSTRUCTIONS: &str = "This server's tools are the master's: `board` for the tickets, pull requests and sessions; `session_transcript` and `ticket` to read; \
`message_session`, `start_session` and `stop_session` to act; `recommend_reset` only when Junction asks.";

pub const NOT_MASTER: &str = "Only Junction's master session can use this tool.";

/// Messages `session_transcript` reads by default, and at most.
const TRANSCRIPT_DEFAULT: usize = 30;
const TRANSCRIPT_MAX: usize = 100;
/// `session_transcript`'s answer stays about this long (the newest kept), and each message's text.
const TRANSCRIPT_CHARS: usize = 24_000;
const MESSAGE_CHARS: usize = 2_000;
/// A `message_session`'s chat line stays about this long after "From Master: ".
const DESCRIPTION_CHARS: usize = 80;

pub fn tools() -> Vec<McpTool> {
    let session = json!({ "type": "string", "description": "The session's id (ses_…), as `board` lists it." });
    vec![
        McpTool::new(
            BOARD,
            "The board as Junction has it now: each ticket (key, summary, status, whether it's the user's) with its pull requests (CI and failing checks, review, approvals, conflicts, draft or merged) \
and its sessions (id, title, live state, folder, and whether the folder is busy and why), standalone sessions, and the commit and pull request suggestions waiting on the user. No arguments.",
            json!({ "type": "object", "properties": {} }),
        ),
        McpTool::new(
            TRANSCRIPT,
            "A recorded session's recent messages, oldest first, as compact text: who spoke, what they said, the tools called.",
            json!({
                "type": "object",
                "properties": {
                    "session": session,
                    "limit": { "type": "integer", "minimum": 1, "maximum": TRANSCRIPT_MAX, "description": format!("Messages to read, newest last (default {TRANSCRIPT_DEFAULT}).") }
                },
                "required": ["session"]
            }),
        ),
        McpTool::new(
            TICKET,
            "A Jira ticket: description, comments, parent, subtasks and linked tickets (the board's copy when Jira can't be read).",
            json!({ "type": "object", "properties": { "key": { "type": "string", "description": "The ticket's key, e.g. LUM-12." } }, "required": ["key"] }),
        ),
        McpTool::new(
            MESSAGE,
            "Send a message into another session, shown there as \"From Master: …\". By default it's queued: the session reads it when its current run ends (at once if it's idle). \
`urgent: true` steers it into the running turn instead: only when it must change course now.",
            json!({
                "type": "object",
                "properties": {
                    "session": session,
                    "text": { "type": "string", "description": "What the session should know or do." },
                    "urgent": { "type": "boolean", "description": "Steer it into the running turn (default false: queued)." }
                },
                "required": ["session", "text"]
            }),
        ),
        McpTool::new(
            START,
            "Start a session with a prompt, on a ticket or none. Give either `directory` (an existing folder, such as a ticket session's, for work on its branch) \
or `checkout` (a checkout's name from Junction's settings, with `worktree: true` for a new worktree of it), \
or `no_checkout: true` for work that needs no repository (research, a draft, a one-off script): a new empty folder of its own, with nothing to commit. \
Refused when the folder is busy (a session there running or waiting, uncommitted changes, or commit suggestions waiting): message that session with `message_session` instead.",
            json!({
                "type": "object",
                "properties": {
                    "prompt": { "type": "string", "description": "The session's first prompt: what to do and why." },
                    "ticket": { "type": "string", "description": "The ticket's key, to start it on the ticket (it reads the ticket first)." },
                    "directory": { "type": "string", "description": "An existing folder to work in." },
                    "checkout": { "type": "string", "description": "A checkout's name (or path) from Junction's settings." },
                    "worktree": { "type": "boolean", "description": "With `checkout`: work in a new worktree of it (default false)." },
                    "no_checkout": { "type": "boolean", "description": "Instead of `directory` or `checkout`: a new empty folder of its own, no repository." }
                },
                "required": ["prompt"]
            }),
        ),
        McpTool::new(
            STOP,
            "Stop a session's run and the background jobs (shells, subagents) it left going.",
            json!({ "type": "object", "properties": { "session": session }, "required": ["session"] }),
        ),
        McpTool::new(
            RESET,
            "Only when Junction asks: whether to compact your session or start you fresh from your notes and the timeline.",
            json!({
                "type": "object",
                "properties": {
                    "choice": { "type": "string", "enum": ["compact", "fresh"] },
                    "reason": { "type": "string", "description": "Why, in a sentence." }
                },
                "required": ["choice", "reason"]
            }),
        ),
    ]
}

/// What a call asks of the UI or the live thread, besides its answer.
#[derive(Debug, PartialEq)]
pub enum Effect {
    /// Stop the session's run and its jobs (`LiveCommand::Stop`).
    Stop(String),
    /// The master's answer to Junction's compact-or-fresh question.
    Reset { choice: String, reason: String },
    /// The recorded sessions changed (a session started): as `sync::Event::AgentSessions`.
    Sessions { seq: u64, sessions: Vec<AgentSession> },
    /// A call that acts (`ACTS`) went through: the master's run counts as news for the user.
    Acted,
}

/// The tools that act on other sessions, as opposed to reading or answering Junction.
pub const ACTS: [&str; 3] = [MESSAGE, START, STOP];

/// Where a call reads from: the store and Jira (`reads`), OpenCode, and the recorded sessions'
/// live state as the live thread has it.
pub struct Env {
    pub reads: Reads,
    pub server: Option<Server>,
    pub live: Vec<LiveSession>,
}

/// The caller (`root`: the calling session's recorded root) is the recorded master.
pub fn check_caller(root: Option<&str>, sessions: &[AgentSession]) -> Result<(), &'static str> {
    match root.and_then(|r| sessions.iter().find(|s| s.id == r)) {
        Some(s) if s.role == Role::Master => Ok(()),
        _ => Err(NOT_MASTER),
    }
}

/// Answers master tool `name` called by `root`, logging it to the timeline. Blocking.
pub fn handle(name: &str, args: &Value, root: Option<&str>, env: &Env, effect: &dyn Fn(Effect)) -> Result<String, String> {
    let path = env.reads.store.as_deref().ok_or("Junction's cache isn't on disk.")?;
    let store = Store::open(path).map_err(|e| format!("Junction's cache: {e}"))?;
    let sessions = store.agent_sessions().map_err(|e| format!("Junction's cache: {e}"))?;
    check_caller(root, &sessions)?;
    let result = match crate::voice::prepare::refused(name) {
        Some(why) => Err(why.to_owned()),
        None => run(name, args, &store, &sessions, env, effect),
    };
    if result.is_ok() && ACTS.contains(&name) {
        effect(Effect::Acted);
    }
    let first = match &result {
        Ok(t) | Err(t) => t.lines().find(|l| !l.trim().is_empty()).unwrap_or("").to_owned(),
    };
    timeline::append(&timeline::Entry { kind: "tool", fields: json!({ "tool": name, "arguments": args, "ok": result.is_ok(), "result": first }) });
    result
}

fn run(name: &str, args: &Value, store: &Store, sessions: &[AgentSession], env: &Env, effect: &dyn Fn(Effect)) -> Result<String, String> {
    match name {
        BOARD => Ok(board(store, sessions, env)),
        TRANSCRIPT => {
            let s = target(args, sessions, true)?;
            let limit = args["limit"].as_u64().map_or(TRANSCRIPT_DEFAULT, |n| (n as usize).clamp(1, TRANSCRIPT_MAX));
            let server = env.server.as_ref().ok_or("OpenCode isn't connected.")?;
            let v = server.read(&format!("/api/session/{}/message?limit={limit}&order=desc", s.id)).map_err(|e| format!("reading {}: {e}", s.id))?;
            Ok(render_transcript(s, &parse_messages(&v)))
        }
        TICKET => {
            let key = args["key"].as_str().map(str::trim).filter(|k| !k.is_empty()).ok_or("`key` is missing.")?;
            let mut o = String::new();
            context_tool::render_ticket(&mut o, &context_tool::read_ticket(&env.reads, store, &key.to_uppercase()));
            Ok(o.trim().to_owned())
        }
        MESSAGE => {
            let s = target(args, sessions, false)?;
            let text = args["text"].as_str().map(str::trim).filter(|t| !t.is_empty()).ok_or("`text` is missing or empty.")?;
            let urgent = args["urgent"].as_bool().unwrap_or(false);
            let server = env.server.as_ref().ok_or("OpenCode isn't connected.")?;
            let body = message_body(&opencode_kit::client::message_id(), text, urgent);
            server.write("POST", &format!("/api/session/{}/synthetic", s.id), Some(body)).map_err(|e| format!("messaging {}: {e}", s.id))?;
            Ok(if urgent { format!("Sent to {} ({}): steered into its running turn.", s.title, s.id) } else { format!("Queued for {} ({}): it reads it when its current run ends.", s.title, s.id) })
        }
        STOP => {
            let s = target(args, sessions, false)?;
            effect(Effect::Stop(s.id.clone()));
            Ok(format!("Stopping {} ({}): its run and the background jobs it left.", s.title, s.id))
        }
        RESET => {
            let choice = args["choice"].as_str().filter(|c| ["compact", "fresh"].contains(c)).ok_or("`choice` must be \"compact\" or \"fresh\".")?;
            let reason = args["reason"].as_str().unwrap_or("").trim().to_owned();
            effect(Effect::Reset { choice: choice.to_owned(), reason });
            Ok("Noted.".into())
        }
        START => start(args, store, sessions, env, effect),
        _ => Err(format!("Unknown tool: {name}")),
    }
}

/// The recorded session `args.session` names. The master itself only when `master_ok`.
fn target<'a>(args: &Value, sessions: &'a [AgentSession], master_ok: bool) -> Result<&'a AgentSession, String> {
    let id = args["session"].as_str().map(str::trim).filter(|s| !s.is_empty()).ok_or("`session` is missing.")?;
    let s = sessions.iter().find(|s| s.id == id).ok_or_else(|| format!("{id} isn't a session Junction records. `board` lists them."))?;
    if s.is_master() && !master_ok {
        return Err("That's you.".into());
    }
    Ok(s)
}

/// A `message_session`'s synthetic message: shown in the session's chat as "From Master: …",
/// read by its model with who it's from, and waking it; queued behind a running turn unless
/// `urgent`.
pub fn message_body(id: &str, text: &str, urgent: bool) -> Value {
    let first = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    json!({
        "id": id,
        "text": format!("From Junction's master session (it oversees the user's tickets and sessions):\n\n{text}"),
        "description": format!("From Master: {}", clip(first, DESCRIPTION_CHARS)),
        "metadata": { "source": "junction", "kind": "master-message" },
        "resume": true,
        "delivery": if urgent { "steer" } else { "queue" },
    })
}

/// The recorded sessions (not the master) as the busy check sees them.
fn seen(sessions: &[AgentSession], live: &[LiveSession]) -> Vec<Seen> {
    sessions
        .iter()
        .filter(|s| !s.is_master())
        .map(|s| Seen {
            id: s.id.clone(),
            title: s.title.clone(),
            directory: s.directory.clone(),
            activity: Activity::of(live.iter().find(|l| l.id == s.id).map(|l| l.state)),
            recorded: true,
        })
        .collect()
}

/// A session on the board.
pub struct BoardSession {
    pub session: AgentSession,
    /// Its live state; None when the live thread hasn't reported it.
    pub state: Option<SessionState>,
    /// Why its folder is busy (its own run counts, as `start_session` counts it); empty when it
    /// isn't.
    pub busy: Vec<String>,
}

/// The board as `board` answers it, for the master's spoken prompts (`voice::prepare`).
/// Blocking: it reads git in each session's folder.
pub fn board_now(env: &Env) -> Result<String, String> {
    let path = env.reads.store.as_deref().ok_or("Junction's cache isn't on disk.")?;
    let store = Store::open(path).map_err(|e| format!("Junction's cache: {e}"))?;
    let sessions = store.agent_sessions().map_err(|e| format!("Junction's cache: {e}"))?;
    Ok(board(&store, &sessions, env))
}

fn board(store: &Store, sessions: &[AgentSession], env: &Env) -> String {
    let commits = store.pending_commits().unwrap_or_default();
    let dirs: Vec<PathBuf> = sessions.iter().filter(|s| !s.is_master()).map(|s| busy::normalise(&s.directory)).collect();
    let world = World::read(env.server.as_ref(), seen(sessions, &env.live), commits.clone(), &dirs);
    let mut by_dir: HashMap<PathBuf, Vec<Reason>> = HashMap::new();
    let listed: Vec<BoardSession> = sessions
        .iter()
        .filter(|s| !s.is_master())
        .map(|s| {
            let dir = busy::normalise(&s.directory);
            let reasons = by_dir.entry(dir).or_insert_with(|| world.folder(&s.directory));
            let busy = reasons.iter().map(Reason::line).collect();
            BoardSession { session: s.clone(), state: env.live.iter().find(|l| l.id == s.id).map(|l| l.state), busy }
        })
        .collect();
    render_board(&store.tickets().unwrap_or_default(), &store.prs().unwrap_or_default(), &listed, &commits, &store.pending_prs().unwrap_or_default())
}

fn ci(p: &PullRequest) -> String {
    match p.ci {
        Ci::Passing => "CI passing".into(),
        Ci::Failing if p.failing_checks.is_empty() => "CI failing".into(),
        Ci::Failing => format!("CI failing ({})", p.failing_checks.join(", ")),
        Ci::Pending => "CI running".into(),
        Ci::None => "no CI".into(),
    }
}

fn pr_line(p: &PullRequest) -> String {
    let state = if p.merged {
        "merged"
    } else if p.draft {
        "draft"
    } else {
        "open"
    };
    let mut s = format!("PR {}#{} \"{}\" ({state}), branch {}", p.repo, p.number, p.title, p.branch);
    if !p.merged {
        let review = match p.review {
            Review::Approved => "approved",
            Review::ChangesRequested => "changes requested",
            Review::Required => "review required",
            Review::None => "no review decision",
        };
        let approvals = if p.required_approvals > 0 { format!("{}/{} approvals", p.approvals, p.required_approvals) } else { format!("{} approvals", p.approvals) };
        let _ = write!(s, ": {}, {review}, {approvals}", ci(p));
        if p.conflicts {
            s.push_str(", merge conflicts");
        }
        if p.review_requested {
            s.push_str(", review requested of the user");
        }
    }
    if !p.mine {
        let _ = write!(s, ", by {}", p.author);
    }
    s
}

fn session_line(b: &BoardSession) -> String {
    let s = &b.session;
    let state = b.state.map_or("unknown", |st| st.label()).to_lowercase();
    let worktree = if s.worktree { " (a worktree)" } else { "" };
    let busy = if b.busy.is_empty() { "folder not busy".to_owned() } else { format!("folder busy: {}", b.busy.join("; ")) };
    format!("session {} \"{}\": {state}, in {}{worktree}; {busy}", s.id, s.title, s.directory)
}

/// The board as `board` answers it: Markdown.
pub fn render_board(tickets: &[Ticket], prs: &[PullRequest], sessions: &[BoardSession], commits: &[CommitSuggestion], pr_suggestions: &[PrSuggestion]) -> String {
    let mut o = String::from("# Board\n");
    let mut keys: Vec<&str> = tickets.iter().map(|t| t.key.as_str()).collect();
    // Sessions on tickets that left the board still show, under their key.
    for s in sessions {
        if let Some(k) = s.session.ticket()
            && !keys.contains(&k)
        {
            keys.push(k);
        }
    }
    for key in &keys {
        let _ = match tickets.iter().find(|t| t.key == *key) {
            Some(t) => writeln!(o, "\n## {} {} ({}{})", t.key, t.summary, t.status, if t.mine { ", the user's" } else { "" }),
            None => writeln!(o, "\n## {key} (not on the board)"),
        };
        let mut any = false;
        for p in prs.iter().filter(|p| p.ticket_keys.iter().any(|k| k == key)) {
            let _ = writeln!(o, "- {}", pr_line(p));
            any = true;
        }
        for s in sessions.iter().filter(|s| s.session.ticket() == Some(*key)) {
            let _ = writeln!(o, "- {}", session_line(s));
            any = true;
        }
        if !any {
            o.push_str("- no pull requests or sessions\n");
        }
    }
    let loose: Vec<&PullRequest> = prs.iter().filter(|p| !p.ticket_keys.iter().any(|k| keys.contains(&k.as_str()))).collect();
    if !loose.is_empty() {
        o.push_str("\n## Pull requests on no ticket here\n");
        for p in loose {
            let _ = writeln!(o, "- {}", pr_line(p));
        }
    }
    let standalone: Vec<&BoardSession> = sessions.iter().filter(|s| s.session.ticket().is_none()).collect();
    if !standalone.is_empty() {
        o.push_str("\n## Standalone sessions\n");
        for s in standalone {
            let _ = writeln!(o, "- {}", session_line(s));
        }
    }
    o.push_str("\n## Waiting on the user\n");
    let title = |id: &str| sessions.iter().find(|s| s.session.id == id).map_or_else(|| id.to_owned(), |s| format!("{} ({id})", s.session.title));
    if commits.is_empty() && pr_suggestions.is_empty() {
        o.push_str("- nothing\n");
    }
    let mut per: Vec<(&str, usize)> = Vec::new();
    for c in commits {
        match per.iter_mut().find(|(s, _)| *s == c.session) {
            Some((_, n)) => *n += 1,
            None => per.push((&c.session, 1)),
        }
    }
    for (session, n) in per {
        let _ = writeln!(o, "- {n} commit suggestion{} from {}", if n == 1 { "" } else { "s" }, title(session));
    }
    for p in pr_suggestions {
        let what = p.number.map_or_else(|| "a new pull request".to_owned(), |n| format!("an update to #{n}"));
        let _ = writeln!(o, "- {what} \"{}\" suggested by {}", p.title, title(&p.session));
    }
    o.trim_end().to_owned()
}

/// A transcript as `session_transcript` answers it: a line or paragraph per message, the
/// briefing off the first prompt, the newest kept when it's long.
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
    while total > TRANSCRIPT_CHARS && dropped < parts.len() {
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

/// Where `start_session` would work: a folder given, a checkout (a new worktree of it), or a new
/// folder of its own (`session_folders`).
#[derive(Debug, PartialEq)]
enum Place {
    Folder { checkout: Checkout },
    Checkout { checkout: Checkout, worktree: bool },
    NoCheckout,
}

/// The place `args` asks for, against the settings' checkouts.
fn place(args: &Value, checkouts: &[Checkout]) -> Result<Place, String> {
    let s = |k: &str| args[k].as_str().map(str::trim).filter(|v| !v.is_empty());
    let none = args["no_checkout"].as_bool().unwrap_or(false);
    match (s("directory"), s("checkout")) {
        (Some(_), Some(_)) => Err("Give `directory` or `checkout`, not both.".into()),
        (Some(_), None) | (None, Some(_)) if none => Err("`no_checkout` starts in a new folder: give it without `directory` or `checkout`.".into()),
        (None, None) if none => Ok(Place::NoCheckout),
        (None, None) => Err("Give `directory` (an existing folder), `checkout` (a checkout's name) or `no_checkout: true`.".into()),
        (Some(dir), None) => {
            if !Path::new(dir).is_dir() {
                return Err(format!("{dir} isn't a folder."));
            }
            let (name, _) = opencode::checkout_of(dir, checkouts);
            Ok(Place::Folder { checkout: Checkout { name, path: dir.to_owned() } })
        }
        (None, Some(want)) => {
            let found = checkouts.iter().find(|c| c.name.eq_ignore_ascii_case(want) || busy::normalise(&c.path) == busy::normalise(want));
            let names: Vec<&str> = checkouts.iter().map(|c| c.name.as_str()).collect();
            let checkout = found.cloned().ok_or_else(|| format!("No checkout named {want}. Junction's checkouts: {}.", if names.is_empty() { "none".into() } else { names.join(", ") }))?;
            Ok(Place::Checkout { checkout, worktree: args["worktree"].as_bool().unwrap_or(false) })
        }
    }
}

/// `start_session`'s refusal for a busy `dir`, naming the sessions to message instead.
pub fn refusal(dir: &str, reasons: &[Reason], in_folder: &[&AgentSession]) -> String {
    let mut o = format!("Refused: {dir} is busy:\n");
    for r in reasons {
        let _ = writeln!(o, "- {}", r.line());
    }
    let mut named: Vec<String> = reasons.iter().filter_map(|r| if let Reason::Session(s) = r { s.recorded.then(|| format!("{} \"{}\"", s.id, s.title)) } else { None }).collect();
    if named.is_empty() {
        named = in_folder.iter().map(|s| format!("{} \"{}\"", s.id, s.title)).collect();
    }
    if named.is_empty() {
        o.push_str("No Junction session works there: leave it for the user, or start in a new worktree (`checkout` with `worktree: true`).");
    } else {
        let _ = write!(o, "Queue the work into {} with `message_session` instead.", named.join(" or "));
    }
    o
}

fn start(args: &Value, store: &Store, sessions: &[AgentSession], env: &Env, effect: &dyn Fn(Effect)) -> Result<String, String> {
    let prompt = args["prompt"].as_str().map(str::trim).filter(|p| !p.is_empty()).ok_or("`prompt` is missing or empty.")?;
    let settings = store.setting(crate::settings::STORE_KEY).ok().flatten().map(|j| Settings::from_json(&j)).unwrap_or_default();
    let place = place(args, &settings.checkouts)?;
    let ticket = match args["ticket"].as_str().map(str::trim).filter(|k| !k.is_empty()) {
        None => None,
        Some(key) => Some(ticket(&env.reads, store, &key.to_uppercase())?),
    };
    // A new worktree or folder is a fresh one: nobody's in it.
    let checked = match &place {
        Place::Folder { checkout } | Place::Checkout { checkout, worktree: false } => Some(checkout.path.clone()),
        Place::Checkout { worktree: true, .. } | Place::NoCheckout => None,
    };
    if let Some(dir) = checked {
        let path = busy::normalise(&dir);
        let world = World::read(env.server.as_ref(), seen(sessions, &env.live), store.pending_commits().unwrap_or_default(), std::slice::from_ref(&path));
        let reasons = world.folder(&dir);
        if !reasons.is_empty() {
            let in_folder: Vec<&AgentSession> = sessions.iter().filter(|s| !s.is_master() && busy::overlaps(&busy::normalise(&s.directory), &path)).collect();
            return Err(refusal(&dir, &reasons, &in_folder));
        }
    }
    let (checkout, worktree) = match place {
        Place::Folder { checkout } => (Some(checkout), false),
        Place::Checkout { checkout, worktree } => (Some(checkout), worktree),
        Place::NoCheckout => (None, false),
    };
    let req = StartRequest { ticket, checkout, worktree, instructions: prompt.to_owned(), model: settings.agent_model.clone(), files: Vec::new(), paths: Vec::new() };
    let recorded = |store: &Store| {
        if let Some((seq, sessions)) = crate::sync::read_sessions(store) {
            effect(Effect::Sessions { seq, sessions });
        }
    };
    let (session, sent) = crate::sync::start_recorded(store, &req, &recorded)?;
    let mut answer = format!("Started session {} \"{}\" in {}.", session.id, session.title, session.directory);
    if let Err(e) = sent {
        let _ = write!(answer, " Its first prompt didn't send ({e}): the user can send it again from its chat.");
    }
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
    use crate::model::CommitState;

    fn session(id: &str, ticket: &str, dir: &str) -> AgentSession {
        AgentSession { id: id.into(), ticket_key: ticket.into(), title: format!("{ticket}: work"), directory: dir.into(), ..Default::default() }
    }

    #[test]
    fn only_the_recorded_master_may_call() {
        let master = AgentSession { id: "ses_m".into(), role: Role::Master, ..Default::default() };
        let archived = AgentSession { id: "ses_old".into(), role: Role::MasterArchived, ..Default::default() };
        let sessions = vec![session("ses_1", "LUM-1", "/x"), master, archived];
        assert_eq!(check_caller(Some("ses_m"), &sessions), Ok(()));
        assert_eq!(check_caller(Some("ses_1"), &sessions), Err(NOT_MASTER), "an ordinary session in its folder gets nothing");
        assert_eq!(check_caller(Some("ses_old"), &sessions), Err(NOT_MASTER), "nor an archived master");
        assert_eq!(check_caller(None, &sessions), Err(NOT_MASTER), "nor a session Junction doesn't know");
    }

    #[test]
    fn a_message_is_queued_unless_urgent_and_shows_as_from_master() {
        let b = message_body("msg_1", "CI is failing on lum-12.\n\nThe lint check: fix it before pushing again.", false);
        assert_eq!(b["id"], "msg_1");
        assert_eq!(b["description"], "From Master: CI is failing on lum-12.");
        assert_eq!(b["metadata"], json!({"source": "junction", "kind": "master-message"}));
        assert_eq!((b["resume"].clone(), b["delivery"].clone()), (json!(true), json!("queue")));
        assert!(b["text"].as_str().unwrap().ends_with("The lint check: fix it before pushing again."));
        assert_eq!(message_body("msg_2", "Stop", true)["delivery"], "steer");
        let long = message_body("msg_3", &"x".repeat(200), false);
        assert_eq!(long["description"].as_str().unwrap().chars().count(), "From Master: ".len() + DESCRIPTION_CHARS);
    }

    fn pr(number: u64, keys: &[&str]) -> PullRequest {
        PullRequest {
            id: format!("lumen-labs/lumen#{number}"),
            repo: "lumen-labs/lumen".into(),
            number,
            title: format!("PR {number}"),
            url: String::new(),
            branch: format!("lum-{number}"),
            author: "alex".into(),
            mine: true,
            draft: false,
            merged: false,
            review: Review::Required,
            base: "main".into(),
            approvals: 1,
            required_approvals: 2,
            ci: Ci::Failing,
            failing_checks: vec!["lint".into(), "test".into()],
            head: String::new(),
            conflicts: true,
            coderabbit: None,
            review_requested: false,
            ticket_keys: keys.iter().map(|k| k.to_string()).collect(),
            updated: String::new(),
        }
    }

    fn ticket(key: &str) -> Ticket {
        Ticket {
            key: key.into(),
            summary: "Copy button".into(),
            status: "In Progress".into(),
            status_category: String::new(),
            issue_type: None,
            priority: None,
            flagged: false,
            updated: None,
            url: String::new(),
            assignee: None,
            mine: true,
            description: None,
        }
    }

    #[test]
    fn the_board_lists_tickets_with_their_prs_and_sessions() {
        let sessions = vec![
            BoardSession { session: session("ses_1", "LUM-1", "/w/lumen"), state: Some(SessionState::Running), busy: vec!["uncommitted changes (a.rs)".into()] },
            BoardSession { session: session("ses_2", "LUM-9", "/w/lumen-9"), state: Some(SessionState::Idle), busy: vec![] },
            BoardSession { session: AgentSession { title: "Tidy".into(), ..session("ses_3", "", "/w/x") }, state: None, busy: vec![] },
        ];
        let commits = vec![CommitSuggestion { id: 1, session: "ses_1".into(), directory: "/w/lumen".into(), message: "m".into(), files: vec![], fingerprint: String::new(), created_at: 0, state: CommitState::Pending }];
        let out = render_board(&[ticket("LUM-1"), ticket("LUM-2")], &[pr(7, &["LUM-1"]), pr(8, &[])], &sessions, &commits, &[]);
        for want in [
            "## LUM-1 Copy button (In Progress, the user's)",
            "- PR lumen-labs/lumen#7 \"PR 7\" (open), branch lum-7: CI failing (lint, test), review required, 1/2 approvals, merge conflicts",
            "- session ses_1 \"LUM-1: work\": running, in /w/lumen; folder busy: uncommitted changes (a.rs)",
            "## LUM-2 Copy button (In Progress, the user's)\n- no pull requests or sessions",
            "## LUM-9 (not on the board)\n- session ses_2 \"LUM-9: work\": idle, in /w/lumen-9; folder not busy",
            "## Pull requests on no ticket here\n- PR lumen-labs/lumen#8",
            "## Standalone sessions\n- session ses_3 \"Tidy\": unknown, in /w/x",
            "## Waiting on the user\n- 1 commit suggestion from LUM-1: work (ses_1)",
        ] {
            assert!(out.contains(want), "missing {want:?} in:\n{out}");
        }
    }

    #[test]
    fn a_transcript_is_compact_and_unbriefed() {
        use opencode_kit::model::{Assistant, ToolStatus};
        let dir = crate::sources::git::tests::Repo::new("master-transcript");
        let first = crate::sources::commit_tool::tests::briefed("Add a copy button", &dir.0);
        let tool = Part::tool("t", "edit", ToolStatus::Completed, Vec::new(), opencode_kit::model::ToolPayload::new("edit", Value::Null, Value::Null));
        let reply = Assistant { id: "a".into(), parts: vec![Part::Text { text: "Done.".into() }, tool].into(), ..Default::default() };
        let out = render_transcript(&session("ses_1", "LUM-1", "/x"), &[Message::User { id: "u".into(), text: first.into() }, Message::Assistant(reply)]);
        assert_eq!(out, "# LUM-1: work (ses_1), 2 messages\n\n**User:** Add a copy button\n\n**Agent:** Done. [tools: edit]");
        let many: Vec<Message> = (0..40).map(|i| Message::User { id: format!("u{i}"), text: format!("{i} {}", "y".repeat(1_500)).into() }).collect();
        let out = render_transcript(&session("ses_1", "LUM-1", "/x"), &many);
        assert!(out.len() < TRANSCRIPT_CHARS + 500 && out.contains("older messages left out") && out.ends_with(&"y".repeat(10)), "the newest kept");
        assert!(out.contains("**User:** 39 "));
    }

    #[test]
    fn a_start_takes_a_folder_or_a_checkout() {
        let checkouts = vec![Checkout { name: "lumen".into(), path: "/Users/sam/work/lumen".into() }];
        let here = env!("CARGO_MANIFEST_DIR");
        assert!(matches!(place(&json!({"directory": here}), &checkouts), Ok(Place::Folder { .. })));
        assert!(place(&json!({"directory": "/no/such/folder"}), &checkouts).is_err());
        assert_eq!(
            place(&json!({"checkout": "Lumen", "worktree": true}), &checkouts),
            Ok(Place::Checkout { checkout: checkouts[0].clone(), worktree: true })
        );
        assert!(place(&json!({"checkout": "nope"}), &checkouts).unwrap_err().contains("lumen"), "names the checkouts");
        assert!(place(&json!({}), &checkouts).is_err());
        assert_eq!(place(&json!({"no_checkout": true}), &checkouts), Ok(Place::NoCheckout));
        assert!(place(&json!({"no_checkout": true, "checkout": "lumen"}), &checkouts).is_err(), "a new folder or a checkout, not both");
        assert!(place(&json!({"directory": here, "checkout": "lumen"}), &checkouts).is_err());
    }

    #[test]
    fn a_refusal_names_the_session_to_message() {
        let busy = Seen { id: "ses_1".into(), title: "LUM-1: work".into(), directory: "/x".into(), activity: Activity::Running, recorded: true };
        let r = refusal("/x", &[Reason::Session(busy)], &[]);
        assert!(r.starts_with("Refused: /x is busy:\n- session ses_1 \"LUM-1: work\" is running"), "{r}");
        assert!(r.ends_with("Queue the work into ses_1 \"LUM-1: work\" with `message_session` instead."), "{r}");
        let s = session("ses_2", "LUM-2", "/x");
        let r = refusal("/x", &[Reason::PendingCommits(1)], &[&s]);
        assert!(r.contains("Queue the work into ses_2 \"LUM-2: work\""), "an idle session with commits waiting is still the one: {r}");
        assert!(refusal("/x", &[Reason::PendingCommits(1)], &[]).contains("new worktree"));
    }
}
