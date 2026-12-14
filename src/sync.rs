//! The sync worker: one background thread with its own tokio runtime. It runs the sources on a
//! schedule or when asked, writes to the store, and reports to the UI through a channel drained
//! in `poll`.
//!
//! The worker's loop never waits on the network: each source's sync (and sign-in, which can wait
//! minutes on the browser) runs as its own task that hands back its client and outcome
//! (`Done`), and blocking work goes to the blocking pool or a thread. So a slow Jira fetch
//! doesn't hold up GitHub, a chat send or a Settings change.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::master::signals::{self, Change, Snapshot};
use crate::model::{AgentSession, CalEvent, PullRequest, Ticket};
use crate::settings::Settings;
use crate::sources::github::{self, GitHub};
use crate::sources::google::Calendar;
use crate::sources::jira::{self, Jira, Site};
use crate::sources::{context_tool, opencode, opencode_install, opencode_live, opencode_service, self_update, session_folders, usage};
use crate::store::Store;

/// A sync round: GitHub, then Jira (pull requests decide which tickets Jira fetches). Atlassian
/// allows 250 requests a window and a Jira fetch is two or three calls; GitHub's query is 30 of
/// its 5,000 points an hour at this rate.
const ROUND_EVERY: Duration = Duration::from_secs(120);
/// Today's agenda changes rarely; the countdown ticks locally.
const CALENDAR_EVERY: Duration = Duration::from_secs(300);
/// The OpenCode service is local and `/api/info` is cheap: notice it starting or stopping.
const OPENCODE_EVERY: Duration = Duration::from_secs(30);
/// How often the enabled providers' plan limits are read again.
const USAGE_EVERY: Duration = Duration::from_secs(5 * 60);
/// After a start that didn't take, the next automatic one waits this long (a Start press doesn't).
const SERVICE_RETRY: Duration = Duration::from_secs(300);
/// How often master is checked for commits the installed build doesn't have (a fetch).
const UPDATE_EVERY: Duration = Duration::from_secs(30 * 60);

pub enum Command {
    /// Refresh every source now.
    Sync,
    /// Run the browser sign-in for a source (Jira or Calendar).
    SignIn(Source),
    /// The settings changed: refetch whatever they affect.
    Settings(Box<Settings>),
    /// List the accounts `gh` is logged in to (answered with `Event::GhAccounts`).
    GhAccounts,
    /// Probe the OpenCode service now (answered with `Event::OpenCode`).
    CheckOpenCode,
    /// Start the OpenCode service now, if it isn't running (answered with `Event::OpenCode`).
    StartOpenCode,
    /// Find the `opencode` CLI, its version and the newest release (answered with
    /// `Event::OpenCodeCli`).
    CheckOpenCodeCli,
    /// Install OpenCode 2, or update the installed CLI to this release (the newest when None),
    /// on its own thread (answered with `Event::OpenCodeInstalled`).
    InstallOpenCode(Option<String>),
    /// Start an OpenCode session on a ticket (answered with `Event::AgentSessions`, or
    /// `Event::AgentFailed`).
    StartAgent(Box<opencode::StartRequest>),
    /// Send a recorded session's first prompt again.
    ResendFirstPrompt(String),
    /// Forget a session's link to its ticket; the session stays in OpenCode (answered with
    /// `Event::AgentSessions`).
    DisconnectAgent { session: String, ticket_key: String },
    /// Rename a recorded session in OpenCode, then in Junction's record (answered with
    /// `Event::AgentSessions`; a failure as the live thread's `Failed`, in its chat).
    RenameAgent { session: String, title: String },
    /// Have OpenCode generate a recorded session's title from its conversation, a ticket's
    /// keeping its key in front (answered with `Event::TitleGenerated`, and `Event::AgentSessions`
    /// when it took).
    GenerateTitle { session: String },
    /// Delete a recorded session from OpenCode, then its record (answered with
    /// `Event::AgentSessions`; a refusal as `Event::DeleteFailed`, the session back on the lists).
    DeleteAgent { session: String },
    /// Write a session's export (OpenCode's JSON, as Desktop's Export…) to `path` (answered with
    /// `Event::Exported`).
    ExportSession { session: String, path: std::path::PathBuf },
    /// Take the title OpenCode gave a recorded session into Junction's record (answered with
    /// `Event::AgentSessions`).
    RetitleAgent { session: String, title: String },
    /// Take the folder a recorded session moved to (`session.moved`) into Junction's record,
    /// with the checkout it belongs to (answered with `Event::AgentSessions`).
    MoveAgent { session: String, directory: String, checkout: String, worktree: bool },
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
    /// List the installed monospace fonts (`Event::MonoFonts`).
    DetectMonoFonts,
    /// Read these providers' plan limits now (answered with `Event::Usage`, one each).
    ReadUsage(Vec<usage::Provider>),
    /// For the OpenCode live thread (started on the first one while OpenCode is on).
    Live(opencode_live::LiveCommand),
    /// Git for a commit suggestion, on its own thread (answered with `Event::Git`).
    Git(crate::commits::GitJob),
    /// Read a file to attach inline to a prompt: the chat's or the Start agent dialog's
    /// (answered with `Event::Attached`).
    ReadAttachment(std::path::PathBuf, crate::chat::AttachTo),
    /// Check for, build or install an update of Junction (answered with `Event::Update`).
    Update(self_update::Job),
    /// Write the master's folder (`master::folder`) and, when `create`, create and record the
    /// master session on `model` unless one is recorded (answered with `Event::AgentSessions`,
    /// or `Event::MasterFailed`).
    EnsureMaster { create: bool, model: Option<crate::settings::ModelChoice> },
    /// Start the master fresh: a new master session in its folder on `model`, recorded as the
    /// master, with `old` archived (answered with `Event::AgentSessions`, or
    /// `Event::MasterFailed`).
    FreshMaster { old: String, model: Option<crate::settings::ModelChoice> },
    /// Read what the folders of sessions without a checkout hold (answered with
    /// `Event::SessionFolders`).
    ReadSessionFolders,
    /// Remove those folders but `keep` (in use), and the sessions in the ones removed, recorded
    /// and in OpenCode (answered with `Event::AgentSessions`, `Event::Purged` and `Event::SessionFolders`).
    PurgeSessionFolders { keep: Vec<String> },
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
    /// A sync round finished, with what it changed on the board (maybe nothing), for the
    /// master; `away`: the first round since launch, so the changes happened while Junction was
    /// closed. Sent after every round: the session events collected meanwhile go out then too.
    Round { changes: Vec<Change>, away: bool },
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
    OpenCodeCli(opencode_install::Cli),
    /// An install or update finished: the CLI after it, or why it didn't take.
    OpenCodeInstalled(Result<opencode_install::Installed, String>),
    /// Every recorded agent session, after one was added or its first prompt went (or didn't).
    /// `seq` orders the reads: one older than the last applied is stale.
    AgentSessions { seq: u64, sessions: Vec<AgentSession> },
    /// A title generation finished: the title it took, or why not.
    TitleGenerated { session: String, result: Result<String, String> },
    /// An export finished: where it was written, or why not.
    Exported(Result<std::path::PathBuf, String>),
    /// Deleting a session didn't work: its title and why.
    DeleteFailed { title: String, error: String },
    /// Starting, connecting, forking or disconnecting on this ticket failed: what didn't, and why
    /// (a toast).
    AgentFailed { ticket_key: String, what: &'static str, error: String },
    /// Creating the master session failed.
    MasterFailed(String),
    Models(Box<Result<opencode::Models, String>>),
    ServiceSessions(Result<Vec<opencode_kit::model::SessionInfo>, String>),
    /// The installed editors, by `open-in` id.
    Editors(Vec<&'static str>),
    /// The installed monospace families, by name (`fonts::installed_mono`).
    MonoFonts(Vec<String>),
    /// A provider's plan limits, or why they couldn't be read.
    Usage(usage::Provider, Result<usage::Limits, String>),
    Live(opencode_live::LiveEvent),
    Git(crate::commits::GitDone),
    Attached(crate::chat::AttachTo, Result<opencode_kit::model::Attachment, String>),
    Update(self_update::Update),
    /// What the folders of sessions without a checkout hold.
    SessionFolders(session_folders::Usage),
    /// What a purge of them did.
    Purged(session_folders::Purged),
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
            // Two workers: a source's task that blocks briefly (a Keychain read in rmcp's
            // credential store) doesn't hold up the others.
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_name("junction-sync-rt")
                .enable_all()
                .build()
                .expect("tokio runtime");
            let baseline = Snapshot { prs: store.prs().unwrap_or_default(), tickets: store.tickets().unwrap_or_default() };
            let involved = involved_keys(&baseline.prs);
            let (done_tx, done_rx) = unbounded_channel();
            let worker = Worker {
                store,
                emit: Emit { out: ev_tx, wake },
                settings,
                done: done_tx,
                jira: Slot::default(),
                github: Slot::default(),
                calendar: Slot::default(),
                probe: Slot::default(),
                jira_sign_in: false,
                jira_signing_in: false,
                involved,
                live: None,
                jira_reader: Arc::default(),
                service_starting: Arc::new(AtomicBool::new(false)),
                service_tried: None,
                round: None,
                round_again: false,
                feedback_sending: Arc::new(AtomicBool::new(false)),
                baseline,
                first_round: true,
                rebaseline_next: false,
                rebaseline_this: false,
            };
            rt.block_on(worker.run(cmd_rx, done_rx));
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

/// Sends events to the UI and wakes it. Cheap to clone into tasks and threads.
#[derive(Clone)]
struct Emit {
    out: mpsc::Sender<Event>,
    wake: rune::Waker,
}

impl Emit {
    fn send(&self, e: Event) {
        let _ = self.out.send(e);
        (self.wake)();
    }
}

/// One source's client and its sync task. The task takes the client and gives it back with its
/// outcome (`Done`), so the worker never waits on the network: while it runs, a tick or a Sync
/// press for that source only asks for another run after it (`again`).
struct Slot<C> {
    /// The client between runs; None while a run has it, or before the first connect.
    client: Option<C>,
    busy: bool,
    again: bool,
    /// Goes up when the settings the source reads change: a run started before is stale.
    generation: u64,
}

impl<C> Default for Slot<C> {
    fn default() -> Self {
        Slot { client: None, busy: false, again: false, generation: 0 }
    }
}

impl<C> Slot<C> {
    /// Takes the client for a run, or asks for one after the current run.
    fn start(&mut self) -> Option<(Option<C>, u64)> {
        if self.busy {
            self.again = true;
            return None;
        }
        self.busy = true;
        Some((self.client.take(), self.generation))
    }

    /// A run finished: its client comes back. Whether its outcome still holds, and whether to
    /// run again.
    fn finish(&mut self, client: Option<C>, generation: u64) -> (bool, bool) {
        self.busy = false;
        self.client = client;
        let current = generation == self.generation;
        (current, std::mem::take(&mut self.again) || !current)
    }
}

/// How a source's run ended.
enum Outcome<T> {
    Fetched(T),
    Failed(String),
    /// No stored session.
    NeedsSignIn,
    /// A sign-in that didn't work: report it and ask again.
    SignInFailed(String),
    /// Connected, with nothing to fetch yet.
    Idle,
}

/// A source task's result, for the worker to apply.
enum Done {
    /// `feedback`: the review feedback on my open pull requests, when it was read
    /// (`GitHub::feedback`, with the master on): the pull requests read in full and their items.
    GitHub { client: Option<GitHub>, generation: u64, outcome: Outcome<Vec<PullRequest>>, feedback: Option<crate::master::feedback::Read> },
    Jira { client: Option<Jira>, generation: u64, outcome: Outcome<Vec<Ticket>> },
    Calendar { client: Option<Calendar>, generation: u64, outcome: Outcome<Vec<CalEvent>> },
    /// What the OpenCode probe found, and whether to start the service if it's down.
    Probe { status: opencode::Status, start: bool },
}

struct Worker {
    store: Store,
    emit: Emit,
    settings: Settings,
    done: UnboundedSender<Done>,
    jira: Slot<Jira>,
    github: Slot<GitHub>,
    calendar: Slot<Calendar>,
    probe: Slot<()>,
    /// A Jira sign-in was asked for while a Jira run was under way: it's the next run.
    jira_sign_in: bool,
    /// The Jira run under way is a sign-in (another press doesn't queue a second).
    jira_signing_in: bool,
    involved: Vec<String>,
    /// The OpenCode live thread, while OpenCode is on and the UI asked for it.
    live: Option<opencode_live::Handle>,
    /// The connected Jira's reader on Settings' site, for the live thread's `session_context`
    /// calls: set as each Jira run hands its client back.
    jira_reader: Arc<std::sync::Mutex<Option<jira::Reader>>>,
    /// A service start is under way, and when Junction last tried one.
    service_starting: Arc<AtomicBool>,
    service_tried: Option<std::time::Instant>,
    /// The sync round under way, if any.
    round: Option<Round>,
    /// A round was asked for while one was under way: it's the next one.
    round_again: bool,
    /// Review feedback is being sent (`round_finished`).
    feedback_sending: Arc<AtomicBool>,
    /// The board as the last round left it (at launch, as the store kept it), to tell what the
    /// next round changed (`Event::Round`).
    baseline: Snapshot,
    /// No round has finished since launch: its changes happened while Junction was closed.
    first_round: bool,
    /// What the board covers changed (project, account, site): the next round to start takes
    /// its board as the baseline without reporting changes, and the round under way does too.
    rebaseline_next: bool,
    rebaseline_this: bool,
}

/// Which source a sync round waits on: GitHub's pull requests first, then Jira's tickets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Round {
    GitHub,
    Jira,
}

impl Worker {
    fn send(&self, e: Event) {
        self.emit.send(e);
    }

    async fn run(mut self, mut commands: UnboundedReceiver<Command>, mut done: UnboundedReceiver<Done>) {
        let mut round_tick = tokio::time::interval(ROUND_EVERY);
        let mut calendar_tick = tokio::time::interval(CALENDAR_EVERY);
        let mut opencode_tick = tokio::time::interval(OPENCODE_EVERY);
        let mut usage_tick = tokio::time::interval(USAGE_EVERY);
        let mut update_tick = tokio::time::interval(UPDATE_EVERY);
        for t in [&mut round_tick, &mut calendar_tick, &mut opencode_tick, &mut usage_tick, &mut update_tick] {
            t.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        }
        tokio::task::spawn_blocking(crate::sources::skills::install);
        self.start_round();
        round_tick.reset();
        loop {
            tokio::select! {
                Some(d) = done.recv() => {
                    let source = match d {
                        Done::GitHub { .. } => Some(Round::GitHub),
                        Done::Jira { .. } => Some(Round::Jira),
                        _ => None,
                    };
                    self.finished(d);
                    if source.is_some() && source == self.round {
                        self.round_step();
                    }
                }
                _ = round_tick.tick() => self.start_round(),
                _ = calendar_tick.tick() => self.sync_calendar(),
                _ = opencode_tick.tick() => {
                    if self.settings.opencode {
                        self.check_opencode(self.settings.opencode_start);
                    }
                }
                _ = usage_tick.tick() => self.read_usage(self.settings.usage.clone()),
                // Only an installed build updates: `cargo run` has nothing to replace.
                _ = update_tick.tick() => {
                    if self.settings.updates && crate::login::bundled() {
                        self.update(self_update::Job::Check { repo: self.settings.update_repo.clone() });
                    }
                }
                cmd = commands.recv() => match cmd {
                    Some(Command::Sync) => {
                        self.start_round();
                        self.sync_calendar();
                        round_tick.reset();
                        calendar_tick.reset();
                    }
                    Some(Command::SignIn(Source::Calendar)) => {
                        self.sign_in_calendar();
                        calendar_tick.reset();
                    }
                    Some(Command::SignIn(_)) => self.sign_in_jira(),
                    Some(Command::GhAccounts) => {
                        let emit = self.emit.clone();
                        tokio::task::spawn_blocking(move || emit.send(Event::GhAccounts(github::accounts().map_err(|e| e.to_string()))));
                    }
                    Some(Command::CheckOpenCode) => {
                        self.check_opencode(self.settings.opencode_start);
                        opencode_tick.reset();
                    }
                    Some(Command::StartOpenCode) => {
                        self.service_tried = None;
                        self.check_opencode(true);
                        opencode_tick.reset();
                    }
                    Some(Command::CheckOpenCodeCli) => {
                        let emit = self.emit.clone();
                        tokio::spawn(async move {
                            let installed = tokio::task::spawn_blocking(opencode_install::installed);
                            let latest = opencode_install::latest(&crate::sources::http()).await;
                            if let Err(e) = &latest {
                                crate::log::error(format_args!("opencode latest release: {e}"));
                            }
                            let installed = installed.await.ok().flatten();
                            emit.send(Event::OpenCodeCli(opencode_install::Cli { installed, latest: latest.ok() }));
                        });
                    }
                    Some(Command::InstallOpenCode(version)) => {
                        let emit = self.emit.clone();
                        let spawned = std::thread::Builder::new()
                            .name("junction-opencode-install".into())
                            .spawn(move || emit.send(Event::OpenCodeInstalled(opencode_install::install(version.as_deref()))));
                        if let Err(e) = spawned {
                            self.send(Event::OpenCodeInstalled(Err(format!("couldn't start the install: {e}"))));
                        }
                    }
                    Some(Command::StartAgent(req)) => self.agent_thread(move |store, emit| start_agent(store, emit, *req)),
                    Some(Command::ResendFirstPrompt(id)) => self.agent_thread(move |store, emit| resend_first_prompt(store, emit, &id)),
                    Some(Command::DisconnectAgent { session, ticket_key }) => self.agent_thread(move |store, emit| disconnect_agent(store, emit, &session, &ticket_key)),
                    Some(Command::RenameAgent { session, title }) => self.agent_thread(move |store, emit| rename_agent(store, emit, &session, &title)),
                    Some(Command::DeleteAgent { session }) => self.agent_thread(move |store, emit| delete_agent(store, emit, &session)),
                    Some(Command::GenerateTitle { session }) => self.agent_thread(move |store, emit| generate_title(store, emit, &session)),
                    Some(Command::ExportSession { session, path }) => self.agent_thread(move |_, emit| export_session(emit, &session, &path)),
                    Some(Command::RetitleAgent { session, title }) => self.agent_thread(move |store, emit| retitle_agent(store, emit, &session, &title)),
                    Some(Command::MoveAgent { session, directory, checkout, worktree }) => self.agent_thread(move |store, emit| move_agent(store, emit, &session, &directory, &checkout, worktree)),
                    Some(Command::RecordFork(session)) => self.agent_thread(move |store, emit| record_fork(store, emit, &session)),
                    Some(Command::ConnectAgent(req)) => self.agent_thread(move |store, emit| connect_agent(store, emit, &req)),
                    Some(Command::EnsureMaster { create, model }) => self.agent_thread(move |store, emit| ensure_master(store, emit, create, model)),
                    Some(Command::FreshMaster { old, model }) => self.agent_thread(move |store, emit| fresh_master(store, emit, &old, model)),
                    Some(Command::ReadSessionFolders) => {
                        let emit = self.emit.clone();
                        tokio::task::spawn_blocking(move || emit.send(Event::SessionFolders(session_folders::usage())));
                    }
                    Some(Command::PurgeSessionFolders { keep }) => self.agent_thread(move |store, emit| purge_session_folders(store, emit, &keep)),
                    Some(Command::Live(cmd)) => self.live_command(cmd),
                    Some(Command::Git(job)) => {
                        let emit = self.emit.clone();
                        tokio::task::spawn_blocking(move || emit.send(Event::Git(crate::commits::run(job))));
                    }
                    Some(Command::ReadAttachment(path, to)) => {
                        let emit = self.emit.clone();
                        tokio::task::spawn_blocking(move || emit.send(Event::Attached(to, session_view::composer::attachments::from_path(&path))));
                    }
                    Some(Command::ReadUsage(providers)) => self.read_usage(providers),
                    Some(Command::Update(job)) => {
                        if matches!(job, self_update::Job::Check { .. }) {
                            update_tick.reset();
                        }
                        self.update(job);
                    }
                    Some(Command::DetectEditors) => {
                        let emit = self.emit.clone();
                        tokio::task::spawn_blocking(move || emit.send(Event::Editors(crate::editor::installed())));
                    }
                    Some(Command::DetectMonoFonts) => {
                        let emit = self.emit.clone();
                        tokio::task::spawn_blocking(move || emit.send(Event::MonoFonts(crate::fonts::installed_mono())));
                    }
                    Some(Command::ListModels) => {
                        let emit = self.emit.clone();
                        tokio::task::spawn_blocking(move || emit.send(Event::Models(Box::new(opencode::models()))));
                    }
                    Some(Command::ListSessions) => {
                        let emit = self.emit.clone();
                        tokio::task::spawn_blocking(move || emit.send(Event::ServiceSessions(opencode::sessions())));
                    }
                    Some(Command::Settings(next)) => {
                        let prev = std::mem::replace(&mut self.settings, *next);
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
                            self.github.generation += 1;
                        }
                        if jira_changed {
                            self.jira.generation += 1;
                            self.rebaseline_next = true;
                            self.rebaseline_this |= self.round.is_some();
                            self.start_round();
                            round_tick.reset();
                        }
                        if calendar_on {
                            self.sync_calendar();
                            calendar_tick.reset();
                        }
                        if opencode_on {
                            self.check_opencode(self.settings.opencode_start);
                            opencode_tick.reset();
                        }
                        let updates_on = self.settings.updates && (!prev.updates || prev.update_repo != self.settings.update_repo);
                        if updates_on && crate::login::bundled() {
                            self.update(self_update::Job::Check { repo: self.settings.update_repo.clone() });
                            update_tick.reset();
                        }
                        if prev.prompt_suggestions != self.settings.prompt_suggestions
                            && let Some(live) = &self.live
                        {
                            live.send(opencode_live::LiveCommand::Suggest(self.settings.prompt_suggestions));
                        }
                        if prev.reactions != self.settings.reactions
                            && let Some(live) = &self.live
                        {
                            live.send(opencode_live::LiveCommand::Reactions(self.settings.reactions));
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

    /// Starts a sync round (GitHub, then Jira), or asks for one after the round under way.
    fn start_round(&mut self) {
        if self.round.is_some() {
            self.round_again = true;
            return;
        }
        self.round = Some(Round::GitHub);
        self.rebaseline_this |= std::mem::take(&mut self.rebaseline_next);
        if !self.sync_github() {
            self.round_step();
        }
    }

    /// The source the round waited on reported: on to Jira, or the round is over.
    fn round_step(&mut self) {
        match self.round {
            Some(Round::GitHub) => {
                self.round = Some(Round::Jira);
                self.sync_jira();
            }
            Some(Round::Jira) => {
                self.round = None;
                self.round_finished();
                if std::mem::take(&mut self.round_again) {
                    self.start_round();
                }
            }
            None => {}
        }
    }

    /// A round is over: what it changed since the last goes to the UI (nothing, too: the UI
    /// sends the master what sessions did meanwhile), and its board is the next baseline. A
    /// source that failed left the store as it was, so it changes nothing.
    fn round_finished(&mut self) {
        let after = match (self.store.prs(), self.store.tickets()) {
            (Ok(prs), Ok(tickets)) => Snapshot { prs, tickets },
            (Err(e), _) | (_, Err(e)) => {
                crate::log::error(format_args!("reading the board after a sync: {e}"));
                return self.send(Event::Round { changes: Vec::new(), away: false });
            }
        };
        let away = std::mem::replace(&mut self.first_round, false);
        let mut changes = if std::mem::take(&mut self.rebaseline_this) { Vec::new() } else { signals::diff(&self.baseline, &after) };
        self.baseline = after;
        // New review feedback goes to its sessions first, on a thread (git and OpenCode block),
        // and the round's event says where it went. One send at a time: a round ending meanwhile
        // leaves its feedback for the next.
        if !self.feedback_on() || self.feedback_sending.swap(true, Ordering::AcqRel) {
            return self.send(Event::Round { changes, away });
        }
        let sending = self.feedback_sending.clone();
        self.agent_thread(move |store, emit| {
            match store {
                Ok(store) => changes.extend(crate::master::feedback::deliver(&store, &opencode::server(&opencode::endpoint().0))),
                Err(e) => crate::log::error(format_args!("sending PR feedback: {e}")),
            }
            sending.store(false, Ordering::Release);
            emit(Event::Round { changes, away });
        });
    }

    /// Review feedback is read and sent while the master is on.
    fn feedback_on(&self) -> bool {
        self.settings.master && self.settings.opencode
    }

    /// Applies a source task's result: the store and the UI hear of it here, and a run asked
    /// for meanwhile (or made stale by a settings change) starts.
    fn finished(&mut self, d: Done) {
        match d {
            Done::GitHub { client, generation, outcome, feedback } => {
                let (current, again) = self.github.finish(client, generation);
                if current {
                    if let Outcome::Fetched(prs) = &outcome {
                        self.involved = involved_keys(prs);
                        let recorded = match feedback {
                            Some(read) if self.feedback_on() => self.store.record_feedback(&read, chrono::Utc::now().timestamp()),
                            Some(_) => Ok(()),
                            None if self.feedback_on() => Ok(()),
                            None => self.store.forget_feedback(),
                        };
                        if let Err(e) = recorded {
                            crate::log::error(format_args!("recording PR feedback: {e}"));
                        }
                    }
                    self.apply(Source::GitHub, outcome, |store, prs, at| store.replace_prs(prs, at), |prs, at| Event::Prs { prs, at });
                }
                if again {
                    self.sync_github();
                }
            }
            Done::Jira { client, generation, outcome } => {
                let reader = client.as_ref().zip(self.settings.jira_site.as_deref()).and_then(|(j, site)| j.reader(site));
                if let Ok(mut r) = self.jira_reader.lock() {
                    *r = reader;
                }
                let (current, again) = self.jira.finish(client, generation);
                self.jira_signing_in = false;
                if current {
                    self.apply(Source::Jira, outcome, |store, t, at| store.replace_tickets(t, at), |tickets, at| Event::Tickets { tickets, at });
                }
                if std::mem::take(&mut self.jira_sign_in) {
                    self.sign_in_jira();
                } else if again {
                    self.sync_jira();
                }
            }
            Done::Calendar { client, generation, outcome } => {
                let (current, again) = self.calendar.finish(client, generation);
                if current {
                    self.apply(Source::Calendar, outcome, |store, e, at| store.replace_events(e, at), |events, at| Event::Events { events, at });
                }
                if again {
                    self.sync_calendar();
                }
            }
            Done::Probe { status, start } => {
                self.probe.finish(None, 0);
                self.start_opencode_if_down(status, start);
            }
        }
    }

    fn apply<T>(
        &mut self,
        source: Source,
        outcome: Outcome<Vec<T>>,
        write: impl FnOnce(&mut Store, &[T], i64) -> rusqlite::Result<()>,
        event: impl FnOnce(Vec<T>, i64) -> Event,
    ) {
        match outcome {
            Outcome::Fetched(items) => {
                let at = chrono::Utc::now().timestamp();
                if let Err(e) = write(&mut self.store, &items, at) {
                    crate::log::error(format_args!("store write failed: {e}"));
                }
                self.send(event(items, at));
            }
            Outcome::Failed(msg) => self.fail(source, msg),
            Outcome::NeedsSignIn => self.send(Event::NeedsSignIn(source)),
            Outcome::SignInFailed(msg) => {
                self.fail(source, msg);
                self.send(Event::NeedsSignIn(source));
            }
            Outcome::Idle => self.send(Event::Idle(source)),
        }
    }

    /// An update job, on its own thread (a build takes minutes).
    fn update(&self, job: self_update::Job) {
        let emit = self.emit.clone();
        self_update::run(job, move |u| emit.send(Event::Update(u)));
    }

    /// Reads each provider's plan limits on its own thread (a CLI each, about a second).
    fn read_usage(&self, providers: Vec<usage::Provider>) {
        for p in providers {
            let emit = self.emit.clone();
            tokio::task::spawn_blocking(move || emit.send(Event::Usage(p, usage::read(p))));
        }
    }

    /// Whether a `Done::GitHub` is coming: false with no account picked.
    fn sync_github(&mut self) -> bool {
        let Some(account) = self.settings.github_account.clone() else { return false };
        let project = self.settings.jira_project.clone();
        let feedback = self.feedback_on();
        let Some((client, generation)) = self.github.start() else { return true };
        // What a search that fails keeps (`GitHub::pull_requests`).
        let last = self.store.prs().unwrap_or_default();
        let (emit, done) = (self.emit.clone(), self.done.clone());
        tokio::spawn(async move {
            emit.send(Event::Syncing(Source::GitHub));
            // A client made for other settings is made again.
            let client = client.filter(|g| g.is_for(&account, &project));
            let client = match client {
                Some(g) => Ok(g),
                // `gh auth token` runs a process.
                None => tokio::task::spawn_blocking(move || GitHub::new(&account, &project).map_err(|e| e.to_string()))
                    .await
                    .unwrap_or_else(|e| Err(format!("GitHub: {e}"))),
            };
            let (client, outcome, feedback) = match client {
                Ok(g) => match g.pull_requests(&last).await {
                    Ok(prs) => {
                        let read = if feedback { Some(g.feedback(&prs).await) } else { None };
                        (Some(g), Outcome::Fetched(prs), read)
                    }
                    // Fetch a fresh token next time (it may have been rotated by `gh auth refresh`).
                    Err(e) => (None, Outcome::Failed(e.to_string()), None),
                },
                Err(e) => (None, Outcome::Failed(e), None),
            };
            let _ = done.send(Done::GitHub { client, generation, outcome, feedback });
        });
        true
    }

    fn sync_jira(&mut self) {
        let site = self.settings.jira_site.clone();
        let (project, sprints, involved) = (self.settings.jira_project.clone(), self.settings.jira_sprints, self.involved.clone());
        let Some((client, generation)) = self.jira.start() else { return };
        let (emit, done) = (self.emit.clone(), self.done.clone());
        tokio::spawn(async move {
            emit.send(Event::Syncing(Source::Jira));
            let (client, outcome) = jira_run(&emit, client, None, site, project, sprints, involved).await;
            let _ = done.send(Done::Jira { client, generation, outcome });
        });
    }

    /// The browser sign-in, then a sync. It can wait minutes on the browser: it runs as Jira's
    /// task, so nothing else waits with it.
    fn sign_in_jira(&mut self) {
        if self.jira.busy {
            self.jira_sign_in |= !self.jira_signing_in;
            return;
        }
        let site = self.settings.jira_site.clone();
        let (project, sprints, involved) = (self.settings.jira_project.clone(), self.settings.jira_sprints, self.involved.clone());
        let Some((client, generation)) = self.jira.start() else { return };
        self.jira_signing_in = true;
        let (emit, done) = (self.emit.clone(), self.done.clone());
        tokio::spawn(async move {
            emit.send(Event::SigningIn(Source::Jira));
            let signed_in = jira::sign_in().await.map_err(|e| e.to_string());
            let (client, outcome) = match signed_in {
                Ok(session) => jira_run(&emit, client, Some(session), site, project, sprints, involved).await,
                Err(e) => (client, Outcome::SignInFailed(format!("sign-in: {e}"))),
            };
            let _ = done.send(Done::Jira { client, generation, outcome });
        });
    }

    fn sync_calendar(&mut self) {
        if !self.settings.calendar {
            return;
        }
        let Some((client, generation)) = self.calendar.start() else { return };
        let (emit, done) = (self.emit.clone(), self.done.clone());
        tokio::spawn(async move {
            emit.send(Event::Syncing(Source::Calendar));
            let (client, outcome) = calendar_run(client).await;
            let _ = done.send(Done::Calendar { client, generation, outcome });
        });
    }

    fn sign_in_calendar(&mut self) {
        if self.calendar.busy {
            return;
        }
        let Some((client, generation)) = self.calendar.start() else { return };
        let (emit, done) = (self.emit.clone(), self.done.clone());
        tokio::spawn(async move {
            emit.send(Event::SigningIn(Source::Calendar));
            let (client, outcome) = match Calendar::sign_in().await {
                Ok(c) => calendar_run(Some(c)).await,
                Err(e) => (client, Outcome::SignInFailed(format!("sign-in: {e}"))),
            };
            let _ = done.send(Done::Calendar { client, generation, outcome });
        });
    }

    fn live_command(&mut self, cmd: opencode_live::LiveCommand) {
        if !self.settings.opencode {
            return;
        }
        let (suggest, reactions) = (self.settings.prompt_suggestions, self.settings.reactions);
        let reads = context_tool::Reads { store: self.store.path(), jira: self.jira_reader.clone(), rt: tokio::runtime::Handle::current() };
        let live = self.live.get_or_insert_with(|| {
            let emit = self.emit.clone();
            let live = opencode_live::spawn(reads, move |e| emit.send(Event::Live(e)));
            live.send(opencode_live::LiveCommand::Suggest(suggest));
            live.send(opencode_live::LiveCommand::Reactions(reactions));
            live
        });
        live.send(cmd);
    }

    /// Runs agent work on its own thread with its own store connection: making a worktree can
    /// take minutes, and the other sources keep syncing meanwhile.
    fn agent_thread(&self, work: impl FnOnce(Result<Store, String>, &dyn Fn(Event)) + Send + 'static) {
        let emit = self.emit.clone();
        let store = match self.store.reopen() {
            Some(r) => r.map_err(|e| format!("cache: {e}")),
            None => Err("cache: in memory".into()),
        };
        let spawned = std::thread::Builder::new().name("junction-agent".into()).spawn(move || {
            work(store, &|e| emit.send(e));
        });
        if let Err(e) = spawned {
            crate::log::error(format_args!("agent thread: {e}"));
        }
    }

    /// Probes the service (`opencode-kit`'s probe blocks, so on the blocking pool); `start`:
    /// start it if it's down.
    fn check_opencode(&mut self, start: bool) {
        if self.service_starting.load(Ordering::Relaxed) || self.probe.start().is_none() {
            return;
        }
        let done = self.done.clone();
        tokio::spawn(async move {
            let status = tokio::task::spawn_blocking(opencode::check).await;
            let status = status.unwrap_or_else(|e| {
                let (http, registered) = opencode::endpoint();
                opencode::Status::NotRunning { url: http.url, registered, reason: format!("the probe failed: {e}") }
            });
            let _ = done.send(Done::Probe { status, start });
        });
    }

    /// When the service isn't running and `start`, starts it on its own thread (a start takes
    /// seconds) unless one is under way or the last try was too recent.
    fn start_opencode_if_down(&mut self, status: opencode::Status, start: bool) {
        let recent = self.service_tried.is_some_and(|at| at.elapsed() < SERVICE_RETRY);
        if self.service_starting.load(Ordering::Relaxed) || !(start && !recent && matches!(status, opencode::Status::NotRunning { .. })) {
            return self.send(Event::OpenCode(status));
        }
        self.service_tried = Some(std::time::Instant::now());
        self.service_starting.store(true, Ordering::Relaxed);
        self.send(Event::OpenCode(opencode::Status::Starting));
        let (emit, starting) = (self.emit.clone(), self.service_starting.clone());
        let spawned = std::thread::Builder::new().name("junction-opencode-start".into()).spawn(move || {
            let status = opencode_service::start().unwrap_or_else(|e| {
                let (http, registered) = opencode::endpoint();
                opencode::Status::NotRunning { url: http.url, registered, reason: format!("Junction couldn't start it: {e}") }
            });
            starting.store(false, Ordering::Relaxed);
            emit.send(Event::OpenCode(status));
        });
        if let Err(e) = spawned {
            self.service_starting.store(false, Ordering::Relaxed);
            crate::log::error(format_args!("opencode start thread: {e}"));
        }
    }

    fn fail(&self, source: Source, msg: String) {
        let _ = self.store.record_error(source.store_key(), &msg);
        self.send(Event::Failed(source, msg));
    }
}

/// Jira's run: connects (with `session` from a sign-in, else the stored one) unless `client` is
/// connected, then fetches the board's tickets. A failed fetch drops the client so the next run
/// reconnects (expired session, network change).
async fn jira_run(
    emit: &Emit,
    client: Option<Jira>,
    session: Option<rmcp::transport::AuthorizationManager>,
    site: Option<String>,
    project: String,
    sprints: bool,
    involved: Vec<String>,
) -> (Option<Jira>, Outcome<Vec<Ticket>>) {
    let mut client = match (client, session) {
        (Some(j), None) => j,
        (_, session) => {
            let session = match session {
                Some(s) => s,
                None => match jira::stored_session().await {
                    Ok(Some(s)) => s,
                    Ok(None) => return (None, Outcome::NeedsSignIn),
                    Err(e) => return (None, Outcome::Failed(e.to_string())),
                },
            };
            match Jira::connect(session).await {
                Ok(j) => {
                    emit.send(Event::JiraSites(j.sites().to_vec()));
                    j
                }
                Err(e) => return (None, Outcome::Failed(e.to_string())),
            }
        }
    };
    // Setup hasn't picked a site yet: connecting was enough (it listed the sites).
    let Some(site_url) = site else { return (Some(client), Outcome::Idle) };
    let query = jira::Query { site_url: &site_url, project: &project, sprints };
    match client.tickets(&query, &involved).await {
        Ok(tickets) => (Some(client), Outcome::Fetched(tickets)),
        Err(e) => (None, Outcome::Failed(e.to_string())),
    }
}

/// Calendar's run: the stored session unless `client` is one, then today's events. An expired
/// grant drops the client and asks for sign-in instead of failing every sync.
async fn calendar_run(client: Option<Calendar>) -> (Option<Calendar>, Outcome<Vec<CalEvent>>) {
    let client = match client {
        Some(c) => Ok(Some(c)),
        // The Keychain read runs a process.
        None => tokio::task::spawn_blocking(|| Calendar::stored().map_err(|e| e.to_string())).await.unwrap_or_else(|e| Err(e.to_string())),
    };
    let mut client = match client {
        Ok(Some(c)) => c,
        Ok(None) => return (None, Outcome::NeedsSignIn),
        Err(e) => return (None, Outcome::Failed(e)),
    };
    match client.today().await {
        Ok(events) => (Some(client), Outcome::Fetched(events)),
        Err(e) if e.to_string() == crate::sources::google::SIGN_IN_EXPIRED => (None, Outcome::SignInFailed(e.to_string())),
        Err(e) => (Some(client), Outcome::Failed(e.to_string())),
    }
}

/// Creates the session, records it, then sends its first prompt: a failed send leaves a recorded
/// session to send to again.
fn start_agent(store: Result<Store, String>, emit: &dyn Fn(Event), req: opencode::StartRequest) {
    let ticket_key = req.ticket.as_ref().map(|t| t.key.clone()).unwrap_or_default();
    let store = match store {
        Ok(s) => s,
        Err(e) => return emit(Event::AgentFailed { ticket_key, what: "Couldn't start a session", error: e }),
    };
    let recorded = |store: &Store| emit_sessions(store, emit);
    if let Err(error) = start_recorded(&store, &req, &recorded) {
        emit(Event::AgentFailed { ticket_key, what: "Couldn't start a session", error });
    }
}

/// Creates the session, records it and sends its first prompt, calling `recorded` once it's
/// recorded and again once the prompt's outcome is: the recorded session, and whether its first
/// prompt went. Err when there's no recorded session. Blocking (a worktree takes minutes). The
/// worker's Start agent and the master's `start_session` (`master_tool`) both start this way.
pub(crate) fn start_recorded(store: &Store, req: &opencode::StartRequest, recorded: &dyn Fn(&Store)) -> Result<(AgentSession, Result<(), String>), String> {
    let created = opencode::create(req, chrono::Utc::now().timestamp())?;
    if let Err(e) = store.add_agent_session(&created.session, &created.prompt) {
        // Unrecorded, it would run where Junction can't find it again.
        created.discard();
        return Err(format!("recording the session: {e}"));
    }
    // A standalone session started with nothing typed has no first prompt: it's ready as is.
    let sent = if created.prompt.is_empty() {
        Ok(())
    } else {
        recorded(store);
        opencode::send_first(&created.server, &created.session.id, &created.session.directory, &created.prompt, Settings::stored(store).reactions)
    };
    if let Err(e) = store.first_prompt_result(&created.session.id, sent.as_ref().err().map(String::as_str), chrono::Utc::now().timestamp()) {
        crate::log::error(format_args!("store write failed: {e}"));
    }
    recorded(store);
    Ok((created.session, sent))
}

fn resend_first_prompt(store: Result<Store, String>, emit: &dyn Fn(Event), session: &str) {
    let store = match store {
        Ok(s) => s,
        Err(e) => return crate::log::error(format_args!("resending to {session}: {e}")),
    };
    if let Err(e) = store.clear_first_prompt_error(session) {
        crate::log::error(format_args!("store write failed: {e}"));
    }
    let dir = store.agent_sessions().ok().and_then(|all| all.into_iter().find(|a| a.id == session)).map(|a| a.directory).unwrap_or_default();
    let sent = match store.first_prompt(session) {
        Ok(Some(prompt)) => opencode::resend_first(session, &dir, &prompt, Settings::stored(&store).reactions),
        Ok(None) => Err("Junction has no record of this session".into()),
        Err(e) => Err(format!("cache: {e}")),
    };
    first_prompt_result(&store, emit, session, sent);
}

/// Removes the folders of sessions without a checkout but `keep`, then the sessions that worked
/// in the ones removed: Junction's records, and OpenCode's sessions with their messages (recorded
/// or not).
fn purge_session_folders(store: Result<Store, String>, emit: &dyn Fn(Event), keep: &[String]) {
    let mut purged = session_folders::purge(keep);
    let mut recorded = Vec::new();
    match store {
        Ok(store) => {
            let gone: Vec<AgentSession> = store.agent_sessions().unwrap_or_default().into_iter().filter(|a| !a.is_master() && purged.removed.contains(&a.directory)).collect();
            for a in gone {
                if let Err(e) = store.delete_agent_session(&a.id) {
                    purged.errors.push(format!("forgetting {}: {e}", a.id));
                }
                recorded.push(a.id);
            }
            emit_sessions(&store, emit);
        }
        Err(e) => purged.errors.push(format!("forgetting their sessions: {e}")),
    }
    let (deleted, errors) = opencode::delete_sessions_in(&purged.removed, &recorded);
    purged.sessions = deleted;
    purged.errors.extend(errors);
    emit(Event::Purged(purged));
    emit(Event::SessionFolders(session_folders::usage()));
}

/// Only Junction's record goes: OpenCode keeps the session. A failed write is logged, and the
/// list sent back still has the session, so it shows again.
fn disconnect_agent(store: Result<Store, String>, emit: &dyn Fn(Event), session: &str, ticket_key: &str) {
    let failed = |error: String| emit(Event::AgentFailed { ticket_key: ticket_key.to_owned(), what: "Couldn't disconnect the session", error });
    let store = match store {
        Ok(s) => s,
        Err(e) => return failed(e),
    };
    if let Err(e) = store.delete_agent_session(session) {
        failed(e.to_string());
    }
    emit_sessions(&store, emit);
}

/// OpenCode's title first, so the record only takes a name the session has. Either way the
/// recorded list goes back, putting the old title back in the UI after a failure.
fn rename_agent(store: Result<Store, String>, emit: &dyn Fn(Event), session: &str, title: &str) {
    let failed = |error: String| emit(Event::Live(opencode_live::LiveEvent::Failed { session: session.to_owned(), error: format!("Renaming didn't take: {error}") }));
    let store = match store {
        Ok(s) => s,
        Err(e) => return failed(e),
    };
    match opencode::rename(session, title) {
        Ok(()) => {
            if let Err(e) = store.rename_agent_session(session, title) {
                failed(e.to_string());
            }
        }
        Err(e) => failed(e),
    }
    emit_sessions(&store, emit);
}

fn generate_title(store: Result<Store, String>, emit: &dyn Fn(Event), session: &str) {
    let result = store.and_then(|store| {
        let record = store.agent_sessions().map_err(|e| e.to_string())?.into_iter().find(|a| a.id == session).ok_or("it isn't recorded")?;
        opencode::rename(session, "")?;
        let generated = opencode::sessions()?.into_iter().find(|i| i.id == session).map(|i| i.title.to_string()).filter(|t| !t.is_empty()).ok_or("OpenCode gave it no title")?;
        let title = record.titled(&generated);
        if title != generated {
            opencode::rename(session, &title)?;
        }
        store.rename_agent_session(session, &title).map_err(|e| e.to_string())?;
        emit_sessions(&store, emit);
        Ok(generated)
    });
    emit(Event::TitleGenerated { session: session.to_owned(), result });
}

fn delete_agent(store: Result<Store, String>, emit: &dyn Fn(Event), session: &str) {
    let store = match store {
        Ok(s) => s,
        Err(error) => return emit(Event::DeleteFailed { title: session.to_owned(), error }),
    };
    let title = store.agent_sessions().ok().and_then(|all| all.into_iter().find(|a| a.id == session)).map_or_else(|| session.to_owned(), |a| a.short_title().to_owned());
    let result = opencode::delete(session).and_then(|()| store.delete_agent_session(session).map_err(|e| e.to_string()));
    if let Err(error) = result {
        emit(Event::DeleteFailed { title, error });
    }
    emit_sessions(&store, emit);
}

fn export_session(emit: &dyn Fn(Event), session: &str, path: &std::path::Path) {
    let result = opencode::connect().and_then(|(server, _)| server.export_session(session).map_err(|e| e.to_string())).and_then(|(_, json)| std::fs::write(path, json).map_err(|e| format!("{}: {e}", path.display())));
    emit(Event::Exported(result.map(|()| path.to_path_buf())));
}

/// The record only: the title is OpenCode's already.
fn retitle_agent(store: Result<Store, String>, emit: &dyn Fn(Event), session: &str, title: &str) {
    let store = match store {
        Ok(s) => s,
        Err(e) => return crate::log::error(format_args!("retitling {session}: {e}")),
    };
    if let Err(e) = store.rename_agent_session(session, title) {
        crate::log::error(format_args!("retitling {session}: {e}"));
    }
    emit_sessions(&store, emit);
}

/// The record only: the session is in its new folder in OpenCode already.
fn move_agent(store: Result<Store, String>, emit: &dyn Fn(Event), session: &str, directory: &str, checkout: &str, worktree: bool) {
    let store = match store {
        Ok(s) => s,
        Err(e) => return crate::log::error(format_args!("moving {session}: {e}")),
    };
    if let Err(e) = store.move_agent_session(session, directory, checkout, worktree) {
        crate::log::error(format_args!("moving {session}: {e}"));
    }
    emit_sessions(&store, emit);
}

fn first_prompt_result(store: &Store, emit: &dyn Fn(Event), session: &str, sent: Result<(), String>) {
    let error = sent.err();
    if let Err(e) = store.first_prompt_result(session, error.as_deref(), chrono::Utc::now().timestamp()) {
        crate::log::error(format_args!("store write failed: {e}"));
    }
    emit_sessions(store, emit);
}

/// A fork has no first prompt of its own to send: it's recorded as sent.
fn record_fork(store: Result<Store, String>, emit: &dyn Fn(Event), session: &AgentSession) {
    let failed = |error: String| emit(Event::AgentFailed { ticket_key: session.ticket_key.clone(), what: "Couldn't record the fork", error });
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
    let failed = |error: String| emit(Event::AgentFailed { ticket_key: req.ticket_key.clone(), what: "Couldn't connect the session", error });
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

/// Writes the master's folder; with `create`, creates the master session there and records it,
/// unless another start recorded one meanwhile. It has no first prompt: digests are its prompts.
fn ensure_master(store: Result<Store, String>, emit: &dyn Fn(Event), create: bool, model: Option<crate::settings::ModelChoice>) {
    if !create {
        let dir = crate::master::folder::dir();
        if let Err(e) = crate::master::folder::ensure(&dir) {
            crate::log::error(format_args!("writing {}: {e}", dir.display()));
        }
        return;
    }
    let store = match store {
        Ok(s) => s,
        Err(e) => return emit(Event::MasterFailed(e)),
    };
    if store.agent_sessions().is_ok_and(|all| all.iter().any(|a| a.role == crate::model::Role::Master)) {
        return emit_sessions(&store, emit);
    }
    let recorded = crate::master::folder::create(model.as_ref(), chrono::Utc::now().timestamp(), |s| record_sent(&store, s).map_err(|e| e.to_string()));
    match recorded {
        Ok(_) => emit_sessions(&store, emit),
        Err(e) => emit(Event::MasterFailed(e)),
    }
}

/// Starts the master fresh (`master::reset`): a new session in its folder, as `ensure_master`
/// creates one, recorded as the master with `old` archived. Only while `old` is the recorded
/// master; another start that replaced it meanwhile is reported as it is.
fn fresh_master(store: Result<Store, String>, emit: &dyn Fn(Event), old: &str, model: Option<crate::settings::ModelChoice>) {
    use crate::model::Role;
    let store = match store {
        Ok(s) => s,
        Err(e) => return emit(Event::MasterFailed(e)),
    };
    let current = match store.agent_sessions() {
        Ok(all) => all.into_iter().find(|a| a.role == Role::Master).map(|a| a.id),
        Err(e) => return emit(Event::MasterFailed(format!("reading the sessions: {e}"))),
    };
    match current {
        Some(id) if id == old => {}
        Some(_) => return emit_sessions(&store, emit),
        None => return emit(Event::MasterFailed("no master is recorded to start fresh".into())),
    }
    // The old one is archived first, so there's never two masters; put back if recording fails.
    let record = |s: &AgentSession| -> Result<(), String> {
        store.set_agent_role(old, Role::MasterArchived).map_err(|e| format!("archiving {old}: {e}"))?;
        record_sent(&store, s).map_err(|e| {
            let _ = store.delete_agent_session(&s.id);
            if let Err(back) = store.set_agent_role(old, Role::Master) {
                crate::log::error(format_args!("putting back master {old}: {back}"));
            }
            e.to_string()
        })
    };
    match crate::master::folder::create(model.as_ref(), chrono::Utc::now().timestamp(), record) {
        Ok(_) => emit_sessions(&store, emit),
        Err(e) => emit(Event::MasterFailed(format!("starting it fresh: {e}"))),
    }
}

/// Records a session whose prompts don't come from Junction.
fn record_sent(store: &Store, session: &AgentSession) -> rusqlite::Result<()> {
    let none = crate::store::FirstPrompt::default();
    store.add_agent_session(session, &none)?;
    store.first_prompt_result(&session.id, None, session.created_at)
}

/// Sends every recorded session, numbered in the order they were read: agent threads race, and
/// the UI keeps only the latest read (`Event::AgentSessions`).
fn emit_sessions(store: &Store, emit: &dyn Fn(Event)) {
    if let Some((seq, sessions)) = read_sessions(store) {
        emit(Event::AgentSessions { seq, sessions });
    }
}

/// Every recorded session, numbered in the order read (`Event::AgentSessions`'s `seq`; the
/// live thread's `LiveEvent::AgentSessions` takes the same numbers). None when the read fails,
/// logged.
pub(crate) fn read_sessions(store: &Store) -> Option<(u64, Vec<AgentSession>)> {
    static SEQ: std::sync::Mutex<u64> = std::sync::Mutex::new(0);
    let mut seq = SEQ.lock().unwrap_or_else(|p| p.into_inner());
    match store.agent_sessions() {
        Ok(sessions) => {
            *seq += 1;
            Some((*seq, sessions))
        }
        Err(e) => {
            crate::log::error(format_args!("reading agent sessions: {e}"));
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::pr;

    #[test]
    fn a_slot_runs_once_at_a_time_and_queues_one_more() {
        let mut slot: Slot<&str> = Slot { client: Some("client"), ..Slot::default() };
        let (client, generation) = slot.start().expect("idle: it runs");
        assert_eq!(client, Some("client"));
        assert!(slot.start().is_none(), "busy: asks for another run");
        assert!(slot.start().is_none());
        assert_eq!(slot.finish(client, generation), (true, true), "current, and once more");
        assert_eq!(slot.client, Some("client"), "the client comes back");
        let (client, generation) = slot.start().unwrap();
        assert_eq!(slot.finish(client, generation), (true, false));
    }

    #[test]
    fn a_run_started_before_a_settings_change_is_stale() {
        let mut slot: Slot<()> = Slot::default();
        let (client, generation) = slot.start().unwrap();
        slot.generation += 1;
        assert_eq!(slot.finish(client, generation), (false, true), "dropped, and run again");
    }

    #[test]
    fn involved_keys_are_unique_and_sorted() {
        let prs = [pr(1, "ENROLY-2 and ENROLY-1"), pr(2, "ENROLY-1 again"), pr(3, "no key")];
        assert_eq!(involved_keys(&prs), ["ENROLY-1", "ENROLY-2"]);
    }
}
