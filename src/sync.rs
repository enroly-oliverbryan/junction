//! The sync worker: one background thread with its own tokio runtime. It runs the sources on a
//! schedule or when asked, writes to the store, and reports to the UI through a channel drained
//! in `poll`.

use std::sync::mpsc;
use std::time::Duration;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::model::{AgentSession, CalEvent, PullRequest, Session, Ticket};
use crate::settings::Settings;
use crate::sources::github::{self, GitHub};
use crate::sources::google::Calendar;
use crate::sources::jira::{self, Jira, Site};
use crate::sources::t3::T3;
use crate::sources::{opencode, opencode_live};
use crate::store::Store;

/// Atlassian allows 250 requests a window; a fetch is two or three calls.
const JIRA_EVERY: Duration = Duration::from_secs(120);
/// One GraphQL query a minute: 60 of GitHub's 5,000 points an hour.
const GITHUB_EVERY: Duration = Duration::from_secs(60);
/// T3's database is local: a cheap change check every 2 s, a full query only when it moved.
const T3_EVERY: Duration = Duration::from_secs(2);
/// Today's agenda changes rarely; the countdown ticks locally.
const CALENDAR_EVERY: Duration = Duration::from_secs(300);
/// The OpenCode service is local and `/api/info` is cheap: notice it starting or stopping.
const OPENCODE_EVERY: Duration = Duration::from_secs(30);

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
    /// Start an OpenCode session on a ticket (answered with `Event::AgentSessions`, or
    /// `Event::AgentStartFailed`).
    StartAgent(Box<opencode::StartRequest>),
    /// Send a recorded session's first prompt again.
    ResendFirstPrompt(String),
    /// List the service's models (answered with `Event::Models`).
    ListModels,
    /// For the OpenCode live thread (started on the first one while OpenCode is on).
    Live(opencode_live::LiveCommand),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Jira,
    GitHub,
    Calendar,
    T3,
}

impl Source {
    pub fn store_key(self) -> &'static str {
        match self {
            Source::Jira => "jira",
            Source::GitHub => "github",
            Source::Calendar => "calendar",
            Source::T3 => "t3",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Source::Jira => "Jira",
            Source::GitHub => "GitHub",
            Source::Calendar => "Calendar",
            Source::T3 => "T3",
        }
    }
}

#[derive(Debug)]
pub enum Event {
    Syncing(Source),
    Tickets { tickets: Vec<Ticket>, at: i64 },
    Prs { prs: Vec<PullRequest>, at: i64 },
    Events { events: Vec<CalEvent>, at: i64 },
    Sessions(Vec<Session>),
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
    AgentSessions(Vec<AgentSession>),
    /// Starting on this ticket failed before there was a session to record.
    AgentStartFailed { ticket_key: String, error: String },
    Models(Result<opencode::Models, String>),
    Live(opencode_live::LiveEvent),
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
                t3: None,
                last_t3_error: None,
                involved,
                live: None,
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
    t3: Option<T3>,
    last_t3_error: Option<String>,
    involved: Vec<String>,
    /// The OpenCode live thread, while OpenCode is on and the UI asked for it.
    live: Option<opencode_live::Handle>,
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
        let mut t3_tick = tokio::time::interval(T3_EVERY);
        t3_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut opencode_tick = tokio::time::interval(OPENCODE_EVERY);
        opencode_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // GitHub first: its pull requests decide which tickets Jira fetches.
        self.sync_github().await;
        github_tick.reset();
        loop {
            tokio::select! {
                _ = github_tick.tick() => self.sync_github().await,
                _ = jira_tick.tick() => self.sync_jira().await,
                _ = calendar_tick.tick() => self.sync_calendar().await,
                _ = t3_tick.tick() => self.sync_t3(),
                _ = opencode_tick.tick() => {
                    if self.settings.opencode {
                        self.check_opencode().await;
                    }
                }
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
                    Some(Command::StartAgent(req)) => self.agent_thread(move |store, emit| start_agent(store, emit, *req)),
                    Some(Command::ResendFirstPrompt(id)) => self.agent_thread(move |store, emit| resend_first_prompt(store, emit, &id)),
                    Some(Command::Live(cmd)) => self.live_command(cmd),
                    Some(Command::ListModels) => {
                        let models = tokio::task::spawn_blocking(opencode::models).await.unwrap_or_else(|e| Err(format!("listing models: {e}")));
                        self.send(Event::Models(models));
                    }
                    Some(Command::Settings(next)) => {
                        let prev = std::mem::replace(&mut self.settings, next);
                        let s = &self.settings;
                        let github_changed = prev.github_account != s.github_account || prev.jira_project != s.jira_project;
                        let jira_changed = github_changed
                            || prev.jira_site != s.jira_site
                            || prev.jira_sprints != s.jira_sprints;
                        let t3_changed = prev.t3 != s.t3 || prev.jira_project != s.jira_project;
                        let calendar_on = s.calendar && !prev.calendar;
                        let opencode_on = s.opencode && !prev.opencode;
                        if t3_changed {
                            self.t3 = None;
                            self.last_t3_error = None;
                            if !self.settings.t3 {
                                self.send(Event::Sessions(Vec::new()));
                            }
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
                        if !self.settings.opencode && self.live.take().is_some() {
                            self.send(Event::Live(opencode_live::LiveEvent::Sessions(Vec::new())));
                        }
                    }
                    None => return, // the UI went away
                },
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
        let live = self.live.get_or_insert_with(|| {
            let (out, wake) = (self.out.clone(), self.wake.clone());
            opencode_live::spawn(move |e| {
                let _ = out.send(Event::Live(e));
                wake();
            })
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
    async fn check_opencode(&self) {
        let status = tokio::task::spawn_blocking(opencode::check).await;
        match status {
            Ok(status) => self.send(Event::OpenCode(status)),
            Err(e) => eprintln!("junction: OpenCode probe panicked: {e}"),
        }
    }

    /// Quiet unless something changed: no Syncing event every 2 s.
    fn sync_t3(&mut self) {
        if !self.settings.t3 {
            return;
        }
        if self.t3.is_none() {
            match T3::open(&self.settings.jira_project) {
                Ok(t) => self.t3 = Some(t),
                Err(e) => return self.fail_once(Source::T3, e.to_string()),
            }
        }
        match self.t3.as_mut().expect("opened above").changed_sessions() {
            Ok(Some(sessions)) => {
                self.last_t3_error = None;
                self.send(Event::Sessions(sessions));
            }
            Ok(None) => {}
            Err(e) => {
                self.t3 = None;
                self.fail_once(Source::T3, e.to_string());
            }
        }
    }

    /// Reports an error only when it differs from the last one (a missing T3 would otherwise
    /// report every 2 s).
    fn fail_once(&mut self, source: Source, msg: String) {
        if self.last_t3_error.as_deref() != Some(msg.as_str()) {
            self.fail(source, msg.clone());
            self.last_t3_error = Some(msg);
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
            Err(e) => self.fail(Source::Calendar, e.to_string()),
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
    let failed = |error: String| emit(Event::AgentStartFailed { ticket_key: ticket_key.clone(), error });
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

fn first_prompt_result(store: &Store, emit: &dyn Fn(Event), session: &str, sent: Result<(), String>) {
    let error = sent.err();
    if let Err(e) = store.first_prompt_result(session, error.as_deref(), chrono::Utc::now().timestamp()) {
        eprintln!("junction: store write failed: {e}");
    }
    emit_sessions(store, emit);
}

fn emit_sessions(store: &Store, emit: &dyn Fn(Event)) {
    match store.agent_sessions() {
        Ok(all) => emit(Event::AgentSessions(all)),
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
