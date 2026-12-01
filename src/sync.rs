//! The sync worker: one background thread with its own tokio runtime. It runs the sources on a
//! schedule or when asked, writes to the store, and reports to the UI through a channel drained
//! in `poll`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::model::{AgentSession, CalEvent, PullRequest, Ticket};
use crate::settings::Settings;
use crate::sources::github::{self, GitHub};
use crate::sources::google::Calendar;
use crate::sources::jira::{self, Jira, Site};
use crate::sources::{opencode, opencode_live, opencode_service, usage};
use crate::store::Store;

/// Atlassian allows 250 requests a window; a fetch is two or three calls.
const JIRA_EVERY: Duration = Duration::from_secs(120);
/// One GraphQL query a minute: 60 of GitHub's 5,000 points an hour.
const GITHUB_EVERY: Duration = Duration::from_secs(60);
/// Today's agenda changes rarely; the countdown ticks locally.
const CALENDAR_EVERY: Duration = Duration::from_secs(300);
/// The OpenCode service is local and `/api/info` is cheap: notice it starting or stopping.
const OPENCODE_EVERY: Duration = Duration::from_secs(30);
/// How often the enabled providers' plan limits are read again.
const USAGE_EVERY: Duration = Duration::from_secs(5 * 60);
/// After a start that didn't take, the next automatic one waits this long (a Start press doesn't).
const SERVICE_RETRY: Duration = Duration::from_secs(300);

pub enum Command {
    /// Refresh every source now.
    Sync,
    /// Run the browser sign-in for a source (Jira or Calendar).
    SignIn(Source),
    /// The settings changed: refetch whatever they affect.
    Settings(Settings),
    /// List the accounts `gh` is logged in to (answered with `Event::GhAccounts`).
    GhAccounts,
    /// Probe the OpenCode service now (answered with `Event::OpenCode`).
    CheckOpenCode,
    /// Start the OpenCode service now, if it isn't running (answered with `Event::OpenCode`).
    StartOpenCode,
    /// Start an OpenCode session on a ticket (answered with `Event::AgentSessions`, or
    /// `Event::AgentFailed`).
    StartAgent(Box<opencode::StartRequest>),
    /// Send a recorded session's first prompt again.
    ResendFirstPrompt(String),
    /// Forget a session's link to its ticket; the session stays in OpenCode (answered with
    /// `Event::AgentSessions`).
    DisconnectAgent { session: String, ticket_key: String },
    /// Record a session forked from a recorded one (Fork in the chat), under its ticket
    /// (answered with `Event::AgentSessions`).
    RecordFork(AgentSession),
    /// List the service's models (answered with `Event::Models`).
    ListModels,
    /// List the service's sessions to connect one to a ticket (answered with
    /// `Event::ServiceSessions`).
    ListSessions,
    /// Record a session made elsewhere under a ticket (answered with `Event::AgentSessions`, or
    /// `Event::AgentFailed`).
    ConnectAgent(Box<opencode::ConnectRequest>),
    /// Find the installed editors (answered with `Event::Editors`).
    DetectEditors,
    /// Read these providers' plan limits now (answered with `Event::Usage`, one each).
    ReadUsage(Vec<usage::Provider>),
    /// For the OpenCode live thread (started on the first one while OpenCode is on).
    Live(opencode_live::LiveCommand),
    /// Git for a commit suggestion, on its own thread (answered with `Event::Git`).
    Git(crate::commits::GitJob),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Jira,
    GitHub,
    Calendar,
}

impl Source {
    pub fn store_key(self) -> &'static str {
        match self {
            Source::Jira => "jira",
            Source::GitHub => "github",
            Source::Calendar => "calendar",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Source::Jira => "Jira",
            Source::GitHub => "GitHub",
            Source::Calendar => "Calendar",
        }
    }
}

#[derive(Debug)]
pub enum Event {
    Syncing(Source),
    Tickets { tickets: Vec<Ticket>, at: i64 },
    Prs { prs: Vec<PullRequest>, at: i64 },
    Events { events: Vec<CalEvent>, at: i64 },
    Failed(Source, String),
    /// No stored session for this source.
    NeedsSignIn(Source),
    SigningIn(Source),
    /// Connected, with nothing to fetch yet (setup hasn't picked what).
    Idle(Source),
    /// The Atlassian sites the signed-in account can read, on every Jira connect.
    JiraSites(Vec<Site>),
    GhAccounts(Result<Vec<github::Account>, String>),
    /// What the OpenCode probe found (sent on every probe while OpenCode is on).
    OpenCode(opencode::Status),
    /// Every recorded agent session, after one was added or its first prompt went (or didn't).
    /// `seq` orders the reads: one older than the last applied is stale.
    AgentSessions { seq: u64, sessions: Vec<AgentSession> },
    /// Starting, connecting, forking or disconnecting on this ticket failed; shown under it.
    AgentFailed { ticket_key: String, error: String },
    Models(Result<opencode::Models, String>),
    ServiceSessions(Result<Vec<opencode_kit::model::SessionInfo>, String>),
    /// The installed editors, by `open-in` id.
    Editors(Vec<&'static str>),
    /// A provider's plan limits, or why they couldn't be read.
    Usage(usage::Provider, Result<usage::Limits, String>),
    Live(opencode_live::LiveEvent),
    Git(crate::commits::GitDone),
}

/// The UI's end of the worker.
pub struct Link {
    pub commands: UnboundedSender<Command>,
    pub events: mpsc::Receiver<Event>,
}

pub fn spawn(store: Store, wake: rune::Waker, settings: Settings) -> Link {
    let (cmd_tx, cmd_rx) = unbounded_channel();
    let (ev_tx, ev_rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("junction-sync".into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
            let involved = involved_keys(&store.prs().unwrap_or_default());
            let worker = Worker {
                store,
                out: ev_tx,
                wake,
                settings,
                jira: None,
                github: None,
                calendar: None,
                involved,
                live: None,
                service_starting: Arc::new(AtomicBool::new(false)),
                service_tried: None,
            };
            rt.block_on(worker.run(cmd_rx));
        })
        .expect("spawn sync thread");
    Link { commands: cmd_tx, events: ev_rx }
}

/// Ticket keys named by any pull request I'm involved in: these tickets join the board even
/// when someone else is assigned.
fn involved_keys(prs: &[PullRequest]) -> Vec<String> {
    let mut keys: Vec<String> = prs.iter().flat_map(|p| p.ticket_keys.iter().cloned()).collect();
    keys.sort();
    keys.dedup();
    keys
}

struct Worker {
    store: Store,
    out: mpsc::Sender<Event>,
    wake: rune::Waker,
    settings: Settings,
    jira: Option<Jira>,
    github: Option<GitHub>,
    calendar: Option<Calendar>,
    involved: Vec<String>,
    /// The OpenCode live thread, while OpenCode is on and the UI asked for it.
    live: Option<opencode_live::Handle>,
    /// A service start is under way, and when Junction last tried one.
    service_starting: Arc<AtomicBool>,
    service_tried: Option<std::time::Instant>,
}

impl Worker {
    fn send(&self, e: Event) {
        let _ = self.out.send(e);
        (self.wake)();
    }

    async fn run(mut self, mut commands: UnboundedReceiver<Command>) {
        let mut jira_tick = tokio::time::interval(JIRA_EVERY);
        let mut github_tick = tokio::time::interval(GITHUB_EVERY);
        let mut calendar_tick = tokio::time::interval(CALENDAR_EVERY);
        let mut opencode_tick = tokio::time::interval(OPENCODE_EVERY);
        opencode_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut usage_tick = tokio::time::interval(USAGE_EVERY);
        usage_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // GitHub first: its pull requests decide which tickets Jira fetches.
        self.sync_github().await;
        github_tick.reset();
        loop {
            tokio::select! {
                _ = github_tick.tick() => self.sync_github().await,
                _ = jira_tick.tick() => self.sync_jira().await,
                _ = calendar_tick.tick() => self.sync_calendar().await,
                _ = opencode_tick.tick() => {
                    if self.settings.opencode {
                        self.check_opencode().await;
                    }
                }
                _ = usage_tick.tick() => self.read_usage(self.settings.usage.clone()),
                cmd = commands.recv() => match cmd {
                    Some(Command::Sync) => {
                        self.sync_github().await;
                        self.sync_jira().await;
                        self.sync_calendar().await;
                        github_tick.reset();
                        jira_tick.reset();
                        calendar_tick.reset();
                    }
                    Some(Command::SignIn(Source::Calendar)) => {
                        self.sign_in_calendar().await;
                        calendar_tick.reset();
                    }
                    Some(Command::SignIn(_)) => {
                        self.sign_in().await;
                        jira_tick.reset();
                    }
                    Some(Command::GhAccounts) => {
                        let accounts = github::accounts().map_err(|e| e.to_string());
                        self.send(Event::GhAccounts(accounts));
                    }
                    Some(Command::CheckOpenCode) => {
                        self.check_opencode().await;
                        opencode_tick.reset();
                    }
                    Some(Command::StartOpenCode) => {
                        self.service_tried = None;
                        self.start_opencode_if_down(true).await;
                        opencode_tick.reset();
                    }
                    Some(Command::StartAgent(req)) => self.agent_thread(move |store, emit| start_agent(store, emit, *req)),
                    Some(Command::ResendFirstPrompt(id)) => self.agent_thread(move |store, emit| resend_first_prompt(store, emit, &id)),
                    Some(Command::DisconnectAgent { session, ticket_key }) => self.agent_thread(move |store, emit| disconnect_agent(store, emit, &session, &ticket_key)),
                    Some(Command::RecordFork(session)) => self.agent_thread(move |store, emit| record_fork(store, emit, &session)),
                    Some(Command::ConnectAgent(req)) => self.agent_thread(move |store, emit| connect_agent(store, emit, &req)),
                    Some(Command::Live(cmd)) => self.live_command(cmd),
                    Some(Command::Git(job)) => {
                        let (out, wake) = (self.out.clone(), self.wake.clone());
                        let spawned = std::thread::Builder::new().name("junction-git".into()).spawn(move || {
                            let _ = out.send(Event::Git(crate::commits::run(job)));
                            wake();
                        });
                        if let Err(e) = spawned {
                            eprintln!("junction: git thread: {e}");
                        }
                    }
                    Some(Command::ReadUsage(providers)) => self.read_usage(providers),
                    Some(Command::DetectEditors) => {
                        let found = tokio::task::spawn_blocking(crate::editor::installed).await.unwrap_or_default();
                        self.send(Event::Editors(found));
                    }
                    Some(Command::ListModels) => {
                        let models = tokio::task::spawn_blocking(opencode::models).await.unwrap_or_else(|e| Err(format!("listing models: {e}")));
                        self.send(Event::Models(models));
                    }
                    Some(Command::ListSessions) => {
                        let list = tokio::task::spawn_blocking(opencode::sessions).await.unwrap_or_else(|e| Err(format!("listing sessions: {e}")));
                        self.send(Event::ServiceSessions(list));
                    }
                    Some(Command::Settings(next)) => {
                        let prev = std::mem::replace(&mut self.settings, next);
                        let s = &self.settings;
                        let github_changed = prev.github_account != s.github_account || prev.jira_project != s.jira_project;
                        let jira_changed = github_changed
                            || prev.jira_site != s.jira_site
                            || prev.jira_sprints != s.jira_sprints;
                        let calendar_on = s.calendar && !prev.calendar;
                        let opencode_on = s.opencode && !prev.opencode;
                        let usage_on: Vec<usage::Provider> = s.usage.iter().filter(|p| !prev.usage.contains(p)).copied().collect();
                        if !usage_on.is_empty() {
                            self.read_usage(usage_on);
                        }
                        if github_changed {
                            self.sync_github().await;
                            github_tick.reset();
                        }
                        if jira_changed {
                            self.sync_jira().await;
                            jira_tick.reset();
                        }
                        if calendar_on {
                            self.sync_calendar().await;
                            calendar_tick.reset();
                        }
                        if opencode_on {
                            self.check_opencode().await;
                            opencode_tick.reset();
                        }
                        if prev.prompt_suggestions != self.settings.prompt_suggestions
                            && let Some(live) = &self.live
                        {
                            live.send(opencode_live::LiveCommand::Suggest(self.settings.prompt_suggestions));
                        }
                        if !self.settings.opencode && self.live.take().is_some() {
                            self.send(Event::Live(opencode_live::LiveEvent::Sessions(Vec::new())));
                        }
                    }
                    None => return, // the UI went away
                },
            }
        }
    }

    /// Reads each provider's plan limits on its own thread (a CLI each, about a second).
    fn read_usage(&self, providers: Vec<usage::Provider>) {
        for p in providers {
            let (out, wake) = (self.out.clone(), self.wake.clone());
            let spawned = std::thread::Builder::new().name(format!("junction-usage-{}", p.key())).spawn(move || {
                let _ = out.send(Event::Usage(p, usage::read(p)));
                wake();
            });
            if let Err(e) = spawned {
                eprintln!("junction: usage thread: {e}");
            }
        }
    }

    async fn sync_github(&mut self) {
        let Some(account) = self.settings.github_account.clone() else { return };
        let project = self.settings.jira_project.clone();
        if self.github.as_ref().is_some_and(|g| !g.is_for(&account, &project)) {
            self.github = None;
        }
        self.send(Event::Syncing(Source::GitHub));
        if self.github.is_none() {
            match GitHub::new(&account, &project) {
                Ok(g) => self.github = Some(g),
                Err(e) => return self.fail(Source::GitHub, e.to_string()),
            }
        }
        let result = self.github.as_ref().expect("set above").pull_requests().await;
        match result {
            Ok(prs) => {
                let at = chrono::Utc::now().timestamp();
                if let Err(e) = self.store.replace_prs(&prs, at) {
                    eprintln!("junction: store write failed: {e}");
                }
                self.involved = involved_keys(&prs);
                self.send(Event::Prs { prs, at });
            }
            Err(e) => {
                // Fetch a fresh token next time (it may have been rotated by `gh auth refresh`).
                self.github = None;
                self.fail(Source::GitHub, e.to_string());
            }
        }
    }

    fn live_command(&mut self, cmd: opencode_live::LiveCommand) {
        if !self.settings.opencode {
            return;
        }
        let suggest = self.settings.prompt_suggestions;
        let live = self.live.get_or_insert_with(|| {
            let (out, wake) = (self.out.clone(), self.wake.clone());
            let live = opencode_live::spawn(move |e| {
                let _ = out.send(Event::Live(e));
                wake();
            });
            live.send(opencode_live::LiveCommand::Suggest(suggest));
            live
        });
        live.send(cmd);
    }

    /// Runs agent work on its own thread with its own store connection: making a worktree can
    /// take minutes, and the other sources keep syncing meanwhile.
    fn agent_thread(&self, work: impl FnOnce(Result<Store, String>, &dyn Fn(Event)) + Send + 'static) {
        let (out, wake) = (self.out.clone(), self.wake.clone());
        let store = match self.store.reopen() {
            Some(r) => r.map_err(|e| format!("cache: {e}")),
            None => Err("cache: in memory".into()),
        };
        let spawned = std::thread::Builder::new().name("junction-agent".into()).spawn(move || {
            let emit = |e: Event| {
                let _ = out.send(e);
                wake();
            };
            work(store, &emit);
        });
        if let Err(e) = spawned {
            eprintln!("junction: agent thread: {e}");
        }
    }

    /// `opencode-kit`'s probe blocks (ureq), so it runs on tokio's blocking pool.
    async fn check_opencode(&mut self) {
        let start = self.settings.opencode_start;
        self.start_opencode_if_down(start).await;
    }

    /// Probes the service; when it isn't running and `start`, starts it on its own thread (a
    /// start takes seconds) unless one is under way or the last try was too recent.
    async fn start_opencode_if_down(&mut self, start: bool) {
        if self.service_starting.load(Ordering::Relaxed) {
            return;
        }
        let status = match tokio::task::spawn_blocking(opencode::check).await {
            Ok(status) => status,
            Err(e) => return eprintln!("junction: OpenCode probe panicked: {e}"),
        };
        let recent = self.service_tried.is_some_and(|at| at.elapsed() < SERVICE_RETRY);
        if !(start && !recent && matches!(status, opencode::Status::NotRunning { .. })) {
            return self.send(Event::OpenCode(status));
        }
        self.service_tried = Some(std::time::Instant::now());
        self.service_starting.store(true, Ordering::Relaxed);
        self.send(Event::OpenCode(opencode::Status::Starting));
        let (out, wake, starting) = (self.out.clone(), self.wake.clone(), self.service_starting.clone());
        let spawned = std::thread::Builder::new().name("junction-opencode-start".into()).spawn(move || {
            let status = opencode_service::start().unwrap_or_else(|e| {
                let (http, registered) = opencode::endpoint();
                opencode::Status::NotRunning { url: http.url, registered, reason: format!("Junction couldn't start it: {e}") }
            });
            starting.store(false, Ordering::Relaxed);
            let _ = out.send(Event::OpenCode(status));
            wake();
        });
        if let Err(e) = spawned {
            self.service_starting.store(false, Ordering::Relaxed);
            eprintln!("junction: opencode start thread: {e}");
        }
    }

    async fn sync_calendar(&mut self) {
        if !self.settings.calendar {
            return;
        }
        self.send(Event::Syncing(Source::Calendar));
        if self.calendar.is_none() {
            match Calendar::stored() {
                Ok(Some(c)) => self.calendar = Some(c),
                Ok(None) => return self.send(Event::NeedsSignIn(Source::Calendar)),
                Err(e) => return self.fail(Source::Calendar, e.to_string()),
            }
        }
        let result = self.calendar.as_mut().expect("set above").today().await;
        match result {
            Ok(events) => {
                let at = chrono::Utc::now().timestamp();
                if let Err(e) = self.store.replace_events(&events, at) {
                    eprintln!("junction: store write failed: {e}");
                }
                self.send(Event::Events { events, at });
            }
            Err(e) => {
                let msg = e.to_string();
                self.fail(Source::Calendar, msg.clone());
                if msg == crate::sources::google::SIGN_IN_EXPIRED {
                    // The stored grant is dead: offer sign-in instead of failing every sync.
                    self.calendar = None;
                    self.send(Event::NeedsSignIn(Source::Calendar));
                }
            }
        }
    }

    async fn sign_in_calendar(&mut self) {
        self.send(Event::SigningIn(Source::Calendar));
        match Calendar::sign_in().await {
            Ok(c) => {
                self.calendar = Some(c);
                self.sync_calendar().await;
            }
            Err(e) => {
                self.fail(Source::Calendar, format!("sign-in: {e}"));
                self.send(Event::NeedsSignIn(Source::Calendar));
            }
        }
    }

    async fn sign_in(&mut self) {
        self.send(Event::SigningIn(Source::Jira));
        match jira::sign_in().await {
            Ok(session) => match Jira::connect(session).await {
                Ok(j) => {
                    self.send(Event::JiraSites(j.sites().to_vec()));
                    self.jira = Some(j);
                    self.sync_jira().await;
                }
                Err(e) => self.fail(Source::Jira, e.to_string()),
            },
            Err(e) => {
                self.fail(Source::Jira, format!("sign-in: {e}"));
                self.send(Event::NeedsSignIn(Source::Jira));
            }
        }
    }

    async fn sync_jira(&mut self) {
        self.send(Event::Syncing(Source::Jira));
        if self.jira.is_none() {
            match jira::stored_session().await {
                Ok(Some(session)) => match Jira::connect(session).await {
                    Ok(j) => {
                        self.send(Event::JiraSites(j.sites().to_vec()));
                        self.jira = Some(j);
                    }
                    Err(e) => return self.fail(Source::Jira, e.to_string()),
                },
                Ok(None) => return self.send(Event::NeedsSignIn(Source::Jira)),
                Err(e) => return self.fail(Source::Jira, e.to_string()),
            }
        }
        // Setup hasn't picked a site yet: connecting was enough (it listed the sites).
        let Some(site_url) = self.settings.jira_site.clone() else {
            return self.send(Event::Idle(Source::Jira));
        };
        let query = jira::Query { site_url: &site_url, project: &self.settings.jira_project, sprints: self.settings.jira_sprints };
        let result = self.jira.as_mut().expect("connected above").tickets(&query, &self.involved).await;
        match result {
            Ok(tickets) => {
                let at = chrono::Utc::now().timestamp();
                if let Err(e) = self.store.replace_tickets(&tickets, at) {
                    eprintln!("junction: store write failed: {e}");
                }
                self.send(Event::Tickets { tickets, at });
            }
            Err(e) => {
                // Drop the session so the next sync reconnects (expired session, network change).
                self.jira = None;
                self.fail(Source::Jira, e.to_string());
            }
        }
    }

    fn fail(&self, source: Source, msg: String) {
        let _ = self.store.record_error(source.store_key(), &msg);
        self.send(Event::Failed(source, msg));
    }
}

/// Creates the session, records it, then sends its first prompt: a failed send leaves a recorded
/// session to send to again.
fn start_agent(store: Result<Store, String>, emit: &dyn Fn(Event), req: opencode::StartRequest) {
    let ticket_key = req.ticket.key.clone();
    let failed = |error: String| emit(Event::AgentFailed { ticket_key: ticket_key.clone(), error });
    let store = match store {
        Ok(s) => s,
        Err(e) => return failed(e),
    };
    let created = match opencode::create(&req, chrono::Utc::now().timestamp()) {
        Ok(c) => c,
        Err(e) => return failed(e),
    };
    if let Err(e) = store.add_agent_session(&created.session, &created.prompt) {
        // Unrecorded, it would run where Junction can't find it again.
        if let Err(del) = created.server.delete_session(&created.session.id) {
            eprintln!("junction: removing unrecorded session {}: {del}", created.session.id);
        }
        return failed(format!("recording the session: {e}"));
    }
    emit_sessions(&store, emit);
    let sent = opencode::send_first(&created.server, &created.session.id, &created.prompt);
    first_prompt_result(&store, emit, &created.session.id, sent);
}

fn resend_first_prompt(store: Result<Store, String>, emit: &dyn Fn(Event), session: &str) {
    let store = match store {
        Ok(s) => s,
        Err(e) => return eprintln!("junction: resending to {session}: {e}"),
    };
    if let Err(e) = store.clear_first_prompt_error(session) {
        eprintln!("junction: store write failed: {e}");
    }
    let sent = match store.first_prompt(session) {
        Ok(Some(prompt)) => opencode::resend_first(session, &prompt),
        Ok(None) => Err("Junction has no record of this session".into()),
        Err(e) => Err(format!("cache: {e}")),
    };
    first_prompt_result(&store, emit, session, sent);
}

/// Only Junction's record goes: OpenCode keeps the session. A failed write is logged, and the
/// list sent back still has the session, so it shows again.
fn disconnect_agent(store: Result<Store, String>, emit: &dyn Fn(Event), session: &str, ticket_key: &str) {
    let failed = |error: String| emit(Event::AgentFailed { ticket_key: ticket_key.to_owned(), error: format!("disconnecting {session}: {error}") });
    let store = match store {
        Ok(s) => s,
        Err(e) => return failed(e),
    };
    if let Err(e) = store.delete_agent_session(session) {
        failed(e.to_string());
    }
    emit_sessions(&store, emit);
}

fn first_prompt_result(store: &Store, emit: &dyn Fn(Event), session: &str, sent: Result<(), String>) {
    let error = sent.err();
    if let Err(e) = store.first_prompt_result(session, error.as_deref(), chrono::Utc::now().timestamp()) {
        eprintln!("junction: store write failed: {e}");
    }
    emit_sessions(store, emit);
}

/// A fork has no first prompt of its own to send: it's recorded as sent.
fn record_fork(store: Result<Store, String>, emit: &dyn Fn(Event), session: &AgentSession) {
    let failed = |error: String| emit(Event::AgentFailed { ticket_key: session.ticket_key.clone(), error: format!("recording the fork {}: {error}", session.id) });
    let store = match store {
        Ok(s) => s,
        Err(e) => return failed(e),
    };
    if let Err(e) = record_sent(&store, session) {
        failed(e.to_string());
    }
    emit_sessions(&store, emit);
}

/// A session made elsewhere already has its prompts: it's recorded as sent, as a fork is.
fn connect_agent(store: Result<Store, String>, emit: &dyn Fn(Event), req: &opencode::ConnectRequest) {
    let failed = |error: String| emit(Event::AgentFailed { ticket_key: req.ticket_key.clone(), error: format!("connecting {}: {error}", req.session.id) });
    let store = match store {
        Ok(s) => s,
        Err(e) => return failed(e),
    };
    let session = match opencode::existing(req, chrono::Utc::now().timestamp()) {
        Ok(s) => s,
        Err(e) => return failed(e),
    };
    if let Err(e) = record_sent(&store, &session) {
        return failed(format!("recording it: {e}"));
    }
    emit_sessions(&store, emit);
}

/// Records a session whose prompts don't come from Junction.
fn record_sent(store: &Store, session: &AgentSession) -> rusqlite::Result<()> {
    let none = crate::store::FirstPrompt { text: String::new(), message_id: String::new() };
    store.add_agent_session(session, &none)?;
    store.first_prompt_result(&session.id, None, session.created_at)
}

/// Sends every recorded session, numbered in the order they were read: agent threads race, and
/// the UI keeps only the latest read (`Event::AgentSessions`).
fn emit_sessions(store: &Store, emit: &dyn Fn(Event)) {
    static SEQ: std::sync::Mutex<u64> = std::sync::Mutex::new(0);
    let mut seq = SEQ.lock().unwrap_or_else(|p| p.into_inner());
    match store.agent_sessions() {
        Ok(sessions) => {
            *seq += 1;
            emit(Event::AgentSessions { seq: *seq, sessions });
        }
        Err(e) => eprintln!("junction: reading agent sessions: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::pr;

    #[test]
    fn involved_keys_are_unique_and_sorted() {
        let prs = [pr(1, "ENROLY-2 and ENROLY-1"), pr(2, "ENROLY-1 again"), pr(3, "no key")];
        assert_eq!(involved_keys(&prs), ["ENROLY-1", "ENROLY-2"]);
    }
}
