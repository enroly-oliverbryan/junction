//! Live state of the OpenCode sessions Junction started: each one's status and what it waits on
//! (permissions, forms), from the service's event stream (`/api/event`, `opencode-kit`'s
//! `EventHub`), plus the transcript of the one in focus. Its own thread: the stream and every
//! request block, and the UI only sees snapshots (`sync::Event::AgentLive`, `AgentTranscript`).
//!
//! A session's subagents (`task` tool children) are part of its family: a permission one asks
//! for is the root session waiting on approval. So is a background job (a shell, subagent or
//! script a run left going, `experimental.job.*`): its session is running until it ends. After the stream (re)opens, or a run ends,
//! status and pending requests are read again over HTTP, since requests asked while the stream
//! was down never arrive as events, and an interrupted run drops its requests without one.

use std::collections::HashMap;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use opencode_kit::client::{EventHub, Incoming, Prompt, Server, Ticket, Write};
use opencode_kit::client_mcp::{ClientMcp, McpCall};
use opencode_kit::wire_error::WireError;
use opencode_feature_subagents::{SubagentReply, SubagentRequest};
use opencode_kit::model::{Inbox, InboxChange, JobListQuery, JobStatus, Message, Pending, SessionInfo, Transcript, parse_messages, parse_session};
use serde_json::Value;

mod live;
mod mcp;
mod suggest;

pub use live::Live;
use mcp::close_later;

use super::context_tool;
use super::opencode::{connect, endpoint};
use crate::model::{CommitSuggestion, PrSuggestion, SessionState};

/// A transcript as the chat shows it: older sessions' first prompts without the Junction
/// briefing they carried (`commit_tool::unbriefed`; newer ones get it as a synthetic of its own,
/// which the timeline doesn't show), and the master's quiet turns hidden (`master::quiet`).
fn unbriefed(mut t: Transcript) -> Transcript {
    crate::master::quiet::hide(&mut t);
    for m in &mut t.messages {
        if let Message::User { text, .. } = m {
            let full = text.as_cow();
            let shown = super::commit_tool::unbriefed(&full);
            if shown.len() != full.len() {
                let shown = opencode_kit::model::ProseText::settled(shown);
                drop(full);
                *text = shown;
            }
        }
    }
    t
}

/// The cursor to the page after `page` (newest first: older messages), read off its `cursor.next`;
/// None when it has none, or `page` held fewer than a page's messages: the session's first is in it.
fn older_cursor(page: &Value) -> Option<String> {
    if page["data"].as_array().map_or(0, Vec::len) < TRANSCRIPT_PAGE {
        return None;
    }
    page["cursor"]["next"].as_str().filter(|c| !c.is_empty()).map(str::to_owned)
}

/// `s` percent-encoded for a query string (the server's cursors are base64url, so this is
/// mostly a guard).
fn query_value(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// A transcript of `session` holding `messages` (its other fields are opencode-kit's own).
pub fn transcript(session: impl Into<String>, messages: Vec<Message>) -> Transcript {
    let mut t = Transcript::default();
    t.session = session.into();
    t.messages = messages;
    t
}

/// The stream's read idle timeout: the server's heartbeat comes every 15 s.
const STREAM_IDLE: Duration = Duration::from_secs(45);
/// At most this often a snapshot goes to the UI while text streams in.
const EMIT_EVERY: Duration = Duration::from_millis(120);
/// How long to wait between tries while the service can't be reached at all.
const RETRY_EVERY: Duration = Duration::from_secs(5);
/// Consecutive stream failures after which the registration is read again (the service may
/// have restarted on another port).
const REDISCOVER_AFTER: u32 = 3;
/// How soon after a Stop the running sessions are read back from the server.
const RECHECK_AFTER_STOP: Duration = Duration::from_secs(3);
/// How often the running sessions are read back from the server while any shows running: a
/// run's end missed on the stream would otherwise leave it running until the stream reconnects.
const RECHECK_EVERY: Duration = Duration::from_secs(30);
/// Messages read into a transcript: the newest ones.
const TRANSCRIPT_PAGE: usize = 80;
/// Levels of subagents under a root a read goes down.
const FAMILY_DEPTH: usize = 4;

/// One watched session as the UI shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct LiveSession {
    pub id: String,
    /// OpenCode's title for it; empty while it has the default one (`live::own_title`).
    pub title: String,
    /// The folder it works in, as OpenCode has it now (it follows `session.moved`); empty while
    /// unread.
    pub directory: String,
    pub state: SessionState,
    /// What its family waits on, oldest first.
    pub pending: Vec<Pending>,
    /// The model and effort it runs with, when known.
    pub model: Option<opencode_kit::model::ModelRef>,
    /// The agent it runs as; empty for the service's default.
    pub agent: String,
    /// Unix ms of its last change.
    pub updated: i64,
    /// Unix ms it last went idle, for marking that seen (`LiveCommand::Viewed`).
    pub idle: Option<i64>,
    /// Unix ms its latest run started, for the chat header's run time (`time.busy`).
    pub busy: Option<i64>,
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
    /// Read the focused transcript's next page of older messages, as the chat scrolls near its
    /// top (`TimelineHost::on_timeline_near_top`); answered by `LiveEvent::Transcript` and
    /// `LiveEvent::MoreAbove`.
    LoadOlder(String),
    /// `decision`: `once`, `always` or `reject`.
    Reply { session: String, request: String, decision: String },
    Answer { session: String, form: String, answer: Value },
    CancelForm { session: String, form: String },
    /// A reply, under the message id the UI echoed it as (`prompt.id`), so the server's copy
    /// replaces the echo rather than doubling it. `text` is what the echo shows.
    /// `from_revert` when the session had a staged revert, which the send commits first.
    /// `briefing`: the session's folder when this is its first prompt, which goes after Junction's
    /// briefing for it (`commit_tool::send_briefing`).
    Send { session: String, text: String, prompt: Box<Prompt>, from_revert: bool, briefing: Option<std::path::PathBuf> },
    /// A Rewind or Fork write (`history.rs`), its outcome reported as `LiveEvent::Written`.
    Write(Box<Tracked>),
    Stop(String),
    /// The UI showed the session's finished run: OpenCode stops counting it as unread.
    Viewed { session: String, idle: i64 },
    /// Suggest each session's next prompt as its run finishes (`Settings::prompt_suggestions`).
    Suggest(bool),
    /// Serve the `react` tool and brief sessions on it (`Settings::reactions`).
    Reactions(bool),
    /// The recorded sessions' folders, each served the `junction` MCP (`commit_tool`).
    Folders(Vec<String>),
    /// A read or Stop for the chat's running list (`opencode-feature-subagents`), answered as
    /// `LiveEvent::Background`.
    Background(SubagentRequest),
    /// A synthetic message into `session` (`POST /api/session/{id}/synthetic`): shown in its
    /// chat as `description`, read by its model as `text`; `resume` wakes it. Without `resume`
    /// it steers: into a running turn, else with the next prompt (`synthetic_body`). `id` is a message
    /// id chosen beforehand, so sending it again returns the first copy. Answered as
    /// `LiveEvent::SyntheticSent`; once it's delivered, `timeline` goes in the master's.
    Synthetic { session: String, id: String, text: String, description: String, metadata: Value, resume: bool, timeline: Option<crate::master::timeline::Entry> },
    /// Read the master's run that ended off its newest messages
    /// (`GET /api/session/{id}/message?limit=5&order=desc`): its context tokens
    /// (`master::reset::context_tokens`) and whether it said anything (`master::quiet::said`),
    /// answered as `LiveEvent::MasterRun`.
    ReadRun(String),
    /// Read the session's context breakdown (`GET /api/experimental/session/{id}/context/usage`,
    /// as Desktop's Context plugin reads it) for the context popover (`context.rs`), on a
    /// thread of its own; answered as `LiveEvent::Context`, `key` coming back with it.
    ReadContext { session: String, key: u64 },
    /// Speak the reply to voice prompt `prompt` (its message id) in `session`, as
    /// `LiveEvent::Spoken` sentences (`voice/`): from the prompt's delivery until its run ends
    /// or something else is delivered into the run (a digest, a session's message), so nothing but
    /// the answer to the user's voice is spoken. None stops.
    Speak(Option<SpeakFor>),
    /// The talk key went down (`voice::prepare`): the board, as the master's `board` tool reads
    /// it, goes to the master `session` to be read with the spoken prompt, unless it's the one
    /// last sent to it. Read and sent on a thread of its own.
    VoiceBoard(String),
    /// What the user has said so far, at a pause (`voice::prepare`): into the master `session`,
    /// waking it to read what it'll need.
    VoiceDraft { session: String, words: String },
}

/// The watched families' subagents and who in them runs (`Live::family_snapshot`).
#[derive(Clone, Debug, Default)]
pub struct Family {
    /// Every family member known, oldest first: the roots, and subagents with their `parent`.
    pub sessions: Vec<SessionInfo>,
    /// Running family members, roots included.
    pub running: Vec<String>,
}

/// What the live thread reports.
#[derive(Debug)]
pub enum LiveEvent {
    Sessions(Vec<LiveSession>),
    /// Ok when the stream is open, else why not.
    Online(Result<(), String>),
    Transcript(Option<Transcript>),
    /// The focused session when the server has messages older than its transcript holds, else
    /// None; sent with each `Transcript`.
    MoreAbove(Option<String>),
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
    /// An agent suggested a pull request (`suggest_pr`), for the UI to record.
    PrSuggested(PrSuggestion),
    /// An agent took back suggestions (`retract_suggestion`, already settled in the store):
    /// commit suggestions by id, and a pull request suggestion's id.
    Retracted { commits: Vec<i64>, pr: Option<i64> },
    /// An agent in a Junction checkout asked for it to be built as an update (`install_build`).
    /// `session` is the watched root it belongs to.
    BuildRequested { session: String, directory: String },
    /// The watched families' subagents changed, or who runs.
    Family(Family),
    /// A `shell.*` or background job event, for the chat's running list.
    BackgroundEvent { ty: String, data: Value },
    /// A `LiveCommand::Background`'s answer.
    Background(Box<SubagentReply>),
    /// An event that may change the files a session changed (`filesystem.changed`, a step or
    /// run ending, a revert committed, a branch switched), for the review pane (`review/`).
    FilesEvent { ty: String, data: Value },
    /// A `LiveCommand::Synthetic`'s outcome, by its message id.
    SyntheticSent { id: String, result: Result<(), String> },
    /// A recorded session told the master something (`tell_master`), for the next digest.
    ToldMaster { session: String, message: String },
    /// The master answered compact or fresh (`recommend_reset`).
    ResetRecommended { choice: String, reason: String },
    /// A `LiveCommand::ReadRun`'s answer: the tokens in the session's context, when its messages
    /// say, whether the run's turn said something other than `NO_REPLY` (or failed), and when
    /// the session went idle (Unix ms), for marking a quiet run seen.
    MasterRun { session: String, tokens: Option<u64>, said: bool, idle: Option<i64> },
    /// The master acted: one of its `message_session`, `start_session` or `stop_session` calls
    /// went through.
    MasterActed,
    /// A `LiveCommand::ReadContext`'s answer: the server's breakdown, or why it couldn't be read.
    Context { session: String, key: u64, result: Result<Value, String> },
    /// The recorded sessions after the master started one (`start_session`), numbered as the
    /// worker's `sync::Event::AgentSessions` are.
    AgentSessions { seq: u64, sessions: Vec<crate::model::AgentSession> },
    /// An agent reacted to one of my prompts (`react`, already in the store): the message's
    /// reactions now.
    Reacted { message: String, emoji: Vec<String> },
    /// A sentence of the reply `LiveCommand::Speak` asked for, cleaned to be read aloud.
    Spoken { session: String, text: String },
}

enum Msg {
    Cmd(LiveCommand),
    Stream(Box<Incoming>),
    /// A suggestion generated on its own thread.
    Suggested { session: String, idle: i64, text: String },
    /// A `junction` MCP tool call, and what one answered on its own thread asks of the UI.
    Call(Box<McpCall>),
    Commit(CommitSuggestion),
    Pr(PrSuggestion),
    Build { session: String, directory: String },
    /// A `LiveCommand::Background` answered on its own thread.
    Background(Box<SubagentReply>),
    /// An event for the UI from a call's thread (the master's tools, `tell_master`).
    Emit(LiveEvent),
    Stop,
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

/// `reads`: where the `junction` MCP's `session_context` reads from (`context_tool`).
pub fn spawn(reads: context_tool::Reads, emit: impl Fn(LiveEvent) + Send + 'static) -> Handle {
    let (tx, rx) = mpsc::channel();
    let stream_tx = tx.clone();
    let spawned = std::thread::Builder::new().name("junction-opencode-live".into()).spawn(move || Runner::new(stream_tx, reads, Box::new(emit)).run(rx));
    if let Err(e) = spawned {
        crate::log::error(format_args!("opencode live thread: {e}"));
    }
    Handle { tx }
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
    /// The server's cursor to the page of messages older than `transcript` holds; None once
    /// it has the session's first message.
    older: Option<String>,
    /// Suggest the next prompt after a run (`LiveCommand::Suggest`), and the run each session's
    /// last was asked for, by the time it went idle.
    suggest: bool,
    suggested: HashMap<String, i64>,
    /// Serve `react` and brief sessions on it (`LiveCommand::Reactions`).
    reactions: bool,
    /// The focused session's prompts the server admitted but hasn't delivered
    /// (`session.inbox.*`): one goes into the transcript as it's delivered.
    inbox: Inbox,
    dirty: bool,
    transcript_dirty: bool,
    last_emit: Instant,
    /// When to read the running sessions back from the server (`recheck`).
    recheck_at: Option<Instant>,
    /// The folders to serve the `junction` MCP on, their connections while the service is up,
    /// and where those connections send their calls.
    folders: Vec<String>,
    mcp: HashMap<String, ClientMcp>,
    calls: Sender<McpCall>,
    /// Where `session_context` calls read from.
    reads: context_tool::Reads,
    /// The reply being spoken (`LiveCommand::Speak`).
    speech: Option<Speech>,
    /// The master and the board last sent to it with a spoken prompt (`LiveCommand::VoiceBoard`).
    voice_board: Arc<Mutex<Option<(String, String)>>>,
}

/// A text part: its message and ordinal.
type PartKey = (String, Option<u64>);

/// The voice prompt whose reply is spoken (`LiveCommand::Speak`).
#[derive(Clone, Debug, PartialEq)]
pub struct SpeakFor {
    pub session: String,
    /// The prompt's message id, which is its inbox item's id.
    pub prompt: String,
}

/// A session's reply text on its way to being spoken: its sentences go as they complete.
struct Speech {
    session: String,
    prompt: String,
    /// The prompt was delivered into a run: its reply's text is spoken from here.
    admitted: bool,
    /// Inbox items that come with the voice prompt (the board, drafts: `voice::prepare`), whose
    /// delivery doesn't end the reply.
    companions: Vec<String>,
    split: crate::voice::spoken::Splitter,
    /// The text part being read, and its text so far.
    part: Option<PartKey>,
    fed: String,
}

/// What an inbox event means for the spoken reply.
#[derive(Debug, PartialEq)]
enum SpeechInbox {
    Nothing,
    /// The voice prompt went in: speak from here.
    Admitted,
    /// Something else went into the run after it: stop speaking.
    Interrupted,
}

impl Speech {
    fn new(f: SpeakFor) -> Speech {
        Speech { session: f.session, prompt: f.prompt, admitted: false, companions: Vec::new(), split: Default::default(), part: None, fed: String::new() }
    }

    /// A `session.inbox.*` event for the session.
    fn inbox(&mut self, ty: &str, d: &Value) -> SpeechInbox {
        let id = d["inboxID"].as_str().unwrap_or("");
        match ty {
            "session.inbox.enqueued" => {
                let kind = d["item"]["payload"]["metadata"]["kind"].as_str().unwrap_or("");
                if ["voice-board", "voice-draft"].contains(&kind) {
                    self.companions.push(id.to_owned());
                }
                SpeechInbox::Nothing
            }
            "session.inbox.delivered" if id == self.prompt => {
                self.admitted = true;
                SpeechInbox::Admitted
            }
            "session.inbox.delivered" if self.admitted && !self.companions.iter().any(|c| c == id) => SpeechInbox::Interrupted,
            _ => SpeechInbox::Nothing,
        }
    }

    /// A piece of a text part's text: the sentences it completes. A new part ends the last.
    fn delta(&mut self, part: PartKey, delta: &str) -> Vec<String> {
        let mut out = self.switch(part);
        self.fed.push_str(delta);
        out.extend(self.split.push(delta));
        out
    }

    /// A text part ended, with its whole text when the event has it: what streaming missed
    /// goes too, then the rest.
    fn end(&mut self, part: PartKey, text: Option<&str>) -> Vec<String> {
        let mut out = self.switch(part);
        out.extend(self.end_part(text));
        out
    }

    fn switch(&mut self, part: PartKey) -> Vec<String> {
        if self.part.as_ref() == Some(&part) {
            return Vec::new();
        }
        let out = self.end_part(None);
        self.part = Some(part);
        out
    }

    fn end_part(&mut self, text: Option<&str>) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(rest) = text.and_then(|t| t.strip_prefix(self.fed.as_str())) {
            out.extend(self.split.push(rest));
        }
        out.extend(self.split.flush());
        self.part = None;
        self.fed.clear();
        out
    }
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

impl Runner {
    fn new(stream_tx: Sender<Msg>, reads: context_tool::Reads, emit: Box<dyn Fn(LiveEvent) + Send>) -> Runner {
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
            older: None,
            inbox: Inbox::default(),
            suggest: false,
            suggested: HashMap::new(),
            reactions: false,
            dirty: false,
            transcript_dirty: false,
            last_emit: Instant::now(),
            recheck_at: None,
            folders: Vec::new(),
            mcp: HashMap::new(),
            calls,
            reads,
            speech: None,
            voice_board: Arc::default(),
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
            let wait = self.recheck_at.map_or(wait, |at| wait.min(at.saturating_duration_since(Instant::now())));
            match rx.recv_timeout(wait) {
                Ok(Msg::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                Ok(Msg::Cmd(cmd)) => self.command(cmd),
                Ok(Msg::Stream(m)) => self.incoming(*m),
                Ok(Msg::Suggested { session, idle, text }) => (self.emit)(LiveEvent::Suggestion { session, idle, text }),
                Ok(Msg::Call(call)) => self.call(*call),
                Ok(Msg::Commit(c)) => (self.emit)(LiveEvent::CommitSuggested(c)),
                Ok(Msg::Pr(p)) => (self.emit)(LiveEvent::PrSuggested(p)),
                Ok(Msg::Build { session, directory }) => (self.emit)(LiveEvent::BuildRequested { session, directory }),
                Ok(Msg::Background(reply)) => (self.emit)(LiveEvent::Background(reply)),
                Ok(Msg::Emit(e)) => (self.emit)(e),
                Err(RecvTimeoutError::Timeout) => {}
            }
            if self.recheck_at.is_some_and(|at| at <= Instant::now()) {
                self.recheck();
            }
            self.schedule_recheck();
            if (self.dirty || self.transcript_dirty) && self.last_emit.elapsed() >= EMIT_EVERY {
                self.flush();
            }
        }
    }

    fn flush(&mut self) {
        if self.dirty {
            (self.emit)(LiveEvent::Sessions(self.live.snapshot()));
            (self.emit)(LiveEvent::Family(self.live.family_snapshot()));
        }
        if self.transcript_dirty {
            (self.emit)(LiveEvent::Transcript(self.transcript.clone().map(unbriefed)));
            (self.emit)(LiveEvent::MoreAbove(self.focus.clone().filter(|_| self.older.is_some())));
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
                // The receiver doesn't block: the hub's wake (once per batch) says there's more.
                let (wake_tx, wake_rx) = std::sync::mpsc::sync_channel::<()>(1);
                let rx = hub.subscribe(std::sync::Arc::new(move || {
                    let _ = wake_tx.try_send(());
                }));
                let tx = self.stream_tx.clone();
                // Ends when the hub closes the receiver (the hub dropped) or the thread is gone.
                let _ = std::thread::Builder::new().name("junction-opencode-stream".into()).spawn(move || {
                    loop {
                        loop {
                            match rx.try_recv() {
                                Ok(m) => {
                                    if tx.send(Msg::Stream(Box::new(m))).is_err() {
                                        return;
                                    }
                                }
                                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                                Err(std::sync::mpsc::TryRecvError::Disconnected) => return,
                            }
                        }
                        // A dropped hub drops its wake, and with it the sender.
                        if wake_rx.recv_timeout(Duration::from_secs(1)) == Err(std::sync::mpsc::RecvTimeoutError::Disconnected) {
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
            m => {
                self.speak_streamed(&m);
                self.streamed(m)
            }
        }
    }

    /// What a reply streams arrives parsed rather than as an `Event` (opencode-kit's fast paths:
    /// text and reasoning, their starts and ends, a step streamed, tool calls and their
    /// progress), so it goes into the focused transcript as OpenCode Desktop applies it
    /// (`session/events`). Nothing else here reads these types.
    fn streamed(&mut self, m: Incoming) {
        let Some(t) = &mut self.transcript else { return };
        let now = now_ms();
        let ordinal = |o: Option<u64>| o.map(|o| o as usize);
        let hit = match m {
            Incoming::Delta(d) => t.apply_delta_direct(&d.session_id, &d.assistant_message_id, d.kind.is_text(), ordinal(d.ordinal), &d.delta, now),
            Incoming::StepStreamed(s) => t.apply_step_streamed_direct(&s.session_id, &s.assistant_message_id, s.event_created.unwrap_or(now)),
            Incoming::PartLifecycle(p) => t.apply_part_lifecycle_direct(
                &p.session_id,
                &p.assistant_message_id,
                p.kind.is_text(),
                p.kind.is_ended(),
                ordinal(p.ordinal),
                p.text.as_deref(),
                p.text_phase,
                now,
            ),
            Incoming::ToolProgress { session_id, assistant_message_id, id, raw_metadata, mut prepared, .. } => {
                t.apply_tool_progress_prepared(&session_id, &assistant_message_id, &id, &raw_metadata, &mut prepared)
            }
            Incoming::ToolEvent(e) => t.apply_tool_event_prepared(&e.session_id, &e.assistant_message_id, &e.id, &e.payload, now),
            _ => None,
        };
        self.transcript_dirty |= hit.is_some();
    }

    /// The spoken reply's text, from the same fast-path events as the transcript, for its
    /// session whether or not it's focused.
    fn speak_streamed(&mut self, m: &Incoming) {
        let Some(sp) = self.speech.as_mut().filter(|sp| sp.admitted) else { return };
        let sentences = match m {
            Incoming::Delta(d) if d.kind.is_text() && d.session_id == sp.session => sp.delta((d.assistant_message_id.clone(), d.ordinal), &d.delta),
            Incoming::PartLifecycle(p) if p.kind.is_text() && p.kind.is_ended() && p.session_id == sp.session => sp.end((p.assistant_message_id.clone(), p.ordinal), p.text.as_deref()),
            _ => return,
        };
        let session = sp.session.clone();
        for text in sentences {
            (self.emit)(LiveEvent::Spoken { session: session.clone(), text });
        }
    }

    fn event(&mut self, ty: &str, data: &Value) {
        let sid = data["sessionID"].as_str().unwrap_or("");
        if ty.starts_with("session.revert.") && self.live.roots.iter().any(|r| r == sid) {
            // A committed revert drops the messages it hid, here as on the server.
            if ty == "session.revert.committed"
                && let Some(boundary) = self.live.info.get(sid).and_then(|i| i.revert()).map(str::to_owned)
                && let Some(t) = self.transcript.as_mut().filter(|t| t.session == sid)
            {
                let keep = t.visible_len(Some(&boundary));
                t.messages.truncate(keep);
                self.transcript_dirty = true;
            }
            (self.emit)(LiveEvent::Reverted { session: sid.to_owned(), ty: ty.to_owned(), data: data.clone() });
        }
        // The chat's running list follows shells and background jobs itself (`subagents.rs`).
        if ty.starts_with("shell.") || opencode_kit::model::is_job_event(ty) {
            (self.emit)(LiveEvent::BackgroundEvent { ty: ty.to_owned(), data: data.clone() });
        }
        if crate::review::FILES_EVENTS.contains(&ty) {
            (self.emit)(LiveEvent::FilesEvent { ty: ty.to_owned(), data: data.clone() });
        }
        let (changed, ended) = self.live.apply(ty, data);
        self.dirty |= changed;
        self.notice(ty, data);
        if let Some(root) = ended {
            // The spoken reply ends with its run: the one its prompt went into, not one that ended
            // before it was delivered (a draft's).
            if let Some(mut sp) = self.speech.take_if(|sp| sp.session == root && sp.admitted) {
                for text in sp.end_part(None) {
                    (self.emit)(LiveEvent::Spoken { session: root.clone(), text });
                }
            }
            self.refresh(&root);
            self.suggest_next(&root);
        }
        if let Some(t) = &mut self.transcript
            && t.apply(ty, data, now_ms())
        {
            self.transcript_dirty = true;
        }
        self.speech_inbox(ty, data);
        self.inbox_event(ty, data);
    }

    /// The spoken reply's inbox: its prompt delivered starts it, anything else delivered after
    /// ends it, with what it had said so far finished.
    fn speech_inbox(&mut self, ty: &str, data: &Value) {
        let Some(sp) = self.speech.as_mut().filter(|sp| ty.starts_with("session.inbox.") && data["sessionID"].as_str() == Some(sp.session.as_str())) else { return };
        if sp.inbox(ty, data) == SpeechInbox::Interrupted
            && let Some(mut sp) = self.speech.take()
        {
            for text in sp.end_part(None) {
                (self.emit)(LiveEvent::Spoken { session: sp.session.clone(), text });
            }
        }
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

    /// Reads everything again: the running set, each root, and the focused transcript.
    fn resync(&mut self) {
        let Some(server) = self.server.clone() else { return };
        self.refresh_all(self.live.roots.clone());
        self.read_running(&server);
        self.dirty = true;
        self.read_transcript();
    }

    /// The running sessions and background jobs, read from the server.
    fn read_running(&mut self, server: &Server) {
        match server.get("/api/session/active") {
            Ok(v) => {
                let map = v.get("data").unwrap_or(&v);
                self.live.set_running(map.as_object().into_iter().flatten().map(|(k, _)| k.clone()).collect());
            }
            Err(e) => crate::log::error(format_args!("opencode active sessions: {e}")),
        }
        // Background jobs a run left going; a server without the route has none to report.
        let running = JobListQuery { status: Some(JobStatus::Running), ..JobListQuery::default() };
        match server.list_jobs(&running) {
            Ok(jobs) => self.live.set_jobs(jobs.into_option().unwrap_or_default()),
            Err(e) => crate::log::error(format_args!("opencode background jobs: {e}")),
        }
    }

    /// Reads the running sessions back from the server: a root shown running that isn't any
    /// more missed its run's end on the stream, so it's read again (its outcome) as an ended
    /// run is, and the transcript with it when it's in focus (its turn's end).
    fn recheck(&mut self) {
        self.recheck_at = None;
        let Some(server) = self.server.clone() else { return };
        let was: Vec<String> = self.live.roots.iter().filter(|r| self.live.state(r) == SessionState::Running).cloned().collect();
        self.read_running(&server);
        let ended: Vec<String> = was.into_iter().filter(|r| self.live.state(r) != SessionState::Running).collect();
        if ended.is_empty() {
            return;
        }
        if self.focus.as_ref().is_some_and(|f| ended.contains(f)) {
            self.read_transcript();
        }
        self.refresh_all(ended);
    }

    /// Keeps a recheck due while any root shows running (`RECHECK_EVERY`), and none otherwise.
    fn schedule_recheck(&mut self) {
        let running = self.live.roots.iter().any(|r| self.live.state(r) == SessionState::Running);
        match (running, self.recheck_at) {
            (true, None) => self.recheck_at = Some(Instant::now() + RECHECK_EVERY),
            (false, Some(_)) => self.recheck_at = None,
            _ => {}
        }
    }

    /// One root read again (`read_root`).
    fn refresh(&mut self, root: &str) {
        self.refresh_all(vec![root.to_owned()]);
    }

    /// Roots read again, `READ_AT_ONCE` at a time: each is a few requests per subagent, and
    /// one after another they held up the stream after every reconnect.
    fn refresh_all(&mut self, roots: Vec<String>) {
        let Some(server) = self.server.clone() else { return };
        for chunk in roots.chunks(READ_AT_ONCE) {
            let reads: Vec<RootRead> = std::thread::scope(|scope| {
                let handles: Vec<_> = chunk.iter().map(|root| scope.spawn(|| read_root(&server, root))).collect();
                handles.into_iter().filter_map(|h| h.join().ok()).collect()
            });
            for r in reads {
                self.live.refreshed(&r.root, r.info, r.family, r.pending, r.complete);
            }
        }
        self.dirty = true;
    }

    fn read_transcript(&mut self) {
        let (Some(server), Some(id)) = (&self.server, &self.focus) else { return };
        match server.read(&format!("/api/session/{id}/message?limit={TRANSCRIPT_PAGE}&order=desc")) {
            Ok(v) => {
                let fresh = parse_messages(&v);
                match &mut self.transcript {
                    Some(t) if t.session == *id => t.merge(fresh),
                    // A first read: what's older than this page is read as the chat scrolls up.
                    _ => {
                        self.older = older_cursor(&v);
                        self.transcript = Some(transcript(id.clone(), fresh));
                    }
                }
                self.transcript_dirty = true;
            }
            Err(e) => (self.emit)(LiveEvent::Failed { session: id.clone(), error: format!("reading the transcript: {e}") }),
        }
    }

    /// The focused transcript's next page of older messages, put before what it holds.
    fn read_older(&mut self, session: &str) {
        // Answered whatever happens (`LiveEvent::MoreAbove`), so the UI isn't left waiting.
        self.transcript_dirty = true;
        let (Some(server), Some(cursor)) = (&self.server, &self.older) else { return };
        if self.focus.as_deref() != Some(session) || self.transcript.as_ref().is_none_or(|t| t.session != session) {
            return;
        }
        // A cursor carries its order; the server refuses both together.
        let path = format!("/api/session/{session}/message?limit={TRANSCRIPT_PAGE}&cursor={}", query_value(cursor));
        match server.read(&path) {
            Ok(v) => {
                let page = parse_messages(&v);
                self.older = older_cursor(&v);
                if let Some(t) = &mut self.transcript {
                    let page: Vec<Message> = page.into_iter().filter(|m| !t.contains_id(m.id())).collect();
                    t.prepend_hot_messages(page);
                }
            }
            Err(e) => {
                // Not tried again until the chat is refocused: a failing read would loop.
                self.older = None;
                (self.emit)(LiveEvent::Failed { session: session.to_owned(), error: format!("reading older messages: {e}") });
            }
        }
    }

    fn command(&mut self, cmd: LiveCommand) {
        match cmd {
            LiveCommand::Suggest(on) => self.suggest = on,
            LiveCommand::Reactions(on) => {
                if on != self.reactions {
                    self.reactions = on;
                    // Each connection lists its tools once: connect again for `react` to come or go.
                    mcp::close_later(self.mcp.drain().map(|(_, c)| c).collect());
                    self.serve_folders();
                }
            }
            LiveCommand::Folders(dirs) => {
                self.folders = dirs;
                self.serve_folders();
            }
            LiveCommand::Watch(roots) => {
                let added: Vec<String> = roots.iter().filter(|r| !self.live.roots.contains(r)).cloned().collect();
                self.suggested.retain(|id, _| roots.contains(id));
                self.live.watch(roots);
                if self.live.roots.is_empty() {
                    self.close();
                }
                self.refresh_all(added);
                self.dirty = true;
            }
            LiveCommand::Focus(id) => {
                if id != self.focus {
                    self.focus = id;
                    self.transcript = None;
                    self.older = None;
                    self.inbox = Inbox::default();
                    self.transcript_dirty = true;
                    // Drop the kit's per-message stores for transcripts no longer shown.
                    opencode_kit::model::retain_user_messages(&|_| false);
                    self.read_transcript();
                }
            }
            // Shell output reads poll while a panel shows: off this thread, so the stream doesn't wait.
            LiveCommand::Background(request) => {
                let Some(server) = self.server.clone() else { return };
                let tx = self.stream_tx.clone();
                let _ = std::thread::Builder::new().name("junction-opencode-background".into()).spawn(move || {
                    let reply = opencode_feature_subagents::execute_request(&server, request);
                    let _ = tx.send(Msg::Background(Box::new(reply)));
                });
            }
            LiveCommand::ReadRun(session) => self.read_run(session),
            LiveCommand::Speak(session) => self.speech = session.map(Speech::new),
            LiveCommand::VoiceBoard(session) => self.voice_board(session),
            LiveCommand::VoiceDraft { session, words } => {
                let Some(server) = self.server.clone() else { return };
                let _ = std::thread::Builder::new().name("junction-voice-draft".into()).spawn(move || {
                    let body = crate::voice::prepare::draft_body(&opencode_kit::client::message_id(), &words);
                    if let Err(e) = server.write("POST", &format!("/api/session/{session}/synthetic"), Some(body)) {
                        crate::log::error(format_args!("sending the master a voice draft: {e}"));
                    }
                });
            }
            LiveCommand::LoadOlder(session) => self.read_older(&session),
            LiveCommand::ReadContext { session, key } => {
                let Some(server) = self.server.clone() else { return };
                let tx = self.stream_tx.clone();
                let _ = std::thread::Builder::new().name("junction-opencode-context".into()).spawn(move || {
                    let result = server
                        .get(&format!("/api/experimental/session/{session}/context/usage"))
                        .map(|v| match v {
                            Value::Object(mut o) if o.contains_key("data") => o.remove("data").unwrap_or_default(),
                            v => v,
                        })
                        .map_err(|e| e.to_string());
                    let _ = tx.send(Msg::Emit(LiveEvent::Context { session, key, result }));
                });
            }
            other => self.write(other),
        }
    }

    /// The master's run that ended, from its newest messages: its context tokens and whether it
    /// said anything. Nothing when the read fails.
    fn read_run(&mut self, session: String) {
        let Some(server) = &self.server else { return };
        match server.read(&format!("/api/session/{session}/message?limit=5&order=desc")) {
            Ok(v) => {
                let messages = parse_messages(&v);
                let tokens = crate::master::reset::context_tokens(&messages);
                let said = crate::master::quiet::said(&messages);
                let idle = server.get(&format!("/api/session/{session}")).ok().and_then(|v| parse_session(v.get("data").unwrap_or(&v)).idle.get());
                (self.emit)(LiveEvent::MasterRun { session, tokens, said, idle });
            }
            Err(e) => crate::log::error(format_args!("reading {session}'s last run: {e}")),
        }
    }

    /// Adds a sent prompt to the focused transcript, unless it's there already.
    fn echo(&mut self, session: &str, id: &str, text: &str) {
        if let Some(t) = self.transcript.as_mut().filter(|t| t.session == session)
            && !t.messages.iter().any(|m| m.id() == id)
        {
            t.messages.push(Message::User { id: id.to_owned(), text: text.into() });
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
            // The compaction itself arrives as the transcript's `session.compaction.*` events.
            Write::Compact { session, id, model } => {
                let r = server.compact(&session, &id, model.as_ref());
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
                        Write::Compact { session, .. } => return (self.emit)(LiveEvent::Failed { session, error }),
                        _ => return,
                    };
                    (self.emit)(LiveEvent::Written { ticket, result: Box::new(Err(WireError::from(error))) })
                }
                // Marking a run seen waits for the next connection.
                LiveCommand::Viewed { .. } => {}
                LiveCommand::Synthetic { id, .. } => (self.emit)(LiveEvent::SyntheticSent { id, result: Err(error) }),
                LiveCommand::Watch(_) | LiveCommand::Focus(_) | LiveCommand::LoadOlder(_) | LiveCommand::Suggest(_) | LiveCommand::Reactions(_) | LiveCommand::Folders(_) | LiveCommand::Background(_) | LiveCommand::ReadRun(_) | LiveCommand::ReadContext { .. } | LiveCommand::Speak(_) | LiveCommand::VoiceBoard(_) | LiveCommand::VoiceDraft { .. } => {}
            };
        };
        let (session, result) = match cmd {
            LiveCommand::Reply { session, request, decision } => {
                let r = server.reply_permission(&session, &request, &decision);
                (session, r)
            }
            LiveCommand::Answer { session, form, answer } => {
                let r = server.reply_form_in(&session, &form, answer, None);
                (session, r)
            }
            LiveCommand::CancelForm { session, form } => {
                let r = server.cancel_form_in(&session, &form, None);
                (session, r)
            }
            LiveCommand::Write(w) => return self.tracked(&server, w.0),
            LiveCommand::Send { session, text, prompt, from_revert, briefing } => {
                // The server announces a prompt through its inbox (`session.inbox.*`), which the
                // transcript doesn't take: echo it now, as OpenCode Desktop does, under the id
                // the server's copy will carry.
                let id = prompt.id.clone().unwrap_or_default();
                self.echo(&session, &id, &text);
                let briefed = briefing.map_or(Ok(()), |dir| super::commit_tool::send_briefing(&server, &session, &id, &dir, self.reactions));
                let r = briefed.and_then(|()| {
                    if from_revert { server.send_from_revert(&session, &prompt).map(|_| ()) } else { server.send(&session, &prompt).map(|_| ()) }.map_err(|e| e.to_string())
                });
                if let Err(error) = r {
                    self.unecho(&session, &id);
                    return (self.emit)(LiveEvent::Unsent { session, id, error });
                }
                (session, Ok(()))
            }
            LiveCommand::Stop(session) => {
                // Stopping the run leaves the background jobs it started going: cancel them too.
                // Each one's `experimental.job.updated` takes it off the list.
                let r = server.stop(&session).map(|_| ());
                let cancelled = self.live.jobs_of(&session).iter().try_for_each(|job| server.cancel_job(job).map(|_| ()));
                // The run's end comes on the stream; if it doesn't, the server says soon after.
                self.recheck_at = Some(Instant::now() + RECHECK_AFTER_STOP);
                (session, r.and(cancelled))
            }
            LiveCommand::Synthetic { session, id, text, description, metadata, resume, timeline } => {
                let body = synthetic_body(&id, &text, &description, metadata, resume);
                let result = server.write("POST", &format!("/api/session/{session}/synthetic"), Some(body)).map(|_| ()).map_err(|e| e.to_string());
                if result.is_ok()
                    && let Some(entry) = &timeline
                {
                    crate::master::timeline::append(entry);
                }
                return (self.emit)(LiveEvent::SyntheticSent { id, result });
            }
            LiveCommand::Viewed { session, idle } => {
                let r = server.view(&session, idle);
                if r.is_ok()
                    && let Some(info) = self.live.info.get_mut(&session)
                {
                    info.viewed = Some(idle).into();
                    self.dirty = true;
                }
                (session, r)
            }
            LiveCommand::Watch(_) | LiveCommand::Focus(_) | LiveCommand::LoadOlder(_) | LiveCommand::Suggest(_) | LiveCommand::Reactions(_) | LiveCommand::Folders(_) | LiveCommand::Background(_) | LiveCommand::ReadRun(_) | LiveCommand::ReadContext { .. } | LiveCommand::Speak(_) | LiveCommand::VoiceBoard(_) | LiveCommand::VoiceDraft { .. } => return,
        };
        if let Err(e) = result {
            (self.emit)(LiveEvent::Failed { session, error: e.to_string() });
        }
    }
}

impl Runner {
    /// `LiveCommand::VoiceBoard`: the board, read off this thread (it runs git in each folder),
    /// sent unless the master has it already.
    fn voice_board(&self, session: String) {
        let Some(server) = self.server.clone() else { return };
        let env = crate::sources::master_tool::Env { reads: self.reads.clone(), server: Some(server.clone()), live: self.live.snapshot() };
        let last = self.voice_board.clone();
        let _ = std::thread::Builder::new().name("junction-voice-board".into()).spawn(move || {
            let board = match crate::sources::master_tool::board_now(&env) {
                Ok(b) => b,
                Err(e) => return crate::log::error(format_args!("reading the board for the master: {e}")),
            };
            let sent = (session.clone(), board);
            if last.lock().is_ok_and(|l| l.as_ref() == Some(&sent)) {
                return;
            }
            let body = crate::voice::prepare::board_body(&opencode_kit::client::message_id(), &sent.1);
            match server.write("POST", &format!("/api/session/{session}/synthetic"), Some(body)) {
                Ok(_) => {
                    if let Ok(mut l) = last.lock() {
                        *l = Some(sent);
                    }
                }
                Err(e) => crate::log::error(format_args!("sending the master the board: {e}")),
            }
        });
    }
}

/// Roots `Runner::refresh_all` reads at once.
const READ_AT_ONCE: usize = 6;

/// What a read of one root found (`Live::refreshed`).
struct RootRead {
    root: String,
    info: Option<SessionInfo>,
    family: Vec<SessionInfo>,
    pending: Vec<(String, Vec<Pending>)>,
    complete: bool,
}

/// One root: its info, its subagents and theirs (down `FAMILY_DEPTH` levels), and the family's
/// pending requests. A request from a subagent's subagent answered while the stream was down
/// goes too. Blocking.
fn read_root(server: &Server, root: &str) -> RootRead {
    let info = server.get(&format!("/api/session/{root}")).ok().map(|v| parse_session(v.get("data").unwrap_or(&v)));
    let mut family: Vec<SessionInfo> = Vec::new();
    let mut level = vec![root.to_owned()];
    // Every level read: a session of the family that wasn't found is gone.
    let mut complete = true;
    for _ in 0..FAMILY_DEPTH {
        let mut next = Vec::new();
        for parent in &level {
            match server.children(parent) {
                Ok(c) => next.extend(c.into_iter().filter(|s| s.id != root && !family.iter().any(|f| f.id == s.id))),
                Err(_) => complete = false,
            }
        }
        if next.is_empty() {
            break;
        }
        level = next.iter().map(|s| s.id.to_string()).collect();
        family.extend(next);
    }
    let mut pending = Vec::new();
    for session in std::iter::once(root.to_owned()).chain(family.iter().map(|s| s.id.to_string())) {
        // Either read failing keeps what the session had: never prune on an error.
        match (server.pending_permissions(&session), server.pending_forms(&session)) {
            (Ok(mut permissions), Ok(forms)) => {
                permissions.extend(forms);
                pending.push((session, permissions));
            }
            _ => complete = false,
        }
    }
    RootRead { root: root.to_owned(), info, family, pending, complete }
}

/// A `LiveCommand::Synthetic`'s body. One that doesn't resume steers, as the briefing does
/// (`commit_tool::briefing_body`): into a running turn, else promoted with the next prompt, so
/// the model reads it then rather than after that prompt's run.
fn synthetic_body(id: &str, text: &str, description: &str, metadata: Value, resume: bool) -> Value {
    let mut body = serde_json::json!({ "id": id, "text": text, "description": description, "metadata": metadata, "resume": resume });
    if !resume {
        body["delivery"] = "steer".into();
    }
    body
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use opencode_kit::model::parse_permission;
    use serde_json::json;

    use super::suggest::suggestion;
    use super::*;

    fn inbox(ty: &str, id: &str, kind: Option<&str>) -> (String, Value) {
        let mut d = json!({ "sessionID": "ses_m", "inboxID": id });
        if let Some(k) = kind {
            d["item"] = json!({ "type": "synthetic", "payload": { "metadata": { "kind": k } } });
        }
        (format!("session.inbox.{ty}"), d)
    }

    #[test]
    fn only_the_answer_to_the_voice_prompt_is_spoken() {
        let mut sp = Speech::new(SpeakFor { session: "ses_m".into(), prompt: "msg_voice".into() });
        let mut step = |ty: &str, id: &str, kind: Option<&str>| {
            let (ty, d) = inbox(ty, id, kind);
            sp.inbox(&ty, &d)
        };
        // A digest that went in before the prompt (the run the prompt joins) isn't a reason to stop.
        assert_eq!(step("enqueued", "msg_digest_1", Some("digest")), SpeechInbox::Nothing);
        assert_eq!(step("delivered", "msg_digest_1", None), SpeechInbox::Nothing);
        assert_eq!(step("enqueued", "msg_board", Some("voice-board")), SpeechInbox::Nothing);
        assert_eq!(step("delivered", "msg_voice", None), SpeechInbox::Admitted);
        // The board and drafts come with the prompt.
        assert_eq!(step("delivered", "msg_board", None), SpeechInbox::Nothing);
        // A digest steered into the reply's run ends what's spoken.
        assert_eq!(step("enqueued", "msg_digest_2", Some("digest")), SpeechInbox::Nothing);
        assert_eq!(step("delivered", "msg_digest_2", None), SpeechInbox::Interrupted);
    }

    #[test]
    fn a_synthetic_that_doesnt_resume_steers() {
        let quiet = synthetic_body("msg_1", "t", "d", json!({}), false);
        assert_eq!((quiet["resume"].as_bool(), quiet["delivery"].as_str()), (Some(false), Some("steer")));
        let waking = synthetic_body("msg_2", "t", "d", json!({}), true);
        assert_eq!((waking["resume"].as_bool(), waking.get("delivery")), (Some(true), None), "the server's default, as the master's digests had");
    }

    fn live() -> Live {
        let mut l = Live::default();
        l.watch(vec!["ses_root".into()]);
        l
    }

    fn kids(ids: &[&str]) -> Vec<SessionInfo> {
        ids.iter().map(|id| SessionInfo { id: (*id).into(), parent: "ses_root".into(), ..SessionInfo::default() }).collect()
    }

    fn info(outcome: &str, idle: i64, viewed: Option<i64>) -> SessionInfo {
        SessionInfo { outcome: opencode_kit::model::SessionOutcome::parse(Some(outcome)).0, idle: Some(idle).into(), viewed: viewed.into(), ..SessionInfo::default() }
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
    fn a_watched_sessions_title_is_opencodes_own() {
        let mut l = live();
        let default = SessionInfo { title: "New session - 2026-12-02T10:00:00.000Z".into(), ..SessionInfo::default() };
        l.refreshed("ses_root", Some(default), vec![], vec![], false);
        assert_eq!(l.snapshot()[0].title, "", "the default title isn't one");
        let (changed, _) = l.apply("session.renamed", &json!({"sessionID": "ses_root", "title": "Git rebase vs merge"}));
        assert!(changed);
        assert_eq!(l.snapshot()[0].title, "Git rebase vs merge");
        let (changed, _) = l.apply("session.renamed", &json!({"sessionID": "ses_other", "title": "Other"}));
        assert!(!changed, "an unwatched session's is ignored");
    }

    #[test]
    fn a_watched_session_follows_its_move() {
        let mut l = live();
        let info = SessionInfo { directory: opencode_kit::model::intern_directory("/w/old"), ..SessionInfo::default() };
        l.refreshed("ses_root", Some(info), vec![], vec![], false);
        assert_eq!(l.snapshot()[0].directory, "/w/old");
        let (changed, _) = l.apply("session.moved", &json!({"sessionID": "ses_root", "location": {"directory": "/w/new"}}));
        assert!(changed);
        assert_eq!(l.snapshot()[0].directory, "/w/new");
        let (changed, _) = l.apply("session.moved", &json!({"sessionID": "ses_root", "location": {"directory": "/w/new"}}));
        assert!(!changed, "the same folder again changes nothing");
        let (changed, _) = l.apply("session.moved", &json!({"sessionID": "ses_other", "location": {"directory": "/w/x"}}));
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
    fn a_roots_run_time_counts_from_its_start_event() {
        let mut l = live();
        let busy = |l: &Live| l.snapshot().into_iter().find(|s| s.id == "ses_root").and_then(|s| s.busy);
        assert_eq!(busy(&l), None);
        l.apply("session.execution.started", &json!({"sessionID": "ses_root", "eventCreated": 1_000}));
        assert_eq!(busy(&l), Some(1_000));
        l.apply("session.execution.started", &json!({"sessionID": "ses_root", "eventCreated": 2_000}));
        assert_eq!(busy(&l), Some(1_000), "a second start while it runs keeps the first");
        l.apply("session.execution.succeeded", &json!({"sessionID": "ses_root"}));
        l.apply("session.execution.started", &json!({"sessionID": "ses_root", "eventCreated": 3_000}));
        assert_eq!(busy(&l), Some(3_000), "the next run counts afresh");
    }

    #[test]
    fn a_background_job_keeps_its_session_running_after_the_run_ends() {
        let mut l = live();
        let shell = |status: &str| json!({"info": {"kind": "shell", "id": "sh_1", "sessionID": "ses_root", "status": status, "shellID": "sh_1", "command": "pnpm test", "time": {"started": 1}}});
        l.apply("session.execution.started", &json!({"sessionID": "ses_root"}));
        assert!(l.apply("experimental.job.updated", &shell("running")).0);
        l.apply("session.execution.succeeded", &json!({"sessionID": "ses_root"}));
        l.refreshed("ses_root", Some(info("succeeded", 10, None)), vec![], vec![], false);
        assert_eq!(l.state("ses_root"), SessionState::Running, "its shell still runs");
        assert!(l.notice("session.execution.succeeded", &json!({"sessionID": "ses_root"})).unwrap().2, "no finished notification yet");
        assert!(l.apply("experimental.job.updated", &shell("completed")).0);
        assert_eq!(l.state("ses_root"), SessionState::Finished);
        let other = json!({"info": {"kind": "shell", "id": "sh_2", "sessionID": "ses_other", "status": "running"}});
        assert!(!l.apply("experimental.job.updated", &other).0, "an unwatched session's is ignored");
        l.set_jobs(opencode_kit::model::parse_jobs(&json!({"data": [shell("running")["info"], other["info"]]})));
        assert_eq!(l.state("ses_root"), SessionState::Running, "read back after a reconnect");
        assert_eq!(l.jobs_of("ses_root"), vec!["sh_1".to_owned()], "what Stop cancels");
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
    fn a_family_reports_its_subagents_with_their_runs() {
        let mut l = live();
        let created = json!({"sessionID": "ses_child", "info": {"id": "ses_child", "parentID": "ses_root", "title": "Find callers", "agent": "explore", "time": {"created": 5}}});
        assert!(l.apply("session.created", &created).0, "a new subagent is news");
        l.apply("session.execution.started", &json!({"sessionID": "ses_child"}));
        let f = l.family_snapshot();
        let child = f.sessions.iter().find(|i| i.id == "ses_child").expect("the subagent");
        assert_eq!((child.parent.as_deref(), child.agent.as_str(), &*child.title), (Some("ses_root"), "explore", "Find callers"));
        assert_eq!(f.running, ["ses_child"]);
        l.apply("session.execution.succeeded", &json!({"sessionID": "ses_child"}));
        let f = l.family_snapshot();
        assert_eq!(f.sessions.iter().find(|i| i.id == "ses_child").and_then(|i| i.outcome_str()), Some("succeeded"));
        assert!(f.running.is_empty());
        l.apply("session.created", &json!({"sessionID": "ses_x", "info": {"id": "ses_x", "parentID": "ses_other"}}));
        assert!(!l.family_snapshot().sessions.iter().any(|i| i.id == "ses_x"), "another family's isn't");
        l.watch(vec![]);
        assert!(l.family_snapshot().sessions.is_empty(), "an unwatched family goes");
    }

    #[test]
    fn a_subagent_created_flat_counts_its_run_from_the_event() {
        let mut l = live();
        let created = json!({"sessionID": "ses_child", "parentID": "ses_root", "title": "Find callers", "agent": "explore", "eventCreated": 1_765_000_000_000i64});
        l.apply("session.created", &created);
        let f = l.family_snapshot();
        let child = f.sessions.iter().find(|i| i.id == "ses_child").expect("the subagent");
        assert_eq!((child.created, child.agent.as_str(), &*child.title), (1_765_000_000_000, "explore", "Find callers"));
        l.apply("session.created", &json!({"sessionID": "ses_other", "parentID": "ses_root"}));
        let other = l.family_snapshot().sessions.into_iter().find(|i| i.id == "ses_other").expect("the other");
        assert!(other.created > 1_700_000_000_000, "no event time: now, not 1970");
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
        l.refreshed("ses_root", None, kids(&["ses_child"]), vec![("ses_root".into(), vec![fresh])], false);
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
        l.refreshed("ses_root", None, kids(&["ses_child", "ses_grandchild"]), vec![], false);
        l.apply("permission.asked", &json!({"id": "per_deep", "sessionID": "ses_grandchild", "action": "bash"}));
        assert_eq!(l.state("ses_root"), SessionState::WaitingApproval);
        l.refreshed("ses_root", None, vec![], vec![("ses_root".into(), vec![])], false);
        assert_eq!(l.state("ses_root"), SessionState::WaitingApproval, "an incomplete read keeps it");
        l.refreshed("ses_root", None, kids(&["ses_child", "ses_grandchild"]), vec![("ses_root".into(), vec![]), ("ses_child".into(), vec![]), ("ses_grandchild".into(), vec![])], true);
        assert_eq!(l.state("ses_root"), SessionState::Idle, "answered while the stream was down");
    }

    #[test]
    fn a_full_page_with_a_cursor_has_older_messages_and_a_short_one_doesnt() {
        let full = json!({ "data": vec![json!({}); TRANSCRIPT_PAGE], "cursor": { "next": "eyJpZCI6Im1zZ18xIn0" } });
        assert_eq!(older_cursor(&full).as_deref(), Some("eyJpZCI6Im1zZ18xIn0"));
        let short = json!({ "data": vec![json!({}); 3], "cursor": { "next": "eyJpZCI6Im1zZ18xIn0" } });
        assert_eq!(older_cursor(&short), None, "the session's first message is in it");
        assert_eq!(older_cursor(&json!({ "data": vec![json!({}); TRANSCRIPT_PAGE], "cursor": { "next": null } })), None);
        assert_eq!(query_value("eyJp_Z-C9.~"), "eyJp_Z-C9.~");
        assert_eq!(query_value("a+b/c="), "a%2Bb%2Fc%3D");
    }

    /// Focuses a long session (`JUNCTION_LIVE_SESSION`) and reads its older pages until there
    /// are none: the transcript ends up holding every message, oldest first. Read-only; needs a
    /// running service: `JUNCTION_LIVE_SESSION=ses_… cargo test live_older_pages -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_older_pages() {
        let id = std::env::var("JUNCTION_LIVE_SESSION").expect("JUNCTION_LIVE_SESSION");
        let (tx, rx) = mpsc::channel();
        let handle = spawn(context_tool::Reads::none(), move |e| {
            let _ = tx.send(e);
        });
        handle.send(LiveCommand::Watch(vec![id.clone()]));
        handle.send(LiveCommand::Focus(Some(id.clone())));
        let (mut transcript, mut pages) = (None::<Transcript>, 0);
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(LiveEvent::Transcript(Some(t))) => transcript = Some(t),
                Ok(LiveEvent::MoreAbove(Some(s))) if s == id => {
                    pages += 1;
                    handle.send(LiveCommand::LoadOlder(id.clone()));
                }
                Ok(LiveEvent::MoreAbove(None)) if transcript.is_some() => break,
                _ => {}
            }
        }
        drop(handle);
        let t = transcript.expect("a transcript");
        println!("{} messages after {pages} older pages", t.messages.len());
        assert!(t.messages.len() > TRANSCRIPT_PAGE, "a long session's older pages were read");
        // The whole session read in one go, ordered as a page is (`parse_messages`).
        let (server, _) = connect().unwrap();
        let (mut all, mut path) = (Vec::new(), format!("/api/session/{id}/message?limit=200&order=asc"));
        loop {
            let v = server.read(&path).unwrap();
            all.extend(v["data"].as_array().cloned().unwrap_or_default());
            match v["cursor"]["next"].as_str() {
                Some(c) if v["data"].as_array().is_some_and(|d| !d.is_empty()) => path = format!("/api/session/{id}/message?limit=200&cursor={}", query_value(c)),
                _ => break,
            }
        }
        let want: Vec<String> = parse_messages(&json!({ "data": all })).iter().map(|m| m.id().to_owned()).collect();
        let got: Vec<String> = t.messages.iter().map(|m| m.id().to_owned()).collect();
        assert_eq!(got, want, "every message, in the server's order");
        let ids: HashSet<&str> = t.messages.iter().map(Message::id).collect();
        assert_eq!(ids.len(), t.messages.len(), "no message twice");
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
        let handle = spawn(context_tool::Reads::none(), move |e| {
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
        let handle = spawn(context_tool::Reads::none(), move |e| {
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
                    tools = t.messages.iter().flat_map(|m| if let Message::Assistant(a) = m { a.parts.to_vec() } else { vec![] }).filter_map(|p| if let Part::Tool(t) = p { Some(t.name.to_string()) } else { None }).collect();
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
            Message::Assistant(a) => Some(a.parts.iter().filter_map(|p| if let Part::Text { text } = p { Some(text.to_string()) } else { None }).collect::<String>()),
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
        let req = StartRequest { ticket: Some(ticket), checkout: Some(Checkout::at(repo.to_str().unwrap())), worktree: true, instructions: String::new(), model: Some(model), files: Vec::new(), paths: Vec::new() };
        let created = opencode::create(&req, 0).expect("Start agent makes the worktree and session");
        let id = created.session.id.clone();
        let dir = created.session.directory.clone();
        println!("session {id} in {dir}");
        // Deletes the session and removes its worktree and the scratch repository, pass or fail.
        struct Cleanup(String, String, std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = opencode::delete(&self.0);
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
        assert!(std::path::Path::new(&dir).file_name().unwrap().to_str().unwrap().starts_with("enroly-1-junction-live-run"), "named for its ticket: {dir}");
        assert!(std::path::Path::new(&dir).join("README.md").exists(), "the worktree has the repository's files");

        let (tx, rx) = mpsc::channel();
        let handle = spawn(context_tool::Reads::none(), move |e| {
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
                    Ok(LiveEvent::Settled(_) | LiveEvent::Reverted { .. } | LiveEvent::Written { .. } | LiveEvent::CommitSuggested(_) | LiveEvent::PrSuggested(_) | LiveEvent::Retracted { .. } | LiveEvent::BuildRequested { .. }) | Err(_) => {}
                    Ok(LiveEvent::Family(_) | LiveEvent::BackgroundEvent { .. } | LiveEvent::Background(_) | LiveEvent::SyntheticSent { .. } | LiveEvent::FilesEvent { .. }) => {}
                    Ok(LiveEvent::ToldMaster { .. } | LiveEvent::ResetRecommended { .. } | LiveEvent::MasterRun { .. } | LiveEvent::MasterActed | LiveEvent::Context { .. } | LiveEvent::AgentSessions { .. } | LiveEvent::Reacted { .. } | LiveEvent::MoreAbove(_) | LiveEvent::Spoken { .. }) => {}
                }
            }
        };
        let replies = |seen: &Seen| -> String {
            let t = seen.transcript.as_ref().map_or(&[][..], |t| &t.messages[..]);
            t.iter()
                .filter_map(|m| match m {
                    Message::Assistant(a) => Some(a.parts.iter().filter_map(|p| if let Part::Text { text } = p { Some(text.to_string()) } else { None }).collect::<Vec<_>>().join("")),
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
            handle.send(LiveCommand::Send { session: id.clone(), text: text.to_owned(), prompt: Box::new(prompt), from_revert: false, briefing: None });
        };
        let mut seen = Seen::default();

        // 1. The first prompt, as Start agent sends it (here a short one, not the ticket's).
        println!("1. first prompt");
        let first = crate::store::FirstPrompt { text: "Reply with exactly the word PONG and nothing else. Don't use any tools.".into(), message_id: created.prompt.message_id.clone(), ..Default::default() };
        opencode::send_first(&created.server, &id, &created.session.directory, &first, false).expect("the first prompt sends");
        follow(&mut seen, &|s| running_then_idle(s, 0) && replies(s).contains("PONG"));
        assert!(replies(&seen).contains("PONG"), "the transcript has the reply: {:?}", replies(&seen));
        assert!(seen.transcript.as_ref().unwrap().messages.iter().any(|m| matches!(m, Message::User { text, .. } if text.as_cow().contains("PONG"))), "and the prompt");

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
        opencode::delete(&id).unwrap();
        let (server, _) = opencode::connect().unwrap();
        assert!(server.get(&format!("/api/session/{id}")).is_err(), "deleted");
        assert!(seen.failures.is_empty(), "{:?}", seen.failures);
    }

    #[test]
    fn a_recheck_is_due_while_a_root_runs_and_none_after() {
        let (tx, _rx) = mpsc::channel();
        let mut r = Runner::new(tx, context_tool::Reads::none(), Box::new(|_| {}));
        r.live.watch(vec!["ses_root".into()]);
        r.schedule_recheck();
        assert_eq!(r.recheck_at, None, "nothing runs");
        r.live.apply("session.execution.started", &json!({"sessionID": "ses_root"}));
        r.schedule_recheck();
        let due = r.recheck_at.expect("a run's end missed on the stream is caught by a recheck");
        assert!(due > Instant::now() + RECHECK_EVERY - Duration::from_secs(1));
        r.schedule_recheck();
        assert_eq!(r.recheck_at, Some(due), "kept, not pushed back by every message");
        r.live.apply("session.execution.interrupted", &json!({"sessionID": "ses_root", "reason": "user"}));
        r.schedule_recheck();
        assert_eq!(r.recheck_at, None);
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
        let mut r = Runner::new(tx, context_tool::Reads::none(), Box::new(|_| {}));
        r.focus = Some("ses_root".into());
        r.transcript = Some(transcript("ses_root", vec![]));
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
        let mut r = Runner::new(tx, context_tool::Reads::none(), Box::new(|_| {}));
        r.transcript = Some(transcript("ses_root", vec![]));
        r.echo("ses_other", "msg_1", "not this one");
        assert!(r.transcript.as_ref().unwrap().messages.is_empty(), "another session's transcript");
        r.echo("ses_root", "msg_1", "Add a test");
        r.echo("ses_root", "msg_1", "Add a test");
        assert_eq!(r.transcript.as_ref().unwrap().messages.len(), 1, "once");
        assert!(r.transcript_dirty);
        r.unecho("ses_root", "msg_1");
        assert!(r.transcript.as_ref().unwrap().messages.is_empty());
    }

    /// The stream hands a reply's text, its step's end of streaming and its tools' progress over
    /// parsed, not as `Event`s: dropped, the chat showed the run as it stood at its first tool
    /// call until the session was opened again.
    #[test]
    fn what_a_reply_streams_reaches_the_focused_transcript() {
        use opencode_kit::client::{DeltaKind, PartLifecycleKind, StreamDelta, StreamPartLifecycle, StreamStep};
        use opencode_kit::model::{Part, ToolStatus};
        let (tx, _rx) = mpsc::channel();
        let mut r = Runner::new(tx, context_tool::Reads::none(), Box::new(|_| {}));
        r.focus = Some("ses_root".into());
        r.transcript = Some(transcript("ses_root", vec![]));
        let (sid, mid) = ("ses_root", "msg_a");
        r.event("session.step.started", &json!({"sessionID": sid, "assistantMessageID": mid, "agent": "build", "model": {"id": "opus", "providerID": "claude-agent"}}));
        let part = |kind, text: Option<&str>| {
            Incoming::PartLifecycle(StreamPartLifecycle {
                kind,
                session_id: sid.into(),
                assistant_message_id: mid.into(),
                ordinal: Some(0),
                part_id: None,
                text: text.map(str::to_owned),
                text_phase: None,
                raw_native: None,
                location: None,
                hub_at_us: None,
            })
        };
        let delta = |text: &str| {
            Incoming::Delta(StreamDelta {
                kind: DeltaKind::Text,
                session_id: sid.into(),
                assistant_message_id: mid.into(),
                ordinal: Some(0),
                part_id: None,
                delta: text.into(),
                location: None,
                hub_at_us: None,
            })
        };
        r.incoming(part(PartLifecycleKind::TextStarted, None));
        r.transcript_dirty = false;
        r.incoming(delta("The build "));
        assert!(r.transcript_dirty, "a delta is a change to send");
        r.incoming(delta("has started."));
        r.incoming(part(PartLifecycleKind::TextEnded, Some("The build has started.")));
        r.event("session.tool.called", &json!({"sessionID": sid, "assistantMessageID": mid, "id": "toolu_1", "name": "execute", "input": {"code": "return 1"}}));
        r.incoming(Incoming::ToolProgress {
            session_id: sid.into(),
            assistant_message_id: mid.into(),
            id: "toolu_1".into(),
            location: None,
            raw_metadata: r#"{"toolCalls":[{"tool":"junction.install_build","status":"running"}]}"#.into(),
            prepared: None,
        });
        r.incoming(Incoming::StepStreamed(StreamStep { event_created: Some(5), session_id: sid.into(), assistant_message_id: mid.into(), location: None, hub_at_us: None }));
        let t = r.transcript.as_ref().unwrap();
        let Some(Message::Assistant(a)) = t.messages.first() else { panic!("the reply: {:?}", t.messages) };
        assert!(a.parts.iter().any(|p| matches!(p, Part::Text { text } if text == "The build has started.")), "{:?}", a.parts);
        let tool = a.parts.iter().find_map(|p| match p { Part::Tool(t) => Some(t), _ => None }).expect("the call");
        assert_eq!(tool.status, ToolStatus::Running);
        assert_ne!(tool.payload.summary().metadata_hash, 0, "its progress");
        assert!(a.streamed.is_some(), "its step streamed");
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
