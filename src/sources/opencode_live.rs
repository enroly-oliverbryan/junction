//! Live state of the OpenCode sessions Junction started: each one's status and what it waits on
//! (permissions, forms), from the service's event stream (`/api/event`, `opencode-kit`'s
//! `EventHub`), plus the transcript of the one in focus. Its own thread: the stream and every
//! request block, and the UI only sees snapshots (`sync::Event::AgentLive`, `AgentTranscript`).
//!
//! A session's subagents (`task` tool children) are part of its family: a permission one asks
//! for is the root session waiting on approval. After the stream (re)opens, or a run ends,
//! status and pending requests are read again over HTTP, since requests asked while the stream
//! was down never arrive as events, and an interrupted run drops its requests without one.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use opencode_kit::client::{EventHub, Incoming, Prompt, Server, Ticket, Write};
use opencode_kit::client_mcp::{ClientMcp, ClientMcpOptions, McpCall, McpResult};
use opencode_kit::wire_error::WireError;
use opencode_kit::model::{Inbox, InboxChange, Message, Pending, SessionInfo, Transcript, parse_form, parse_messages, parse_permission, parse_session};
use serde_json::{Value, json};

use super::commit_tool;
use super::opencode::{connect, endpoint};
use crate::model::{CommitSuggestion, SessionState};

/// The stream's read idle timeout: the server's heartbeat comes every 15 s.
const STREAM_IDLE: Duration = Duration::from_secs(45);
/// At most this often a snapshot goes to the UI while text streams in.
const EMIT_EVERY: Duration = Duration::from_millis(120);
/// How long to wait between tries while the service can't be reached at all.
const RETRY_EVERY: Duration = Duration::from_secs(5);
/// Consecutive stream failures after which the registration is read again (the service may
/// have restarted on another port).
const REDISCOVER_AFTER: u32 = 3;
/// Messages read into a transcript: the newest ones.
const TRANSCRIPT_PAGE: usize = 80;
/// Levels of subagents under a root a read goes down.
const FAMILY_DEPTH: usize = 4;

/// One watched session as the UI shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct LiveSession {
    pub id: String,
    pub state: SessionState,
    /// What its family waits on, oldest first.
    pub pending: Vec<Pending>,
    /// `provider/id`, when known.
    pub model: Option<String>,
    /// Unix ms of its last change.
    pub updated: i64,
    /// Unix ms it last went idle, for marking that seen (`LiveCommand::Viewed`).
    pub idle: Option<i64>,
    /// The message its staged revert starts at: the timeline hides it and what follows.
    pub revert: Option<String>,
}

/// What the UI asks of the live thread.
#[derive(Debug)]
pub enum LiveCommand {
    /// The root sessions to follow (Junction's recorded ones).
    Watch(Vec<String>),
    /// The session whose transcript to keep, or none.
    Focus(Option<String>),
    /// `decision`: `once`, `always` or `reject`.
    Reply { session: String, request: String, decision: String },
    Answer { session: String, form: String, answer: Value },
    CancelForm { session: String, form: String },
    /// A reply, under the message id the UI echoed it as (`prompt.id`), so the server's copy
    /// replaces the echo rather than doubling it. `text` is what the echo shows.
    /// `from_revert` when the session had a staged revert, which the send commits first.
    Send { session: String, text: String, prompt: Box<Prompt>, from_revert: bool },
    /// A Rewind or Fork write (`history.rs`), its outcome reported as `LiveEvent::Written`.
    Write(Box<Tracked>),
    Stop(String),
    /// The UI showed the session's finished run: OpenCode stops counting it as unread.
    Viewed { session: String, idle: i64 },
    /// Suggest each session's next prompt as its run finishes (`Settings::prompt_suggestions`).
    Suggest(bool),
    /// The recorded sessions' folders, each served the `junction` MCP (`commit_tool`).
    Folders(Vec<String>),
}

/// What the live thread reports.
#[derive(Debug)]
pub enum LiveEvent {
    Sessions(Vec<LiveSession>),
    /// Ok when the stream is open, else why not.
    Online(Result<(), String>),
    Transcript(Option<Transcript>),
    /// A request the UI made failed.
    Failed { session: String, error: String },
    /// A prompt didn't send: its echo (message `id`) goes and its draft comes back.
    Unsent { session: String, id: String, error: String },
    /// The prompt the user will likely send next, for the run that went idle at `idle` (Unix ms).
    Suggestion { session: String, idle: i64, text: String },
    /// An event a system notification may be posted for, as it came: a watched session's run
    /// ended, or one of its family asked for permission or a question (`notifications.rs`).
    /// `root` is the watched session it belongs to; `running_child` whether a subagent of the
    /// ended run is still going.
    Notice { ty: String, data: Value, session: String, root: String, running_child: bool },
    /// A watched session's `session.revert.*` event, for Rewind's machine (`history.rs`).
    Reverted { session: String, ty: String, data: Value },
    /// A `LiveCommand::Write`'s outcome: the forked session for a fork.
    Written { ticket: Ticket, result: Box<Result<Option<SessionInfo>, WireError>> },
    /// A request was answered or cancelled, here or elsewhere: its notification goes.
    Settled(String),
    /// An agent suggested a commit (`suggest_commit`), for the UI to record.
    CommitSuggested(CommitSuggestion),
}

enum Msg {
    Cmd(LiveCommand),
    Stream(Box<Incoming>),
    /// A suggestion generated on its own thread.
    Suggested { session: String, idle: i64, text: String },
    /// A `junction` MCP tool call, and a commit suggestion checked on its own thread.
    Call(Box<McpCall>),
    Commit(CommitSuggestion),
    Stop,
}

/// What `/session/{id}/generate` is asked after a run, as T3 Code asks Codex's `thread/sample`
/// (`CODEX_PROMPT_SUGGESTION_PROMPT`). Models asked to "reply with nothing" often say so in
/// words instead, so this one asks for `NONE`, which `suggestion` drops.
const SUGGESTION_PROMPT: &str = "Predict the next message the user will send in this conversation. Reply with only that message, written as the user would type it, in under 20 words. Do not use tools. If there is no clear next step, reply with exactly NONE.";

/// A generated suggestion as the composer offers it: its first line, without wrapping quotes;
/// none for `NONE` or nothing.
fn suggestion(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    let quotes = [('"', '"'), ('\'', '\''), ('`', '`'), ('\u{201c}', '\u{201d}')];
    let line = quotes.iter().find_map(|(open, close)| line.strip_prefix(*open)?.strip_suffix(*close)).unwrap_or(line).trim();
    let bare: String = line.chars().filter(|c| c.is_alphanumeric()).collect();
    (!line.is_empty() && !bare.eq_ignore_ascii_case("none")).then(|| line.to_owned())
}

/// A tracked write from the UI (`Write::Tracked`): Rewind's and Fork's.
pub struct Tracked(pub Write);

impl std::fmt::Debug for Tracked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Tracked")
    }
}

/// The request an event says was answered or cancelled.
fn settled<'a>(ty: &str, d: &'a Value) -> Option<&'a str> {
    match ty {
        "permission.replied" => d["requestID"].as_str(),
        "form.replied" | "form.cancelled" => d["id"].as_str(),
        _ => None,
    }
}

/// The live thread. Dropping it stops the thread.
pub struct Handle {
    tx: Sender<Msg>,
}

impl Handle {
    pub fn send(&self, cmd: LiveCommand) {
        let _ = self.tx.send(Msg::Cmd(cmd));
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::Stop);
    }
}

pub fn spawn(emit: impl Fn(LiveEvent) + Send + 'static) -> Handle {
    let (tx, rx) = mpsc::channel();
    let stream_tx = tx.clone();
    let spawned = std::thread::Builder::new().name("junction-opencode-live".into()).spawn(move || Runner::new(stream_tx, Box::new(emit)).run(rx));
    if let Err(e) = spawned {
        crate::log::error(format_args!("opencode live thread: {e}"));
    }
    Handle { tx }
}

/// The family bookkeeping and status rules, without any IO.
#[derive(Default)]
pub struct Live {
    roots: Vec<String>,
    /// Every known family member (roots included) to its root.
    root_of: HashMap<String, String>,
    running: HashSet<String>,
    pending: Vec<Pending>,
    info: HashMap<String, SessionInfo>,
}

impl Live {
    pub fn watch(&mut self, roots: Vec<String>) {
        self.root_of.retain(|_, r| roots.contains(r));
        for r in &roots {
            self.root_of.insert(r.clone(), r.clone());
        }
        self.running.retain(|s| self.root_of.contains_key(s));
        let known = &self.root_of;
        self.pending.retain(|p| known.contains_key(p.session()));
        self.info.retain(|id, _| roots.contains(id));
        self.roots = roots;
    }

    fn root(&self, session: &str) -> Option<&str> {
        self.root_of.get(session).map(String::as_str)
    }

    /// Applies one stream event. Returns whether anything changed, and the root to read again
    /// when a run ended (its outcome, and requests the run dropped).
    pub fn apply(&mut self, ty: &str, d: &Value) -> (bool, Option<String>) {
        let sid = d["sessionID"].as_str().unwrap_or("");
        match ty {
            "session.created" => {
                let parent = d["parentID"].as_str().or(d["info"]["parentID"].as_str()).unwrap_or("");
                let child = if sid.is_empty() { d["info"]["id"].as_str().unwrap_or("") } else { sid };
                match self.root(parent).map(str::to_owned) {
                    Some(root) if !child.is_empty() => {
                        self.root_of.insert(child.to_owned(), root);
                        (false, None)
                    }
                    _ => (false, None),
                }
            }
            "session.execution.started" if self.root(sid).is_some() => (self.running.insert(sid.to_owned()), None),
            // A run interrupted by the server shutting down resumes later: still running.
            "session.execution.interrupted" if d["reason"].as_str() == Some("shutdown") => (false, None),
            "session.execution.succeeded" | "session.execution.failed" | "session.execution.interrupted" => match self.root(sid).map(str::to_owned) {
                Some(root) => {
                    self.running.remove(sid);
                    if sid == root {
                        let outcome = ty.trim_start_matches("session.execution.");
                        let info = self.info.entry(root.clone()).or_default();
                        info.outcome = Some(outcome.to_owned());
                    }
                    (true, Some(root))
                }
                None => (false, None),
            },
            "session.revert.staged" | "session.revert.cleared" | "session.revert.committed" if self.roots.iter().any(|r| r == sid) => {
                let revert = opencode_feature_history::rewind::reported(ty, d).flatten();
                let info = self.info.entry(sid.to_owned()).or_default();
                let changed = info.revert != revert;
                info.revert = revert;
                (changed, None)
            }
            "permission.asked" => self.add_pending(parse_permission(d)),
            "form.created" => self.add_pending(parse_form(d)),
            "permission.replied" => self.remove_pending(d["requestID"].as_str().unwrap_or("")),
            "form.replied" | "form.cancelled" => self.remove_pending(d["id"].as_str().unwrap_or("")),
            _ => (false, None),
        }
    }

    /// For an event a notification may be posted for: the session it's about, its watched root,
    /// and whether a subagent of the root is still running. Run endings count for roots only;
    /// requests for anyone in a watched family.
    pub fn notice(&self, ty: &str, d: &Value) -> Option<(String, String, bool)> {
        let form = if d["form"].is_object() { &d["form"] } else { d };
        let sid = match ty {
            "session.execution.succeeded" | "session.execution.failed" => d["sessionID"].as_str()?,
            "permission.asked" | "form.created" => form["sessionID"].as_str().or(d["sessionID"].as_str())?,
            _ => return None,
        };
        let root = self.root(sid)?;
        if ty.starts_with("session.") && sid != root {
            return None;
        }
        let running_child = self.running.iter().any(|s| s != root && self.root(s) == Some(root));
        Some((sid.to_owned(), root.to_owned(), running_child))
    }

    fn add_pending(&mut self, p: Option<Pending>) -> (bool, Option<String>) {
        match p {
            Some(p) if self.root(p.session()).is_some() && !self.pending.iter().any(|x| x.id() == p.id()) => {
                self.pending.push(p);
                (true, None)
            }
            _ => (false, None),
        }
    }

    fn remove_pending(&mut self, id: &str) -> (bool, Option<String>) {
        let before = self.pending.len();
        self.pending.retain(|p| p.id() != id);
        (self.pending.len() != before, None)
    }

    /// What a read of one root found: its info, subagents and the family's requests (per
    /// session; a session whose read failed keeps what it had). `complete`: every read worked,
    /// so a family member's request from a session not read is gone too.
    pub fn refreshed(&mut self, root: &str, info: Option<SessionInfo>, children: Vec<String>, pending: Vec<(String, Vec<Pending>)>, complete: bool) {
        if !self.roots.iter().any(|r| r == root) {
            return;
        }
        if let Some(info) = info {
            self.info.insert(root.to_owned(), info);
        }
        for c in children {
            self.root_of.insert(c, root.to_owned());
        }
        if complete {
            let (root_of, read) = (&self.root_of, &pending);
            self.pending.retain(|p| root_of.get(p.session()).is_none_or(|r| r != root) || read.iter().any(|(s, _)| s == p.session()));
        }
        for (session, list) in pending {
            self.pending.retain(|p| p.session() != session);
            self.pending.extend(list);
        }
    }

    /// The running sessions as `/api/session/active` lists them.
    pub fn set_running(&mut self, active: Vec<String>) {
        self.running = active.into_iter().filter(|s| self.root_of.contains_key(s)).collect();
    }

    fn family(&self, root: &str) -> Vec<&str> {
        self.root_of.iter().filter(|(_, r)| *r == root).map(|(s, _)| s.as_str()).collect()
    }

    pub fn state(&self, root: &str) -> SessionState {
        let family = self.family(root);
        let waiting = |permission: bool| self.pending.iter().any(|p| family.contains(&p.session()) && matches!(p, Pending::Permission { .. }) == permission);
        if waiting(true) {
            return SessionState::WaitingApproval;
        }
        if waiting(false) {
            return SessionState::WaitingInput;
        }
        if family.iter().any(|s| self.running.contains(*s)) {
            return SessionState::Running;
        }
        let Some(info) = self.info.get(root) else { return SessionState::Idle };
        match info.outcome.as_deref() {
            Some("failed") if info.unread() => SessionState::Failed,
            Some("succeeded") if info.unread() => SessionState::Finished,
            _ => SessionState::Idle,
        }
    }

    pub fn snapshot(&self) -> Vec<LiveSession> {
        self.roots
            .iter()
            .map(|root| {
                let family = self.family(root);
                let info = self.info.get(root);
                LiveSession {
                    id: root.clone(),
                    state: self.state(root),
                    pending: self.pending.iter().filter(|p| family.contains(&p.session())).cloned().collect(),
                    model: info.filter(|i| !i.model.id.is_empty()).map(|i| format!("{}/{}", i.model.provider, i.model.id)),
                    updated: info.map(|i| i.updated).unwrap_or(0),
                    idle: info.and_then(|i| i.idle),
                    revert: info.and_then(|i| i.revert.clone()),
                }
            })
            .collect()
    }
}

/// The live thread's state: the connection, the stream, `Live` and the focused transcript.
struct Runner {
    stream_tx: Sender<Msg>,
    emit: Box<dyn Fn(LiveEvent) + Send>,
    server: Option<Server>,
    /// The endpoint `server` was made for (URL and password), to notice the service moving.
    endpoint: Option<(String, Option<String>)>,
    hub: Option<EventHub>,
    failures: u32,
    live: Live,
    focus: Option<String>,
    transcript: Option<Transcript>,
    /// Suggest the next prompt after a run (`LiveCommand::Suggest`), and the run each session's
    /// last was asked for, by the time it went idle.
    suggest: bool,
    suggested: HashMap<String, i64>,
    /// The focused session's prompts the server admitted but hasn't delivered
    /// (`session.inbox.*`): one goes into the transcript as it's delivered.
    inbox: Inbox,
    dirty: bool,
    transcript_dirty: bool,
    last_emit: Instant,
    /// The folders to serve the `junction` MCP on, their connections while the service is up,
    /// and where those connections send their calls.
    folders: Vec<String>,
    mcp: HashMap<String, ClientMcp>,
    calls: Sender<McpCall>,
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

impl Runner {
    fn new(stream_tx: Sender<Msg>, emit: Box<dyn Fn(LiveEvent) + Send>) -> Runner {
        let (calls, rx) = mpsc::channel::<McpCall>();
        let tx = stream_tx.clone();
        // Ends once the runner and every connection (the senders) are gone.
        let _ = std::thread::Builder::new().name("junction-opencode-mcp".into()).spawn(move || {
            for call in rx {
                if tx.send(Msg::Call(Box::new(call))).is_err() {
                    return;
                }
            }
        });
        Runner {
            stream_tx,
            emit,
            server: None,
            endpoint: None,
            hub: None,
            failures: 0,
            live: Live::default(),
            focus: None,
            transcript: None,
            inbox: Inbox::default(),
            suggest: false,
            suggested: HashMap::new(),
            dirty: false,
            transcript_dirty: false,
            last_emit: Instant::now(),
            folders: Vec::new(),
            mcp: HashMap::new(),
            calls,
        }
    }

    fn run(mut self, rx: mpsc::Receiver<Msg>) {
        loop {
            if self.server.is_none() && !self.live.roots.is_empty() {
                self.open();
            }
            let wait = if self.dirty || self.transcript_dirty {
                EMIT_EVERY.saturating_sub(self.last_emit.elapsed())
            } else if self.server.is_none() && !self.live.roots.is_empty() {
                RETRY_EVERY
            } else {
                Duration::from_secs(3600)
            };
            match rx.recv_timeout(wait) {
                Ok(Msg::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                Ok(Msg::Cmd(cmd)) => self.command(cmd),
                Ok(Msg::Stream(m)) => self.incoming(*m),
                Ok(Msg::Suggested { session, idle, text }) => (self.emit)(LiveEvent::Suggestion { session, idle, text }),
                Ok(Msg::Call(call)) => self.call(*call),
                Ok(Msg::Commit(c)) => (self.emit)(LiveEvent::CommitSuggested(c)),
                Err(RecvTimeoutError::Timeout) => {}
            }
            if (self.dirty || self.transcript_dirty) && self.last_emit.elapsed() >= EMIT_EVERY {
                self.flush();
            }
        }
    }

    fn flush(&mut self) {
        if self.dirty {
            (self.emit)(LiveEvent::Sessions(self.live.snapshot()));
        }
        if self.transcript_dirty {
            (self.emit)(LiveEvent::Transcript(self.transcript.clone()));
        }
        self.dirty = false;
        self.transcript_dirty = false;
        self.last_emit = Instant::now();
    }

    /// Connects and opens the stream; the stream's first `Opened` reads everything.
    fn open(&mut self) {
        match connect() {
            Ok((server, _)) => {
                let (http, _) = endpoint();
                self.endpoint = Some((http.url, http.password));
                let hub = EventHub::start(server.clone(), STREAM_IDLE);
                let rx = hub.subscribe(std::sync::Arc::new(|| {}));
                let tx = self.stream_tx.clone();
                // Ends when the hub drops its subscriber (the hub dropped) or the thread is gone.
                let _ = std::thread::Builder::new().name("junction-opencode-stream".into()).spawn(move || {
                    for m in rx {
                        if tx.send(Msg::Stream(Box::new(m))).is_err() {
                            return;
                        }
                    }
                });
                self.server = Some(server);
                self.hub = Some(hub);
                self.failures = 0;
                self.serve_folders();
            }
            Err(e) => (self.emit)(LiveEvent::Online(Err(e))),
        }
    }

    fn close(&mut self) {
        self.hub = None;
        self.server = None;
        self.endpoint = None;
        close_later(self.mcp.drain().map(|(_, c)| c).collect());
    }

    /// Serves the `junction` MCP on each folder wanted, and stops serving the rest.
    fn serve_folders(&mut self) {
        let gone: Vec<String> = self.mcp.keys().filter(|d| !self.folders.contains(d)).cloned().collect();
        close_later(gone.iter().filter_map(|d| self.mcp.remove(d)).collect());
        let Some(server) = self.server.clone() else { return };
        for dir in &self.folders {
            if !self.mcp.contains_key(dir) {
                let opts = ClientMcpOptions::new(commit_tool::MCP_NAME, dir.clone(), commit_tool::tools()).with_instructions(commit_tool::INSTRUCTIONS);
                // Calls go through `calls`, whose thread blocks on them: nothing to wake.
                let conn = server.connect_client_mcp_with(opts, self.calls.clone(), Arc::new(|| {}));
                self.mcp.insert(dir.clone(), conn);
            }
        }
    }

    /// A `junction` MCP call: `suggest_commit` from a watched family (a subagent's counts as its
    /// root's). Checked against git on its own thread and answered there.
    fn call(&mut self, call: McpCall) {
        if call.name != commit_tool::TOOL {
            let name = call.name.clone();
            return call.respond(McpResult::error(format!("Unknown tool: {name}")));
        }
        let sid = call.session_id.clone().unwrap_or_default();
        let known = self.live.root(&sid).map(str::to_owned);
        let (server, roots, tx) = (self.server.clone(), self.live.roots.clone(), self.stream_tx.clone());
        let spawned = std::thread::Builder::new().name("junction-suggest-commit".into()).spawn(move || {
            // A subagent can call before its `session.created` arrives: walk up its parents.
            let root = known.or_else(|| server.and_then(|s| root_by_parents(&s, &sid, &roots)));
            let Some(root) = root else { return call.respond(McpResult::error(commit_tool::NOT_JUNCTION)) };
            match commit_tool::suggest(&call.directory, &root, &call.arguments, chrono::Utc::now().timestamp()) {
                Ok(c) => {
                    call.respond(McpResult::text(commit_tool::reply(&c)));
                    let _ = tx.send(Msg::Commit(c));
                }
                Err(e) => call.respond(McpResult::error(e)),
            }
        });
        if let Err(e) = spawned {
            crate::log::error(format_args!("suggest_commit thread: {e}"));
        }
    }

    fn incoming(&mut self, m: Incoming) {
        match m {
            Incoming::Opened | Incoming::Reconnected => {
                self.failures = 0;
                (self.emit)(LiveEvent::Online(Ok(())));
                self.resync();
            }
            Incoming::StreamDown(e) | Incoming::Unanswered(e) => {
                self.failures += 1;
                (self.emit)(LiveEvent::Online(Err(e.to_string())));
                // The service may have restarted elsewhere: start over from its registration.
                if self.failures >= REDISCOVER_AFTER {
                    let (http, _) = endpoint();
                    if self.endpoint.as_ref() != Some(&(http.url, http.password)) {
                        self.close();
                    }
                    self.failures = 0;
                }
            }
            Incoming::Event { ty, data } => self.event(&ty, &data),
            _ => {}
        }
    }

    fn event(&mut self, ty: &str, data: &Value) {
        let sid = data["sessionID"].as_str().unwrap_or("");
        if ty.starts_with("session.revert.") && self.live.roots.iter().any(|r| r == sid) {
            // A committed revert drops the messages it hid, here as on the server.
            if ty == "session.revert.committed"
                && let Some(boundary) = self.live.info.get(sid).and_then(|i| i.revert.clone())
                && let Some(t) = self.transcript.as_mut().filter(|t| t.session == sid)
            {
                let keep = t.visible_len(Some(&boundary));
                t.messages.truncate(keep);
                self.transcript_dirty = true;
            }
            (self.emit)(LiveEvent::Reverted { session: sid.to_owned(), ty: ty.to_owned(), data: data.clone() });
        }
        let (changed, ended) = self.live.apply(ty, data);
        self.dirty |= changed;
        self.notice(ty, data);
        if let Some(root) = ended {
            self.refresh(&root);
            self.suggest_next(&root);
        }
        if let Some(t) = &mut self.transcript
            && t.apply(ty, data, now_ms())
        {
            self.transcript_dirty = true;
        }
        self.inbox_event(ty, data);
    }

    /// Passes on what a system notification may be posted for (`LiveEvent::Notice`), for watched
    /// families only, and the requests that settled.
    fn notice(&mut self, ty: &str, data: &Value) {
        if let Some(id) = settled(ty, data) {
            return (self.emit)(LiveEvent::Settled(id.to_owned()));
        }
        let Some((session, root, running_child)) = self.live.notice(ty, data) else { return };
        (self.emit)(LiveEvent::Notice { ty: ty.to_owned(), data: data.clone(), session, root, running_child });
    }

    /// The transcript doesn't take `session.inbox.*`, the only events that carry a prompt: a
    /// delivered one goes in as the user's message, as OpenCode Desktop's inbox does, unless it's
    /// there already (Junction's own sends are echoed as they go). Covers the first prompt Start
    /// agent sends and prompts from OpenCode's other apps.
    fn inbox_event(&mut self, ty: &str, data: &Value) {
        let Some(focus) = self.focus.clone() else { return };
        if !ty.starts_with("session.inbox.") || data["sessionID"].as_str() != Some(focus.as_str()) {
            return;
        }
        if let InboxChange::Delivered(item) = self.inbox.apply(ty, data) {
            if !item.files.is_empty() {
                opencode_kit::model::set_user_files(&item.id, item.files);
            }
            self.echo(&focus, &item.id, &item.text);
        }
    }

    /// Asks for the next prompt of a run that just finished: OpenCode has no suggestion of its own,
    /// so it generates one from the session's context (`/session/{id}/generate`, which leaves the
    /// history alone; its tokens count toward the session), as T3 Code samples Codex's thread. Not
    /// after a failed run or one waiting on the user, and once per run.
    fn suggest_next(&mut self, root: &str) {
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

    /// Reads everything again: the running set, each root, and the focused transcript.
    fn resync(&mut self) {
        let Some(server) = self.server.clone() else { return };
        for root in self.live.roots.clone() {
            self.refresh(&root);
        }
        match server.get("/api/session/active") {
            Ok(v) => {
                let map = v.get("data").unwrap_or(&v);
                self.live.set_running(map.as_object().into_iter().flatten().map(|(k, _)| k.clone()).collect());
            }
            Err(e) => crate::log::error(format_args!("opencode active sessions: {e}")),
        }
        self.dirty = true;
        self.read_transcript();
    }

    /// One root: its info, its subagents and theirs (down `FAMILY_DEPTH` levels), and the
    /// family's pending requests. A request from a subagent's subagent answered while the stream
    /// was down goes too.
    fn refresh(&mut self, root: &str) {
        let Some(server) = &self.server else { return };
        let info = server.get(&format!("/api/session/{root}")).ok().map(|v| parse_session(v.get("data").unwrap_or(&v)));
        let mut family: Vec<String> = Vec::new();
        let mut level = vec![root.to_owned()];
        // Every level read: a session of the family that wasn't found is gone.
        let mut complete = true;
        for _ in 0..FAMILY_DEPTH {
            let mut next = Vec::new();
            for parent in &level {
                match server.children(parent) {
                    Ok(c) => next.extend(c.into_iter().map(|s| s.id).filter(|id| *id != root && !family.contains(id))),
                    Err(_) => complete = false,
                }
            }
            if next.is_empty() {
                break;
            }
            family.extend(next.iter().cloned());
            level = next;
        }
        let mut pending = Vec::new();
        for session in std::iter::once(root.to_owned()).chain(family.iter().cloned()) {
            // Either read failing keeps what the session had: never prune on an error.
            match (server.pending_permissions(&session), server.pending_forms(&session)) {
                (Ok(mut permissions), Ok(forms)) => {
                    permissions.extend(forms);
                    pending.push((session, permissions));
                }
                _ => complete = false,
            }
        }
        self.live.refreshed(root, info, family, pending, complete);
        self.dirty = true;
    }

    fn read_transcript(&mut self) {
        let (Some(server), Some(id)) = (&self.server, &self.focus) else { return };
        match server.read(&format!("/api/session/{id}/message?limit={TRANSCRIPT_PAGE}&order=desc")) {
            Ok(v) => {
                let fresh = parse_messages(&v);
                match &mut self.transcript {
                    Some(t) if t.session == *id => t.merge(fresh),
                    _ => self.transcript = Some(Transcript { session: id.clone(), messages: fresh }),
                }
                self.transcript_dirty = true;
            }
            Err(e) => (self.emit)(LiveEvent::Failed { session: id.clone(), error: format!("reading the transcript: {e}") }),
        }
    }

    fn command(&mut self, cmd: LiveCommand) {
        match cmd {
            LiveCommand::Suggest(on) => self.suggest = on,
            LiveCommand::Folders(dirs) => {
                self.folders = dirs;
                self.serve_folders();
            }
            LiveCommand::Watch(roots) => {
                let added: Vec<String> = roots.iter().filter(|r| !self.live.roots.contains(r)).cloned().collect();
                self.live.watch(roots);
                if self.live.roots.is_empty() {
                    self.close();
                }
                for root in added {
                    self.refresh(&root);
                }
                self.dirty = true;
            }
            LiveCommand::Focus(id) => {
                if id != self.focus {
                    self.focus = id;
                    self.transcript = None;
                    self.inbox = Inbox::default();
                    self.transcript_dirty = true;
                    // Drop the kit's per-message stores for transcripts no longer shown.
                    opencode_kit::model::retain_user_messages(&|_| false);
                    self.read_transcript();
                }
            }
            other => self.write(other),
        }
    }

    /// Adds a sent prompt to the focused transcript, unless it's there already.
    fn echo(&mut self, session: &str, id: &str, text: &str) {
        if let Some(t) = self.transcript.as_mut().filter(|t| t.session == session)
            && !t.messages.iter().any(|m| m.id() == id)
        {
            t.messages.push(Message::User { id: id.to_owned(), text: text.to_owned() });
            self.transcript_dirty = true;
        }
    }

    /// Rewind's and Fork's writes, as opencode-kit's write thread makes them: a tracked one's
    /// outcome goes back under its ticket, an untracked one's failure as `LiveEvent::Failed`.
    fn tracked(&mut self, server: &Server, w: Write) {
        let (ticket, w) = match w {
            Write::Tracked { ticket, write } => (Some(ticket), *write),
            w => (None, w),
        };
        let mut forked = None;
        let (session, result) = match w {
            Write::RevertStage { session, message, settle } => {
                let r = if settle { server.revert_to(&session, &message) } else { server.revert_stage(&session, &message) };
                (session, r.map(|_| ()))
            }
            Write::RevertClear(session) => {
                let r = server.revert_clear(&session);
                (session, r)
            }
            Write::RevertCommit(session) => {
                let r = server.revert_commit(&session);
                (session, r)
            }
            Write::Fork { session, before } => {
                let r = server.fork_session(&session, before.as_deref()).map(|info| forked = Some(info));
                (session, r)
            }
            _ => return,
        };
        match ticket {
            Some(ticket) => (self.emit)(LiveEvent::Written { ticket, result: Box::new(result.map(|()| forked)) }),
            None => {
                if let Err(e) = result {
                    (self.emit)(LiveEvent::Failed { session, error: e.to_string() });
                }
            }
        }
    }

    /// Takes back the echo of a prompt that didn't send.
    fn unecho(&mut self, session: &str, id: &str) {
        if let Some(t) = self.transcript.as_mut().filter(|t| t.session == session) {
            let before = t.messages.len();
            t.messages.retain(|m| m.id() != id);
            self.transcript_dirty |= t.messages.len() != before;
        }
    }

    /// The UI's requests: answered by the stream's events, or `LiveEvent::Failed`.
    fn write(&mut self, cmd: LiveCommand) {
        let Some(server) = self.server.clone() else {
            let error = "OpenCode isn't connected".to_owned();
            return match cmd {
                LiveCommand::Send { session, prompt, .. } => (self.emit)(LiveEvent::Unsent { session, id: prompt.id.unwrap_or_default(), error }),
                LiveCommand::Reply { session, .. }
                | LiveCommand::Answer { session, .. }
                | LiveCommand::CancelForm { session, .. }
                | LiveCommand::Stop(session) => (self.emit)(LiveEvent::Failed { session, error }),
                LiveCommand::Write(w) => {
                    let ticket = match w.0 {
                        Write::Tracked { ticket, .. } => ticket,
                        _ => return,
                    };
                    (self.emit)(LiveEvent::Written { ticket, result: Box::new(Err(WireError::from(error))) })
                }
                // Marking a run seen waits for the next connection.
                LiveCommand::Viewed { .. } => {}
                LiveCommand::Watch(_) | LiveCommand::Focus(_) | LiveCommand::Suggest(_) | LiveCommand::Folders(_) => {}
            };
        };
        let (session, result) = match cmd {
            LiveCommand::Reply { session, request, decision } => {
                let r = server.reply_permission(&session, &request, &decision);
                (session, r)
            }
            LiveCommand::Answer { session, form, answer } => {
                let r = server.reply_form(&session, &form, answer);
                (session, r)
            }
            LiveCommand::CancelForm { session, form } => {
                let r = server.cancel_form(&session, &form);
                (session, r)
            }
            LiveCommand::Write(w) => return self.tracked(&server, w.0),
            LiveCommand::Send { session, text, prompt, from_revert } => {
                // The server announces a prompt through its inbox (`session.inbox.*`), which the
                // transcript doesn't take: echo it now, as OpenCode Desktop does, under the id
                // the server's copy will carry.
                let id = prompt.id.clone().unwrap_or_default();
                self.echo(&session, &id, &text);
                let r = if from_revert { server.send_from_revert(&session, &prompt).map(|_| ()) } else { server.send(&session, &prompt).map(|_| ()) };
                if let Err(e) = r {
                    self.unecho(&session, &id);
                    return (self.emit)(LiveEvent::Unsent { session, id, error: e.to_string() });
                }
                (session, Ok(()))
            }
            LiveCommand::Stop(session) => {
                let r = server.stop(&session).map(|_| ());
                (session, r)
            }
            LiveCommand::Viewed { session, idle } => {
                let r = server.view(&session, idle);
                if r.is_ok()
                    && let Some(info) = self.live.info.get_mut(&session)
                {
                    info.viewed = Some(idle);
                    self.dirty = true;
                }
                (session, r)
            }
            LiveCommand::Watch(_) | LiveCommand::Focus(_) | LiveCommand::Suggest(_) | LiveCommand::Folders(_) => return,
        };
        if let Err(e) = result {
            (self.emit)(LiveEvent::Failed { session, error: e.to_string() });
        }
    }
}

/// The watched root `session` descends from, read up its parents (at most 8).
fn root_by_parents(server: &Server, session: &str, roots: &[String]) -> Option<String> {
    let mut cur = session.to_owned();
    for _ in 0..8 {
        if roots.contains(&cur) {
            return Some(cur);
        }
        let v = server.get_timeout(&format!("/api/session/{cur}"), Duration::from_secs(2)).ok()?;
        cur = v.get("data").unwrap_or(&v)["parentID"].as_str().filter(|p| !p.is_empty())?.to_owned();
    }
    None
}

/// Closes MCP connections on a thread of their own: a close joins the connection's thread.
fn close_later(conns: Vec<ClientMcp>) {
    if !conns.is_empty() {
        let _ = std::thread::Builder::new().name("junction-opencode-mcp-close".into()).spawn(move || drop(conns));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn live() -> Live {
        let mut l = Live::default();
        l.watch(vec!["ses_root".into()]);
        l
    }

    fn info(outcome: &str, idle: i64, viewed: Option<i64>) -> SessionInfo {
        SessionInfo { outcome: Some(outcome.into()), idle: Some(idle), viewed, ..SessionInfo::default() }
    }

    #[test]
    fn a_watched_sessions_revert_follows_its_events() {
        let mut l = live();
        let (changed, _) = l.apply("session.revert.staged", &json!({"sessionID": "ses_root", "revert": {"messageID": "msg_3"}}));
        assert!(changed);
        assert_eq!(l.snapshot()[0].revert.as_deref(), Some("msg_3"));
        l.apply("session.revert.cleared", &json!({"sessionID": "ses_root"}));
        assert_eq!(l.snapshot()[0].revert, None);
        let (changed, _) = l.apply("session.revert.staged", &json!({"sessionID": "ses_other", "revert": {"messageID": "msg_9"}}));
        assert!(!changed, "an unwatched session's is ignored");
    }

    #[test]
    fn a_run_is_running_until_it_ends_then_finished_until_viewed() {
        let mut l = live();
        assert_eq!(l.state("ses_root"), SessionState::Idle);
        l.apply("session.execution.started", &json!({"sessionID": "ses_root"}));
        assert_eq!(l.state("ses_root"), SessionState::Running);
        let (changed, ended) = l.apply("session.execution.succeeded", &json!({"sessionID": "ses_root"}));
        assert!(changed);
        assert_eq!(ended.as_deref(), Some("ses_root"), "reads the root again");
        l.refreshed("ses_root", Some(info("succeeded", 10, None)), vec![], vec![], false);
        assert_eq!(l.state("ses_root"), SessionState::Finished);
        l.refreshed("ses_root", Some(info("succeeded", 10, Some(10))), vec![], vec![], false);
        assert_eq!(l.state("ses_root"), SessionState::Idle);
        l.refreshed("ses_root", Some(info("failed", 20, Some(10))), vec![], vec![], false);
        assert_eq!(l.state("ses_root"), SessionState::Failed);
    }

    #[test]
    fn a_shutdown_interrupt_keeps_running() {
        let mut l = live();
        l.apply("session.execution.started", &json!({"sessionID": "ses_root"}));
        l.apply("session.execution.interrupted", &json!({"sessionID": "ses_root", "reason": "shutdown"}));
        assert_eq!(l.state("ses_root"), SessionState::Running);
    }

    #[test]
    fn a_subagents_requests_are_its_roots() {
        let mut l = live();
        l.apply("session.created", &json!({"sessionID": "ses_child", "parentID": "ses_root"}));
        l.apply("session.execution.started", &json!({"sessionID": "ses_child"}));
        assert_eq!(l.state("ses_root"), SessionState::Running, "a running subagent");
        let asked = json!({"id": "per_1", "sessionID": "ses_child", "action": "bash", "resources": ["git push"]});
        assert!(l.apply("permission.asked", &asked).0);
        assert!(!l.apply("permission.asked", &asked).0, "not twice");
        assert_eq!(l.state("ses_root"), SessionState::WaitingApproval);
        assert_eq!(l.snapshot()[0].pending.len(), 1);
        l.apply("permission.replied", &json!({"sessionID": "ses_child", "requestID": "per_1", "reply": "once"}));
        assert_eq!(l.state("ses_root"), SessionState::Running);
    }

    #[test]
    fn forms_are_waiting_for_input_and_others_sessions_are_ignored() {
        let mut l = live();
        let form = json!({"form": {"id": "frm_1", "sessionID": "ses_root", "state": "pending", "title": "Which?", "fields": []}});
        l.apply("form.created", &form);
        assert_eq!(l.state("ses_root"), SessionState::WaitingInput);
        l.apply("permission.asked", &json!({"id": "per_x", "sessionID": "ses_other", "action": "bash"}));
        assert_eq!(l.snapshot()[0].pending.len(), 1);
        l.apply("form.cancelled", &json!({"id": "frm_1", "sessionID": "ses_root"}));
        assert_eq!(l.state("ses_root"), SessionState::Idle);
    }

    #[test]
    fn a_read_replaces_a_sessions_requests_and_the_running_set_is_filtered() {
        let mut l = live();
        l.apply("permission.asked", &json!({"id": "per_old", "sessionID": "ses_root", "action": "edit"}));
        let fresh = parse_permission(&json!({"id": "per_new", "sessionID": "ses_root", "action": "bash"})).unwrap();
        l.refreshed("ses_root", None, vec!["ses_child".into()], vec![("ses_root".into(), vec![fresh])], false);
        let ids: Vec<String> = l.snapshot()[0].pending.iter().map(|p| p.id().to_owned()).collect();
        assert_eq!(ids, ["per_new"]);
        l.set_running(vec!["ses_child".into(), "ses_unrelated".into()]);
        assert_eq!(l.state("ses_root"), SessionState::WaitingApproval);
        l.refreshed("ses_root", None, vec![], vec![("ses_root".into(), vec![])], false);
        assert_eq!(l.state("ses_root"), SessionState::Running, "its subagent runs");
    }

    #[test]
    fn a_complete_read_drops_a_gone_subagents_requests() {
        let mut l = live();
        l.refreshed("ses_root", None, vec!["ses_child".into(), "ses_grandchild".into()], vec![], false);
        l.apply("permission.asked", &json!({"id": "per_deep", "sessionID": "ses_grandchild", "action": "bash"}));
        assert_eq!(l.state("ses_root"), SessionState::WaitingApproval);
        l.refreshed("ses_root", None, vec![], vec![("ses_root".into(), vec![])], false);
        assert_eq!(l.state("ses_root"), SessionState::WaitingApproval, "an incomplete read keeps it");
        l.refreshed("ses_root", None, vec!["ses_child".into(), "ses_grandchild".into()], vec![("ses_root".into(), vec![]), ("ses_child".into(), vec![]), ("ses_grandchild".into(), vec![])], true);
        assert_eq!(l.state("ses_root"), SessionState::Idle, "answered while the stream was down");
    }

    /// Watches and focuses a fresh, unprompted session in this repository (no agent runs), then
    /// deletes it. Needs a running service: `cargo test live_stream -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_stream() {
        let (server, _) = connect().unwrap();
        let id = opencode_kit::client::session_id();
        server.create_session_as(&id, env!("CARGO_MANIFEST_DIR"), None, None).unwrap();
        let (tx, rx) = mpsc::channel();
        let handle = spawn(move |e| {
            let _ = tx.send(e);
        });
        handle.send(LiveCommand::Watch(vec![id.clone()]));
        handle.send(LiveCommand::Focus(Some(id.clone())));
        let (mut online, mut snapshot, mut transcript) = (None, None, None);
        let deadline = Instant::now() + Duration::from_secs(10);
        while (online.is_none() || snapshot.is_none() || transcript.is_none()) && Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(LiveEvent::Online(r)) => online = Some(r),
                Ok(LiveEvent::Sessions(v)) if !v.is_empty() => snapshot = Some(v),
                Ok(LiveEvent::Transcript(Some(t))) => transcript = Some(t),
                Ok(other) => println!("{other:?}"),
                Err(_) => {}
            }
        }
        drop(handle);
        server.delete_session(&id).unwrap();
        println!("online {online:?}\nsessions {snapshot:?}\ntranscript {:?}", transcript.as_ref().map(|t| t.messages.len()));
        assert_eq!(online, Some(Ok(())));
        let snapshot = snapshot.expect("a snapshot");
        assert_eq!(snapshot[0].id, id);
        assert_eq!(snapshot[0].state, SessionState::Idle, "never prompted");
        assert_eq!(transcript.expect("a transcript").session, id);
    }

    /// The `junction` MCP against the real service, on a model (`JUNCTION_LIVE_MODEL`, default a
    /// free one): a session in a scratch repository with a change is asked to suggest a commit,
    /// and the suggestion arrives. Then a session that isn't watched is refused. Runs a model, so
    /// it's opt-in: `cargo test live_commit_tool -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_commit_tool() {
        use crate::sources::git::tests::Repo;
        use crate::sources::opencode;
        use opencode_kit::model::{ModelRef, Part};

        let models = opencode::models().unwrap();
        let want = std::env::var("JUNCTION_LIVE_MODEL").unwrap_or_else(|_| "opencode/big-pickle".into());
        let m = models.list.iter().map(|m| m.choice.clone()).find(|m| format!("{}/{}", m.provider, m.id) == want).unwrap_or_else(|| panic!("{want} isn't offered"));
        let model = ModelRef { id: m.id, provider: m.provider, variant: String::new() };
        let repo = Repo::new("live-mcp");
        repo.write("a.txt", "one\nchanged\n");
        let dir = repo.0.to_string_lossy().into_owned();
        let (server, _) = connect().unwrap();
        let (mine, other) = (opencode_kit::client::session_id(), opencode_kit::client::session_id());
        for id in [&mine, &other] {
            server.create_session_as(id, &dir, None, Some(&model)).unwrap();
        }
        struct Cleanup(Server, Vec<String>);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                for id in &self.1 {
                    let _ = self.0.delete_session(id);
                }
            }
        }
        let _cleanup = Cleanup(server.clone(), vec![mine.clone(), other.clone()]);

        let (tx, rx) = mpsc::channel();
        let handle = spawn(move |e| {
            let _ = tx.send(e);
        });
        handle.send(LiveCommand::Watch(vec![mine.clone()]));
        handle.send(LiveCommand::Folders(vec![dir.clone()]));
        handle.send(LiveCommand::Focus(Some(mine.clone())));
        // The service lists a client MCP's tools a moment after it attaches.
        std::thread::sleep(Duration::from_secs(3));
        let ask = "Call your suggest_commit tool (from the junction MCP) once, with the message \"Change a\" and the files [\"a.txt\"]. Then reply with exactly the tool's result text, and nothing else.";
        server.send(&mine, &Prompt { text: ask.into(), ..Prompt::default() }).unwrap();

        let deadline = Instant::now() + Duration::from_secs(180);
        let (mut suggested, mut tools) = (None, Vec::new());
        while suggested.is_none() && Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(250)) {
                Ok(LiveEvent::CommitSuggested(c)) => suggested = Some(c),
                Ok(LiveEvent::Transcript(Some(t))) => {
                    tools = t.messages.iter().flat_map(|m| if let Message::Assistant(a) = m { a.parts.clone() } else { vec![] }).filter_map(|p| if let Part::Tool { name, .. } = p { Some(name) } else { None }).collect();
                }
                _ => {}
            }
        }
        println!("tools called: {tools:?}");
        let c = suggested.expect("the agent suggested a commit");
        println!("suggested: {c:?}");
        assert_eq!((c.session.as_str(), c.message.as_str(), c.files.clone()), (mine.as_str(), "Change a", vec!["a.txt".to_owned()]));
        assert_eq!(crate::sources::git::freshness(&repo.0, &c.files, &c.fingerprint), Ok(crate::sources::git::Freshness::Same));

        // What the model was told about the MCP up front (its `instructions`), in its own words.
        let quote = "Without using any tools: quote verbatim any instructions in your system prompt about the junction MCP server or Junction. If there are none, reply NONE.";
        server.send(&mine, &Prompt { text: quote.into(), ..Prompt::default() }).unwrap();
        std::thread::sleep(Duration::from_secs(2));
        let deadline = Instant::now() + Duration::from_secs(120);
        while Instant::now() < deadline && server.get("/api/session/active").map(|v| v.get("data").unwrap_or(&v).as_object().is_some_and(|o| o.contains_key(&mine))).unwrap_or(false) {
            std::thread::sleep(Duration::from_millis(500));
        }
        let said = server.read(&format!("/api/session/{mine}/message?limit=4&order=desc")).unwrap();
        let reply = parse_messages(&said).into_iter().rev().find_map(|m| match m {
            Message::Assistant(a) => Some(a.parts.iter().filter_map(|p| if let Part::Text { text } = p { Some(text.clone()) } else { None }).collect::<String>()),
            _ => None,
        });
        println!("what it was told: {reply:?}");

        // A session Junction doesn't watch is told no, and nothing is suggested.
        server.send(&other, &Prompt { text: ask.into(), ..Prompt::default() }).unwrap();
        let deadline = Instant::now() + Duration::from_secs(120);
        let mut idle = false;
        while !idle && Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(250)) {
                Ok(LiveEvent::CommitSuggested(c)) => panic!("an unwatched session's suggestion went through: {c:?}"),
                Err(_) => idle = server.get("/api/session/active").map(|v| !v.get("data").unwrap_or(&v).as_object().is_some_and(|o| o.contains_key(&other))).unwrap_or(false),
                _ => {}
            }
        }
        let reply = server.read(&format!("/api/session/{other}/message?limit=10&order=desc")).unwrap();
        println!("the unwatched session's messages: {}", serde_json::to_string(&reply).unwrap().chars().take(1500).collect::<String>());
        drop(handle);
    }

    /// The whole flow against the real service, on a model (`JUNCTION_LIVE_MODEL`, default a
    /// free one): Start agent's worktree and session in a scratch repository, its first prompt, the
    /// live thread's status and transcript, a reply from the composer, a permission and a question
    /// answered from the dock, Stop, then deleting it. Runs a model, so it's opt-in:
    /// `cargo test live_agent_run -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_agent_run() {
        use crate::settings::Checkout;
        use crate::sources::opencode::{self, StartRequest, Status};
        use opencode_kit::model::{FieldKind, Part};

        assert!(matches!(opencode::check(), Status::Connected { .. }), "{:?}", opencode::check());
        let models = opencode::models().unwrap();
        let want = std::env::var("JUNCTION_LIVE_MODEL").unwrap_or_else(|_| "opencode/big-pickle".into());
        let model = models.list.iter().map(|m| m.choice.clone()).find(|m| format!("{}/{}", m.provider, m.id) == want).unwrap_or_else(|| panic!("{want} isn't offered"));
        println!("model {want}");

        // A scratch repository with one commit, for the worktree.
        let repo = std::env::temp_dir().join(format!("junction-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&repo);
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("README.md"), "# scratch\n").unwrap();
        // Bash asks first here, whatever the user's own config allows, so the run meets a permission.
        std::fs::write(repo.join("opencode.json"), r#"{"permission": {"bash": "ask"}}"#).unwrap();
        let git = |args: &[&str]| assert!(std::process::Command::new("git").args(args).current_dir(&repo).output().unwrap().status.success(), "git {args:?}");
        git(&["init", "-q"]);
        git(&["add", "."]);
        git(&["-c", "user.name=junction", "-c", "user.email=junction@localhost", "commit", "-qm", "scratch"]);
        let repo = repo.canonicalize().unwrap();

        let mut ticket = crate::model::ticket("ENROLY-1", "To Do", "To Do");
        ticket.summary = "Junction live run".into();
        let req = StartRequest { ticket, checkout: Checkout::at(repo.to_str().unwrap()), worktree: true, instructions: String::new(), model: Some(model) };
        let created = opencode::create(&req, 0).expect("Start agent makes the worktree and session");
        let id = created.session.id.clone();
        let dir = created.session.directory.clone();
        println!("session {id} in {dir}");
        // Deletes the session and removes its worktree and the scratch repository, pass or fail.
        struct Cleanup(String, String, std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = opencode::delete_session(&self.0);
                if let Ok((server, _)) = opencode::connect()
                    && let Ok(loc) = server.resolve_location(&self.1)
                    && let Err(e) = server.remove_worktree(&loc.project_id, &self.1)
                {
                    println!("removing the worktree {}: {e}", self.1);
                }
                // OpenCode leaves the project's folder of worktrees; it's empty now.
                if let Some(parent) = std::path::Path::new(&self.1).parent() {
                    let _ = std::fs::remove_dir(parent);
                }
                let _ = std::fs::remove_dir_all(&self.2);
            }
        }
        let _cleanup = Cleanup(id.clone(), dir.clone(), repo.clone());
        assert_ne!(dir, repo.to_str().unwrap(), "a worktree, not the checkout");
        assert!(std::path::Path::new(&dir).join("README.md").exists(), "the worktree has the repository's files");

        let (tx, rx) = mpsc::channel();
        let handle = spawn(move |e| {
            let _ = tx.send(e);
        });
        handle.send(LiveCommand::Suggest(true));
        handle.send(LiveCommand::Watch(vec![id.clone()]));
        handle.send(LiveCommand::Focus(Some(id.clone())));

        // Follows the live thread until `done` says so (or 3 minutes), answering what the agent
        // asks with `answer`. Returns the last status and transcript.
        #[derive(Default)]
        struct Seen {
            states: Vec<SessionState>,
            transcript: Option<Transcript>,
            permissions: usize,
            forms: usize,
            failures: Vec<String>,
            suggestions: Vec<String>,
        }
        let follow = |seen: &mut Seen, done: &dyn Fn(&Seen) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(180);
            let mut answered = HashSet::new();
            while !done(seen) {
                assert!(Instant::now() < deadline, "timed out; states {:?}", seen.states);
                match rx.recv_timeout(Duration::from_millis(250)) {
                    Ok(LiveEvent::Sessions(v)) => {
                        let Some(me) = v.into_iter().find(|l| l.id == id) else { continue };
                        if seen.states.last() != Some(&me.state) {
                            println!("  state {:?}", me.state);
                            seen.states.push(me.state);
                        }
                        for p in me.pending {
                            if !answered.insert(p.id().to_owned()) {
                                continue;
                            }
                            match p {
                                Pending::Permission { id: request, action, resources, .. } => {
                                    println!("  permission {action} {resources:?}: once");
                                    seen.permissions += 1;
                                    handle.send(LiveCommand::Reply { session: id.clone(), request, decision: "once".into() });
                                }
                                Pending::Form { id: form, title, fields, .. } => {
                                    println!("  question {title:?}: {:?}", fields.iter().map(|f| (&f.title, f.options.iter().map(|o| &o.label).collect::<Vec<_>>())).collect::<Vec<_>>());
                                    seen.forms += 1;
                                    let answer: serde_json::Map<String, Value> = fields
                                        .iter()
                                        .map(|f| {
                                            let pick = f.options.iter().find(|o| o.label.to_lowercase().contains("blue")).or(f.options.first()).map_or("blue".to_owned(), |o| o.value.clone());
                                            let v = match f.kind {
                                                FieldKind::Multi => json!([pick]),
                                                FieldKind::Boolean => json!(true),
                                                _ => json!(pick),
                                            };
                                            (f.key.clone(), v)
                                        })
                                        .collect();
                                    handle.send(LiveCommand::Answer { session: id.clone(), form, answer: Value::Object(answer) });
                                }
                            }
                        }
                    }
                    Ok(LiveEvent::Transcript(t)) => seen.transcript = t,
                    Ok(LiveEvent::Suggestion { text, .. }) => {
                        println!("  suggested: {text:?}");
                        seen.suggestions.push(text);
                    }
                    Ok(LiveEvent::Failed { error, .. } | LiveEvent::Unsent { error, .. }) => {
                        println!("  failed: {error}");
                        seen.failures.push(error);
                    }
                    Ok(LiveEvent::Online(r)) => assert_eq!(r, Ok(()), "the event stream opens"),
                    Ok(LiveEvent::Notice { ty, session, .. }) => println!("  notice {ty} for {session}"),
                    Ok(LiveEvent::Settled(_) | LiveEvent::Reverted { .. } | LiveEvent::Written { .. } | LiveEvent::CommitSuggested(_)) | Err(_) => {}
                }
            }
        };
        let replies = |seen: &Seen| -> String {
            let t = seen.transcript.as_ref().map_or(&[][..], |t| &t.messages[..]);
            t.iter()
                .filter_map(|m| match m {
                    Message::Assistant(a) => Some(a.parts.iter().filter_map(|p| if let Part::Text { text } = p { Some(text.as_str()) } else { None }).collect::<Vec<_>>().join("")),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        let running_then_idle = |seen: &Seen, from: usize| {
            let after = &seen.states[from.min(seen.states.len())..];
            after.contains(&SessionState::Running) && matches!(after.last(), Some(SessionState::Finished | SessionState::Idle | SessionState::Failed))
        };
        let send = |text: &str| {
            let prompt = Prompt { id: Some(opencode_kit::client::message_id()), text: text.to_owned(), ..Prompt::default() };
            handle.send(LiveCommand::Send { session: id.clone(), text: text.to_owned(), prompt: Box::new(prompt), from_revert: false });
        };
        let mut seen = Seen::default();

        // 1. The first prompt, as Start agent sends it (here a short one, not the ticket's).
        println!("1. first prompt");
        let first = crate::store::FirstPrompt { text: "Reply with exactly the word PONG and nothing else. Don't use any tools.".into(), message_id: created.prompt.message_id.clone() };
        opencode::send_first(&created.server, &id, &first).expect("the first prompt sends");
        follow(&mut seen, &|s| running_then_idle(s, 0) && replies(s).contains("PONG"));
        assert!(replies(&seen).contains("PONG"), "the transcript has the reply: {:?}", replies(&seen));
        assert!(seen.transcript.as_ref().unwrap().messages.iter().any(|m| matches!(m, Message::User { text, .. } if text.contains("PONG"))), "and the prompt");

        // 2. A reply from the composer, running a command (a permission, if OpenCode asks).
        println!("2. reply with a command");
        let from = seen.states.len();
        send("Run this exact shell command with your bash tool: `echo junction-ok > probe.txt`. Then reply with exactly DONE.");
        follow(&mut seen, &|s| running_then_idle(s, from) && replies(s).contains("DONE"));
        assert_eq!(std::fs::read_to_string(std::path::Path::new(&dir).join("probe.txt")).unwrap_or_default().trim(), "junction-ok", "the command ran in the worktree");
        assert!(seen.permissions >= 1, "bash asked first (the scratch repository's opencode.json)");
        assert!(seen.states[from..].contains(&SessionState::WaitingApproval), "the board showed it waiting on approval");

        // 3. A question, answered from the dock.
        println!("3. question");
        let from = seen.states.len();
        send("Use your question tool to ask me one question: which colour, with the options red and blue. Then reply with exactly CHOSE: followed by my answer.");
        follow(&mut seen, &|s| running_then_idle(s, from) && replies(s).contains("CHOSE"));
        let chose = replies(&seen).to_lowercase();
        if seen.forms == 0 {
            println!("  (the model didn't use the question tool)");
        } else {
            assert!(chose.contains("chose: blue") || chose.contains("chose:blue"), "the answer reached the agent: {chose}");
        }

        // 4. Stop, mid-run.
        println!("4. stop");
        let from = seen.states.len();
        send("Run this exact shell command with your bash tool: `sleep 60`. Then reply with exactly SLEPT.");
        follow(&mut seen, &|s| s.states[from.min(s.states.len())..].contains(&SessionState::Running));
        let stopped_at = Instant::now();
        handle.send(LiveCommand::Stop(id.clone()));
        follow(&mut seen, &|s| running_then_idle(s, from));
        assert!(stopped_at.elapsed() < Duration::from_secs(30), "Stop ends the run, not the command finishing");
        assert!(!replies(&seen).contains("SLEPT"));

        // Each finished run's next prompt, generated from the session: at least one of these
        // turns has a clear one (the first, "reply PONG", rightly has none). Generating adds
        // nothing to the history: the transcript counted only the prompts and replies.
        // Generating takes a second or three, and the next prompt here goes at once: wait for one
        // still under way.
        let until = Instant::now() + Duration::from_secs(20);
        while seen.suggestions.is_empty() && Instant::now() < until {
            if let Ok(LiveEvent::Suggestion { text, .. }) = rx.recv_timeout(Duration::from_millis(250)) {
                seen.suggestions.push(text);
            }
        }
        println!("suggestions {:?}", seen.suggestions);
        assert!(!seen.suggestions.is_empty(), "a suggestion after a finished run");
        assert!(seen.suggestions.iter().all(|t| !t.eq_ignore_ascii_case("none")));

        // 5. Viewed, then delete, as the detail pane's X does; the worktree is removed by hand.
        handle.send(LiveCommand::Viewed { session: id.clone(), idle: chrono::Utc::now().timestamp_millis() });
        drop(handle);
        println!("states {:?}, permissions {}, questions {}, failures {:?}", seen.states, seen.permissions, seen.forms, seen.failures);
        opencode::delete_session(&id).unwrap();
        let (server, _) = opencode::connect().unwrap();
        assert!(server.get(&format!("/api/session/{id}")).is_err(), "deleted");
        assert!(seen.failures.is_empty(), "{:?}", seen.failures);
    }

    #[test]
    fn a_generated_suggestion_is_one_unquoted_line_and_none_is_none() {
        assert_eq!(suggestion("  Add a test for it.\n"), Some("Add a test for it.".into()));
        assert_eq!(suggestion("\"Run the tests\""), Some("Run the tests".into()));
        assert_eq!(suggestion("`cat probe.txt`"), Some("cat probe.txt".into()));
        assert_eq!(suggestion("Commit it\nthen push"), Some("Commit it".into()));
        for none in ["NONE", "none.", "\"NONE\"", "", "  \n "] {
            assert_eq!(suggestion(none), None, "{none:?}");
        }
    }

    #[test]
    fn a_prompt_the_server_delivers_joins_the_focused_transcript_once() {
        let (tx, _rx) = mpsc::channel();
        let mut r = Runner::new(tx, Box::new(|_| {}));
        r.focus = Some("ses_root".into());
        r.transcript = Some(Transcript { session: "ses_root".into(), messages: vec![] });
        let enqueued = |session: &str, id: &str| json!({"sessionID": session, "inboxID": id, "item": {"type": "user", "delivery": "steer", "payload": {"text": "Plan ENROLY-1"}}});
        let delivered = |session: &str, id: &str| json!({"sessionID": session, "inboxID": id});
        r.event("session.inbox.enqueued", &enqueued("ses_other", "msg_0"));
        r.event("session.inbox.delivered", &delivered("ses_other", "msg_0"));
        r.event("session.inbox.enqueued", &enqueued("ses_root", "msg_1"));
        assert!(r.transcript.as_ref().unwrap().messages.is_empty(), "not another session's, and not before it's delivered");
        r.event("session.inbox.delivered", &delivered("ses_root", "msg_1"));
        let users = |r: &Runner| r.transcript.as_ref().unwrap().messages.iter().filter(|m| matches!(m, Message::User { text, .. } if text == "Plan ENROLY-1")).count();
        assert_eq!(users(&r), 1);
        r.echo("ses_root", "msg_1", "Plan ENROLY-1");
        r.event("session.inbox.delivered", &delivered("ses_root", "msg_1"));
        assert_eq!(users(&r), 1, "once");
    }

    #[test]
    fn a_sent_prompt_is_echoed_once_into_its_sessions_transcript_and_taken_back_on_failure() {
        let (tx, _rx) = mpsc::channel();
        let mut r = Runner::new(tx, Box::new(|_| {}));
        r.transcript = Some(Transcript { session: "ses_root".into(), messages: vec![] });
        r.echo("ses_other", "msg_1", "not this one");
        assert!(r.transcript.as_ref().unwrap().messages.is_empty(), "another session's transcript");
        r.echo("ses_root", "msg_1", "Add a test");
        r.echo("ses_root", "msg_1", "Add a test");
        assert_eq!(r.transcript.as_ref().unwrap().messages.len(), 1, "once");
        assert!(r.transcript_dirty);
        r.unecho("ses_root", "msg_1");
        assert!(r.transcript.as_ref().unwrap().messages.is_empty());
    }

    #[test]
    fn unwatching_drops_a_family() {
        let mut l = live();
        l.apply("session.created", &json!({"sessionID": "ses_child", "parentID": "ses_root"}));
        l.apply("permission.asked", &json!({"id": "per_1", "sessionID": "ses_child", "action": "bash"}));
        l.watch(vec![]);
        assert!(l.snapshot().is_empty());
        assert!(l.pending.is_empty());
        assert!(l.root_of.is_empty());
    }
}
