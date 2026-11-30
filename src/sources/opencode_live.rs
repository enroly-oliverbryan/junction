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
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use opencode_kit::client::{EventHub, Incoming, Prompt, Server};
use opencode_kit::model::{Message, Pending, SessionInfo, Transcript, parse_form, parse_messages, parse_permission, parse_session};
use serde_json::Value;

use super::opencode::{connect, endpoint};
use crate::model::SessionState;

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
    Send { session: String, text: String, prompt: Box<Prompt> },
    Stop(String),
    /// The UI showed the session's finished run: OpenCode stops counting it as unread.
    Viewed { session: String, idle: i64 },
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
}

enum Msg {
    Cmd(LiveCommand),
    Stream(Box<Incoming>),
    Stop,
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
        eprintln!("junction: opencode live thread: {e}");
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
            "permission.asked" => self.add_pending(parse_permission(d)),
            "form.created" => self.add_pending(parse_form(d)),
            "permission.replied" => self.remove_pending(d["requestID"].as_str().unwrap_or("")),
            "form.replied" | "form.cancelled" => self.remove_pending(d["id"].as_str().unwrap_or("")),
            _ => (false, None),
        }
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
    /// session; a session whose read failed keeps what it had).
    pub fn refreshed(&mut self, root: &str, info: Option<SessionInfo>, children: Vec<String>, pending: Vec<(String, Vec<Pending>)>) {
        if !self.roots.iter().any(|r| r == root) {
            return;
        }
        if let Some(info) = info {
            self.info.insert(root.to_owned(), info);
        }
        for c in children {
            self.root_of.insert(c, root.to_owned());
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
    dirty: bool,
    transcript_dirty: bool,
    last_emit: Instant,
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

impl Runner {
    fn new(stream_tx: Sender<Msg>, emit: Box<dyn Fn(LiveEvent) + Send>) -> Runner {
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
            dirty: false,
            transcript_dirty: false,
            last_emit: Instant::now(),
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
            }
            Err(e) => (self.emit)(LiveEvent::Online(Err(e))),
        }
    }

    fn close(&mut self) {
        self.hub = None;
        self.server = None;
        self.endpoint = None;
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
        let (changed, ended) = self.live.apply(ty, data);
        self.dirty |= changed;
        if let Some(root) = ended {
            self.refresh(&root);
        }
        if let Some(t) = &mut self.transcript
            && t.apply(ty, data, now_ms())
        {
            self.transcript_dirty = true;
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
            Err(e) => eprintln!("junction: opencode active sessions: {e}"),
        }
        self.dirty = true;
        self.read_transcript();
    }

    /// One root: its info, subagents and the family's pending requests.
    fn refresh(&mut self, root: &str) {
        let Some(server) = &self.server else { return };
        let info = server.get(&format!("/api/session/{root}")).ok().map(|v| parse_session(v.get("data").unwrap_or(&v)));
        let children: Vec<String> = server.children(root).map(|c| c.into_iter().map(|s| s.id).collect()).unwrap_or_default();
        let mut pending = Vec::new();
        for session in std::iter::once(root.to_owned()).chain(children.iter().cloned()) {
            // Either read failing keeps what the session had: never prune on an error.
            if let (Ok(mut permissions), Ok(forms)) = (server.pending_permissions(&session), server.pending_forms(&session)) {
                permissions.extend(forms);
                pending.push((session, permissions));
            }
        }
        self.live.refreshed(root, info, children, pending);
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
            return (self.emit)(LiveEvent::Failed { session: String::new(), error: "OpenCode isn't connected".into() });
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
            LiveCommand::Send { session, text, prompt } => {
                // The server announces a prompt through its inbox (`session.inbox.*`), which the
                // transcript doesn't take: echo it now, as OpenCode Desktop does, under the id
                // the server's copy will carry.
                let id = prompt.id.clone().unwrap_or_default();
                self.echo(&session, &id, &text);
                let r = server.send(&session, &prompt).map(|_| ());
                if r.is_err() {
                    self.unecho(&session, &id);
                }
                (session, r)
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
            LiveCommand::Watch(_) | LiveCommand::Focus(_) => return,
        };
        if let Err(e) = result {
            (self.emit)(LiveEvent::Failed { session, error: e.to_string() });
        }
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
    fn a_run_is_running_until_it_ends_then_finished_until_viewed() {
        let mut l = live();
        assert_eq!(l.state("ses_root"), SessionState::Idle);
        l.apply("session.execution.started", &json!({"sessionID": "ses_root"}));
        assert_eq!(l.state("ses_root"), SessionState::Running);
        let (changed, ended) = l.apply("session.execution.succeeded", &json!({"sessionID": "ses_root"}));
        assert!(changed);
        assert_eq!(ended.as_deref(), Some("ses_root"), "reads the root again");
        l.refreshed("ses_root", Some(info("succeeded", 10, None)), vec![], vec![]);
        assert_eq!(l.state("ses_root"), SessionState::Finished);
        l.refreshed("ses_root", Some(info("succeeded", 10, Some(10))), vec![], vec![]);
        assert_eq!(l.state("ses_root"), SessionState::Idle);
        l.refreshed("ses_root", Some(info("failed", 20, Some(10))), vec![], vec![]);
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
        l.refreshed("ses_root", None, vec!["ses_child".into()], vec![("ses_root".into(), vec![fresh])]);
        let ids: Vec<String> = l.snapshot()[0].pending.iter().map(|p| p.id().to_owned()).collect();
        assert_eq!(ids, ["per_new"]);
        l.set_running(vec!["ses_child".into(), "ses_unrelated".into()]);
        assert_eq!(l.state("ses_root"), SessionState::WaitingApproval);
        l.refreshed("ses_root", None, vec![], vec![("ses_root".into(), vec![])]);
        assert_eq!(l.state("ses_root"), SessionState::Running, "its subagent runs");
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
