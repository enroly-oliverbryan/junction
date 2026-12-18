//! Normalised items and column assignment. Column mapping lives here and only here.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

/// A Jira ticket as the dashboard needs it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Ticket {
    pub key: String,
    pub summary: String,
    pub status: String,
    /// Jira's status category: "To Do", "In Progress" or "Done".
    pub status_category: String,
    pub issue_type: Option<String>,
    pub priority: Option<String>,
    pub flagged: bool,
    /// RFC 3339.
    pub updated: Option<String>,
    pub url: String,
    /// Display name, when assigned.
    #[serde(default)]
    pub assignee: Option<String>,
    /// Assigned to me. False for sprint tickets I'm only involved in through a PR.
    #[serde(default = "yes")]
    pub mine: bool,
    /// Markdown, None when the ticket has none.
    #[serde(default)]
    pub description: Option<String>,
}

fn yes() -> bool {
    true
}

/// An agent session as the board shows it (`State::board_sessions` makes them from Junction's
/// OpenCode sessions and their live state).
#[derive(Clone, Debug, PartialEq)]
pub struct Session {
    pub id: String,
    pub title: String,
    /// `OPENCODE`.
    pub provider: String,
    /// The checkout it works in.
    pub project: String,
    /// The worktree's folder name, when it works in one (`AgentSession::worktree_name`).
    pub worktree: Option<String>,
    pub state: SessionState,
    pub ticket_key: Option<String>,
    /// RFC 3339.
    pub last_activity: String,
    /// Seconds its run has gone, while it runs (`State::run_secs`).
    pub run_secs: Option<i64>,
    /// The local ports its terminals serve, while they answer (`terminal.rs`).
    pub ports: Vec<u16>,
    /// Master started it (or was handed it): it shows in the widget's Master section, with a
    /// Master mark wherever else it shows.
    pub by_master: bool,
    /// One of an automation's runs: it shows in the widget's Automations section.
    pub automation: bool,
}

impl Session {
    /// Whether it waits on me: Master hears when one of its sessions finishes, fails or asks a
    /// question, so only a permission it waits on is mine.
    pub fn needs_me(&self) -> bool {
        if self.by_master {
            self.state == SessionState::WaitingApproval
        } else if self.automation {
            // Nobody waits on a run that finished.
            matches!(self.state, SessionState::WaitingApproval | SessionState::WaitingInput | SessionState::Failed)
        } else {
            self.state.needs_me()
        }
    }

    /// Its state as shown: "Running for 12s", "Running for 11m" while a run goes (`run_time`).
    pub fn state_label(&self) -> String {
        state_label(self.state, self.run_secs)
    }
}

/// A state's label with the run time after it, "Running for 11m", when it has one.
pub fn state_label(state: SessionState, run_secs: Option<i64>) -> String {
    match run_secs.map(run_time) {
        Some(t) => format!("{} for {t}", state.label()),
        None => state.label().to_owned(),
    }
}

/// A run time as shown after "Running for": "12s" under a minute, then "11m", "1h 05m".
pub fn run_time(secs: i64) -> String {
    let m = secs / 60;
    match m {
        0 => format!("{}s", secs.max(0)),
        1..60 => format!("{m}m"),
        _ => format!("{}h {:02}m", m / 60, m % 60),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionState {
    WaitingApproval,
    WaitingInput,
    /// The agent finished and I haven't looked since.
    Finished,
    Failed,
    Running,
    Idle,
}

impl SessionState {
    pub fn label(self) -> &'static str {
        match self {
            SessionState::WaitingApproval => "Waiting for approval",
            SessionState::WaitingInput => "Waiting for input",
            SessionState::Finished => "Finished, not reviewed",
            SessionState::Failed => "Errored",
            SessionState::Running => "Running",
            SessionState::Idle => "Idle",
        }
    }

    pub fn needs_me(self) -> bool {
        matches!(self, SessionState::WaitingApproval | SessionState::WaitingInput | SessionState::Finished | SessionState::Failed)
    }
}

/// `Session::provider` for an OpenCode session Junction started (`AgentSession`): it links to its
/// ticket explicitly, and opening it opens the ticket's detail rather than another app.
pub const OPENCODE: &str = "OpenCode";

/// An OpenCode session Junction started for a ticket (`store`'s `agent_sessions`). The link is
/// explicit: no title or branch matching.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AgentSession {
    /// OpenCode's session id (`ses_…`), chosen by Junction before the session was created.
    pub id: String,
    /// The ticket it works on; empty for a standalone session (`ticket`).
    pub ticket_key: String,
    /// The OpenCode service's host (`/api/info` hostname) it was started on.
    pub service: String,
    /// The checkout's name in Settings when it was started.
    pub checkout: String,
    /// Where the session works: the checkout, or the worktree made from it.
    pub directory: String,
    pub worktree: bool,
    pub title: String,
    /// Unix seconds.
    pub created_at: i64,
    /// The first prompt reached the session.
    pub sent: bool,
    /// Why the first prompt didn't send (it can be sent again).
    pub error: Option<String>,
    /// Whose it is: the user's own, Master itself, or one Master started (`docs/MASTER.md`).
    pub owner: Owner,
}

/// Who a recorded session belongs to (the store's `owner` column).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Owner {
    /// The user's own: started, connected or forked by them.
    #[default]
    User,
    /// The Master session itself (`master/`). One at a time.
    Master,
    /// One Master started (or was handed): Master hears when its runs end.
    ByMaster,
    /// An automation's run.
    Automation,
}

impl Owner {
    /// As the store's `owner` column has it.
    pub fn as_str(self) -> &'static str {
        match self {
            Owner::User => "",
            Owner::Master => "master",
            Owner::ByMaster => "by-master",
            Owner::Automation => "automation",
        }
    }

    /// The store's `owner` column; anything unknown is the user's.
    pub fn parse(s: &str) -> Owner {
        match s {
            "master" => Owner::Master,
            "by-master" => Owner::ByMaster,
            "automation" => Owner::Automation,
            _ => Owner::User,
        }
    }
}

impl AgentSession {
    /// The Master session itself: none of the board's, the widget's rows' or Connect existing's
    /// business.
    pub fn is_master(&self) -> bool {
        self.owner == Owner::Master
    }

    /// One Master started or was handed.
    pub fn by_master(&self) -> bool {
        self.owner == Owner::ByMaster
    }

    /// The ticket it works on; None for a standalone session.
    pub fn ticket(&self) -> Option<&str> {
        Some(self.ticket_key.as_str()).filter(|k| !k.is_empty())
    }

    /// Whether it was started without a checkout, in a folder of its own with no repository
    /// (`session_folders`, or Master's): nothing to push or commit.
    pub fn no_checkout(&self) -> bool {
        self.is_master() || crate::sources::session_folders::owns(&self.directory)
    }

    /// The worktree's folder name, when it works in one rather than in the checkout.
    pub fn worktree_name(&self) -> Option<String> {
        self.worktree.then(|| std::path::Path::new(&self.directory).file_name().map_or_else(|| self.directory.clone(), |n| n.to_string_lossy().into_owned()))
    }

    /// Its title as shown beside its ticket's key: without the "KEY: " a ticket's session is
    /// titled with.
    pub fn short_title(&self) -> &str {
        self.ticket().and_then(|k| self.title.strip_prefix(k)).and_then(|t| t.strip_prefix(": ")).unwrap_or(&self.title)
    }

    /// The full title for `short` (`short_title`'s inverse): a session titled with its ticket's
    /// key keeps it in front, so OpenCode's lists and Connect existing still find it by the ticket.
    pub fn titled(&self, short: &str) -> String {
        match self.ticket() {
            Some(key) if self.short_title().len() != self.title.len() => format!("{key}: {short}"),
            _ => short.to_owned(),
        }
    }
}

/// A commit an agent in one of Junction's sessions suggested (`commits.rs`).
#[derive(Clone, Debug, PartialEq)]
pub struct CommitSuggestion {
    /// The store's row id; 0 until stored.
    pub id: i64,
    /// The recorded (root) session it belongs to, though a subagent may have suggested it.
    pub session: String,
    /// The folder it's in: the session's checkout or worktree.
    pub directory: String,
    pub message: String,
    /// Relative to `directory`, the ones with changes when it was suggested.
    pub files: Vec<String>,
    /// `git::fingerprint` of their diff then.
    pub fingerprint: String,
    /// Unix seconds.
    pub created_at: i64,
    pub state: CommitState,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommitState {
    Pending,
    /// Committed from Junction, as this short hash.
    Committed(String),
    Dismissed,
    /// The agent took it back (`retract_suggestion`).
    Retracted,
}

/// A pull request an agent in one of Junction's sessions suggested (`pr_suggest.rs`): one to
/// open, or an open one (`number`) to update.
#[derive(Clone, Debug, PartialEq)]
pub struct PrSuggestion {
    /// The store's row id; 0 until stored.
    pub id: i64,
    /// The recorded (root) session it belongs to.
    pub session: String,
    /// The folder it's in: the session's checkout or worktree.
    pub directory: String,
    pub title: String,
    pub body: String,
    /// The branch to merge into; empty for the repository's default.
    pub base: String,
    /// The open pull request to update instead of opening one.
    pub number: Option<u64>,
    /// Unix seconds.
    pub created_at: i64,
    pub state: PrState,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrState {
    Pending,
    /// Opened or updated from Junction, at this URL.
    Opened(String),
    Dismissed,
    /// A newer suggestion from the same session took its place.
    Replaced,
    /// The agent took it back (`retract_suggestion`).
    Retracted,
}

/// Something on a ticket waiting for me.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Need<'a> {
    Pr(&'a PullRequest, Reason),
    Session(&'a Session),
}

impl Need<'_> {
    /// For ordering Needs me: when it last changed.
    fn updated(&self) -> &str {
        match self {
            Need::Pr(pr, _) => &pr.updated,
            Need::Session(s) => &s.last_activity,
        }
    }
}

/// The keys of the tickets with a card (or row) on the board.
pub fn on_board<'a>(columns: &[(Column, Vec<Card<'a>>)]) -> HashSet<&'a str> {
    columns.iter().flat_map(|(_, cards)| cards.iter().map(|c| c.ticket.key.as_str())).collect()
}

/// The widget's sessions, each list latest activity first.
#[derive(Debug, Default)]
pub struct WidgetSessions<'a> {
    /// Ticket sessions left with nowhere else to show. A ticket's session shows on its card, so
    /// it's here only while its ticket has none (`on_board`: it went done before today, or isn't
    /// mine any more, or is someone else's) and it's running or waiting on me.
    pub linked: Vec<&'a Session>,
    /// Sessions on no ticket.
    pub standalone: Vec<&'a Session>,
    /// Master's, all of them, on a ticket or not: the Master section.
    pub master: Vec<&'a Session>,
    /// Each automation's latest run: the Automations section.
    pub automations: Vec<&'a Session>,
}

/// The widget's sessions: the user's own (`linked` and `standalone`) and Master's.
pub fn widget_sessions<'a>(sessions: &'a [Session], on_board: &HashSet<&str>) -> WidgetSessions<'a> {
    let shown = |s: &Session| match s.ticket_key.as_deref() {
        Some(k) => !on_board.contains(k) && (s.needs_me() || s.state == SessionState::Running),
        None => true,
    };
    let mut all: Vec<&Session> = sessions.iter().collect();
    all.sort_by(|a, b| b.last_activity.cmp(&a.last_activity));
    let (runs, all): (Vec<&Session>, Vec<&Session>) = all.into_iter().partition(|s| s.automation);
    // A run is titled after its automation: the newest of each.
    let mut automations: Vec<&Session> = Vec::new();
    for r in runs {
        if !automations.iter().any(|a| a.title == r.title) {
            automations.push(r);
        }
    }
    let (master, own): (Vec<&Session>, Vec<&Session>) = all.into_iter().partition(|s| s.by_master);
    let (linked, standalone) = own.into_iter().filter(|s| shown(s)).partition(|s| s.ticket_key.is_some());
    WidgetSessions { linked, standalone, master, automations }
}

/// A calendar event today.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CalEvent {
    pub id: String,
    pub title: String,
    /// Unix seconds. All-day events span local midnight to midnight.
    pub start: i64,
    pub end: i64,
    pub all_day: bool,
    /// Meet, Zoom or Teams link.
    pub join_url: Option<String>,
    /// The event in Google Calendar.
    pub url: String,
    /// I declined it.
    pub declined: bool,
}

/// How far ahead the next meeting shows its countdown.
pub const MEETING_LEAD_SECS: i64 = 15 * 60;

/// The meeting the countdown is about: the one on now, else the next one starting within
/// `MEETING_LEAD_SECS`. Skips all-day and declined events, and ones dismissed (by id).
pub fn next_event<'a>(events: &'a [CalEvent], now: i64, dismissed: &HashSet<String>) -> Option<&'a CalEvent> {
    events
        .iter()
        .filter(|e| !e.all_day && !e.declined && e.end > now && !dismissed.contains(&e.id))
        .min_by_key(|e| (e.start, e.end))
        .filter(|e| e.start - now <= MEETING_LEAD_SECS)
}

/// "in 12m", "in 1h 5m", "now · 20m left".
pub fn countdown(e: &CalEvent, now: i64) -> String {
    let fmt = |secs: i64| {
        let mins = (secs + 59) / 60;
        if mins >= 60 { format!("{}h {}m", mins / 60, mins % 60) } else { format!("{mins}m") }
    };
    if e.start <= now { format!("now · {} left", fmt(e.end - now)) } else { format!("in {}", fmt(e.start - now)) }
}

/// A GitHub pull request I authored, reviewed or was asked to review.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PullRequest {
    /// `owner/repo#123`, unique across repos.
    pub id: String,
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub url: String,
    pub branch: String,
    pub author: String,
    /// I opened it.
    pub mine: bool,
    pub draft: bool,
    pub merged: bool,
    /// GitHub's review decision. Approved only means the base branch's rule is met, which on a
    /// branch without one is any approval: `approvals` against `required_approvals` is the count.
    pub review: Review,
    /// The branch it merges into.
    #[serde(default)]
    pub base: String,
    /// Approving reviewers (each reviewer's latest review).
    #[serde(default)]
    pub approvals: u32,
    /// Approvals the repo's rules require: the base branch's, or the default branch's when the
    /// base has no review rule (a feature env branch). 0 when unknown.
    #[serde(default)]
    pub required_approvals: u32,
    pub ci: Ci,
    /// The failing checks' names (workflows, apps, statuses), when the checks were fetched in
    /// full: my open pull requests only.
    #[serde(default)]
    pub failing_checks: Vec<String>,
    /// The head commit's SHA: a new push changes it, a re-run doesn't.
    #[serde(default)]
    pub head: String,
    pub conflicts: bool,
    /// CodeRabbit's check conclusion (`SUCCESS`, `NEUTRAL`, ...) when it ran.
    pub coderabbit: Option<String>,
    /// I'm a requested reviewer.
    pub review_requested: bool,
    /// Ticket keys from the title and branch.
    pub ticket_keys: Vec<String>,
    /// RFC 3339.
    pub updated: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Review {
    Approved,
    ChangesRequested,
    Required,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Ci {
    Passing,
    Failing,
    Pending,
    None,
}

/// Why a pull request is in Needs me.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    ReviewRequested,
    CiFailing,
    ChangesRequested,
    Conflicts,
}

impl Reason {
    pub fn label(self) -> &'static str {
        match self {
            Reason::ReviewRequested => "Review requested",
            Reason::CiFailing => "CI failing",
            Reason::ChangesRequested => "Changes requested",
            Reason::Conflicts => "Merge conflicts",
        }
    }
}

/// Reasons a pull request needs me; empty when it doesn't.
pub fn needs_me(pr: &PullRequest) -> Vec<Reason> {
    let mut r = Vec::new();
    if pr.merged {
        return r;
    }
    if pr.review_requested && !pr.mine {
        r.push(Reason::ReviewRequested);
    }
    if pr.mine && pr.ci == Ci::Failing {
        r.push(Reason::CiFailing);
    }
    if pr.mine && pr.review == Review::ChangesRequested {
        r.push(Reason::ChangesRequested);
    }
    if pr.mine && pr.conflicts {
        r.push(Reason::Conflicts);
    }
    r
}

/// The repo whose `feature/<name>` branches deploy feature envs.
pub(crate) const FEATURE_ENV_REPO: &str = "enroly/cas-shield";

/// The feature env a pull request's branch deploys to: cas-shield's
/// `.github/scripts/feature-env-name.js` for `feature/` branches. Kept once merged, so the
/// ticket still says where it was tested.
pub fn feature_env(pr: &PullRequest) -> Option<String> {
    if pr.repo != FEATURE_ENV_REPO {
        return None;
    }
    let rest = pr.branch.strip_prefix("feature/")?;
    let env = rest.strip_prefix("seed/").unwrap_or(rest).replace('/', "-").to_ascii_lowercase();
    (!env.is_empty()).then_some(env)
}

/// A feature env's admin site: cas-shield's infra-cdk swaps `dev` for the env in `dev-admin.cas-staff.net`.
pub fn feature_env_url(env: &str) -> String {
    format!("https://{env}-admin.cas-staff.net")
}

/// Distinct feature envs of `prs`, in order.
pub fn feature_envs<'a>(prs: impl IntoIterator<Item = &'a PullRequest>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for env in prs.into_iter().filter_map(feature_env) {
        if !out.contains(&env) {
            out.push(env);
        }
    }
    out
}

/// `<PROJECT>-123` keys in `text`, case-insensitive, upper-cased, deduplicated, in order.
pub fn ticket_keys(text: &str, project: &str) -> Vec<String> {
    let prefix = format!("{}-", project.to_ascii_lowercase());
    let upper = project.to_ascii_uppercase();
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut out: Vec<String> = Vec::new();
    let mut from = 0;
    if project.is_empty() {
        return out;
    }
    while let Some(i) = lower[from..].find(&prefix).map(|i| i + from) {
        let start_ok = i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
        let digits = bytes[i + prefix.len()..].iter().take_while(|b| b.is_ascii_digit()).count();
        let end = i + prefix.len() + digits;
        let end_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if start_ok && digits > 0 && end_ok {
            let key = format!("{upper}-{}", &lower[i + prefix.len()..end]);
            if !out.contains(&key) {
                out.push(key);
            }
        }
        from = i + prefix.len();
    }
    out
}

/// One card on the board: a Jira ticket with the pull requests that name it. Pull requests only
/// ever show through their ticket; ones that name no ticket on the board don't show.
#[derive(Debug)]
pub struct Card<'a> {
    pub ticket: &'a Ticket,
    /// Most recently updated first.
    pub prs: Vec<&'a PullRequest>,
    /// Sessions linked to this ticket, most recently active first.
    pub sessions: Vec<&'a Session>,
    /// Why this ticket is in Needs me, most recent first.
    pub needs: Vec<Need<'a>>,
}

impl<'a> Card<'a> {
    /// The pull requests as a card or row lists them: ones that need me first (so they're never
    /// behind "+N more"), then newest.
    pub fn prs_shown(&self) -> Vec<&'a PullRequest> {
        let mut prs = self.prs.clone();
        prs.sort_by_key(|pr| !self.needs.iter().any(|n| matches!(n, Need::Pr(p, _) if p.id == pr.id)));
        prs
    }

    /// Active sessions: ones that need me first, then running. Idle ones only show in the detail.
    pub fn sessions_shown(&self) -> Vec<&'a Session> {
        let mut sessions: Vec<&Session> = self.sessions.iter().copied().filter(|s| s.state != SessionState::Idle).collect();
        sessions.sort_by_key(|s| !s.needs_me());
        sessions
    }

    /// "In Progress", or "In Progress · Priya Shah" on someone else's ticket.
    pub fn about(&self) -> String {
        let t = self.ticket;
        if t.mine { t.status.clone() } else { format!("{} · {}", t.status, t.assignee.as_deref().unwrap_or("Unassigned")) }
    }
}

/// Every column's cards, in display order. A ticket with a pull request that needs me moves to
/// Needs me and goes back to its status column once nothing does. Other people's tickets show
/// only in Needs me, since something on them is waiting for me.
pub fn board<'a>(
    tickets: &'a [Ticket],
    prs: &'a [PullRequest],
    sessions: &'a [Session],
    columns: &StatusColumns,
) -> Vec<(Column, Vec<Card<'a>>)> {
    // Each ticket's pull requests and sessions, newest first, looked up by key: the view builds
    // the board every frame.
    let mut by_recent: Vec<&PullRequest> = prs.iter().collect();
    by_recent.sort_by(|a, b| b.updated.cmp(&a.updated));
    let mut prs_of: HashMap<&str, Vec<&PullRequest>> = HashMap::new();
    for pr in by_recent {
        for key in &pr.ticket_keys {
            prs_of.entry(key.as_str()).or_default().push(pr);
        }
    }
    let mut sessions_recent: Vec<&Session> = sessions.iter().collect();
    sessions_recent.sort_by(|a, b| b.last_activity.cmp(&a.last_activity));
    let mut sessions_of: HashMap<&str, Vec<&Session>> = HashMap::new();
    for s in sessions_recent {
        if let Some(key) = s.ticket_key.as_deref() {
            sessions_of.entry(key).or_default().push(s);
        }
    }
    let card = |t: &'a Ticket| {
        let prs = prs_of.get(t.key.as_str()).cloned().unwrap_or_default();
        let sessions = sessions_of.get(t.key.as_str()).cloned().unwrap_or_default();
        let mut needs: Vec<Need> = prs.iter().flat_map(|pr| needs_me(pr).into_iter().map(move |r| Need::Pr(pr, r))).collect();
        needs.extend(sessions.iter().filter(|s| s.needs_me()).map(|s| Need::Session(s)));
        needs.sort_by(|a, b| b.updated().cmp(a.updated()));
        Card { ticket: t, prs, sessions, needs }
    };

    // A ticket that needs me goes in Needs me and nowhere else.
    let (mut needs_me_cards, rest): (Vec<Card>, Vec<Card>) = tickets.iter().map(card).partition(|c| !c.needs.is_empty());
    // Most recent activity on the pull request that needs me first.
    needs_me_cards.sort_by(|a, b| b.needs[0].updated().cmp(a.needs[0].updated()));
    let mut rest: HashMap<&str, Card> = rest.into_iter().map(|c| (c.ticket.key.as_str(), c)).collect();
    let mut out = vec![(Column::NeedsMe, needs_me_cards)];
    for &col in &Column::ALL[1..] {
        let cards = tickets_in(tickets, col, columns).into_iter().filter(|t| t.mine).filter_map(|t| rest.remove(t.key.as_str())).collect();
        out.push((col, cards));
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Column {
    NeedsMe,
    Todo,
    Doing,
    Waiting,
    Release,
}

impl Column {
    pub const ALL: [Column; 5] = [Column::NeedsMe, Column::Todo, Column::Doing, Column::Waiting, Column::Release];

    pub fn title(self) -> &'static str {
        match self {
            Column::NeedsMe => "Needs me",
            Column::Todo => "Todo",
            Column::Doing => "Doing",
            Column::Waiting => "Waiting",
            Column::Release => "Release",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Column::NeedsMe => "col-needs-me",
            Column::Todo => "col-todo",
            Column::Doing => "col-doing",
            Column::Waiting => "col-waiting",
            Column::Release => "col-release",
        }
    }
}

/// Where a ticket sits. Statuses are matched by name first (case-insensitive), then by Jira's
/// status category so a new workflow status still lands somewhere sensible.
pub fn column_for(t: &Ticket, columns: &StatusColumns) -> Column {
    column_for_status(&t.status, &t.status_category, columns)
}

/// A status's column: the user's override, else Enroly's default, else by category.
pub fn column_for_status(status: &str, category: &str, columns: &StatusColumns) -> Column {
    let status = status.to_ascii_lowercase();
    if let Some(&col) = columns.get(&status) {
        return col;
    }
    if let Some(&(_, col)) = DEFAULT_COLUMNS.iter().find(|(s, _)| *s == status) {
        return col;
    }
    match category {
        "To Do" => Column::Todo,
        "Done" => Column::Release,
        _ => Column::Doing,
    }
}

/// A user's status overrides: lower-case status name to column (`Settings::columns`).
pub type StatusColumns = std::collections::BTreeMap<String, Column>;

/// Enroly's workflow statuses. Anything else goes by its category: To Do to Todo, Done to
/// Release, the rest to Doing.
pub const DEFAULT_COLUMNS: &[(&str, Column)] = &[
    ("to do", Column::Todo),
    ("backlog", Column::Todo),
    ("idea", Column::Todo),
    ("selected for development", Column::Todo),
    ("in progress", Column::Doing),
    ("awaiting discovery", Column::Todo),
    ("awaiting prioritisation", Column::Todo),
    ("code review", Column::Waiting),
    ("awaiting testing", Column::Waiting),
    ("testing", Column::Waiting),
    ("awaiting release", Column::Release),
];

/// The columns a status can map to (Needs me is decided by what needs me, not by status).
pub const STATUS_COLUMNS: [Column; 4] = [Column::Todo, Column::Doing, Column::Waiting, Column::Release];

/// Done tickets only reach the store when they moved to Done today (the JQL filters the rest);
/// they show dimmed in Release.
pub fn is_done(t: &Ticket) -> bool {
    t.status_category == "Done"
}

/// Tickets for a column, in display order: blocked first, then most recently updated, done last.
pub fn tickets_in<'a>(tickets: &'a [Ticket], col: Column, columns: &StatusColumns) -> Vec<&'a Ticket> {
    let mut v: Vec<&Ticket> = tickets.iter().filter(|t| column_for(t, columns) == col).collect();
    v.sort_by(|a, b| {
        (is_done(a), !a.flagged)
            .cmp(&(is_done(b), !b.flagged))
            .then_with(|| b.updated.cmp(&a.updated))
    });
    v
}

#[cfg(test)]
pub fn ticket(key: &str, status: &str, category: &str) -> Ticket {
    Ticket {
        key: key.into(),
        summary: format!("Summary for {key}"),
        status: status.into(),
        status_category: category.into(),
        issue_type: Some("Story".into()),
        priority: Some("Medium".into()),
        flagged: false,
        updated: Some("2026-11-27T10:00:00+00:00".into()),
        url: format!("https://enroly.atlassian.net/browse/{key}"),
        assignee: Some("Oliver Bryan".into()),
        mine: true,
        description: None,
    }
}

#[cfg(test)]
pub fn pr(number: u64, title: &str) -> PullRequest {
    PullRequest {
        id: format!("enroly/cas-shield#{number}"),
        repo: "enroly/cas-shield".into(),
        number,
        title: title.into(),
        url: format!("https://github.com/enroly/cas-shield/pull/{number}"),
        branch: "feature/oliver1".into(),
        author: "enroly-oliverbryan".into(),
        mine: true,
        draft: false,
        merged: false,
        review: Review::Required,
        base: "master".into(),
        approvals: 0,
        required_approvals: 2,
        ci: Ci::Passing,
        failing_checks: Vec::new(),
        head: String::new(),
        conflicts: false,
        coderabbit: None,
        review_requested: false,
        ticket_keys: ticket_keys(title, "ENROLY"),
        updated: "2026-11-27T10:00:00Z".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_known_statuses() {
        let cases = [
            ("To Do", "To Do", Column::Todo),
            ("Awaiting discovery", "To Do", Column::Todo),
            ("Awaiting Prioritisation", "In Progress", Column::Todo),
            ("In Progress", "In Progress", Column::Doing),
            ("Code Review", "In Progress", Column::Waiting),
            ("Awaiting Testing", "In Progress", Column::Waiting),
            ("Testing", "In Progress", Column::Waiting),
            ("Awaiting Release", "In Progress", Column::Release),
            ("Released", "Done", Column::Release),
        ];
        for (status, cat, col) in cases {
            assert_eq!(column_for(&ticket("ENROLY-1", status, cat), &StatusColumns::new()), col, "{status}");
        }
    }

    #[test]
    fn unknown_statuses_fall_back_to_category() {
        assert_eq!(column_for(&ticket("ENROLY-1", "Blocked by vendor", "In Progress"), &StatusColumns::new()), Column::Doing);
        assert_eq!(column_for(&ticket("ENROLY-1", "Parked", "To Do"), &StatusColumns::new()), Column::Todo);
        assert_eq!(column_for(&ticket("ENROLY-1", "Epic Complete", "Done"), &StatusColumns::new()), Column::Release);
    }

    fn ev(id: &str, start: i64, end: i64) -> CalEvent {
        CalEvent {
            id: id.into(),
            title: id.into(),
            start,
            end,
            all_day: false,
            join_url: None,
            url: String::new(),
            declined: false,
        }
    }

    #[test]
    fn next_event_skips_past_all_day_and_declined() {
        let mut all_day = ev("all-day", 0, 86_400);
        all_day.all_day = true;
        let mut declined = ev("declined", 1_000, 2_000);
        declined.declined = true;
        let events = [ev("past", 100, 500), all_day, declined, ev("later", 3_000, 4_000), ev("soon", 1_500, 2_500)];
        let none = Default::default();
        assert_eq!(next_event(&events, 1_000, &none).unwrap().id, "soon");
        assert_eq!(next_event(&events, 2_000, &none).unwrap().id, "soon", "on now");
        assert_eq!(next_event(&events, 2_600, &none).unwrap().id, "later");
        assert!(next_event(&events, 5_000, &none).is_none());
    }

    #[test]
    fn next_event_waits_until_fifteen_minutes_before() {
        let events = [ev("later", 10_000, 11_000)];
        let none = Default::default();
        assert!(next_event(&events, 10_000 - MEETING_LEAD_SECS - 1, &none).is_none());
        assert_eq!(next_event(&events, 10_000 - MEETING_LEAD_SECS, &none).unwrap().id, "later");
    }

    #[test]
    fn a_dismissed_meeting_gives_way_to_the_next() {
        let events = [ev("now", 1_000, 2_000), ev("next", 2_000, 3_000)];
        let dismissed = ["now".to_owned()].into_iter().collect();
        assert_eq!(next_event(&events, 1_500, &dismissed).unwrap().id, "next");
    }

    #[test]
    fn countdown_text() {
        let e = ev("x", 10_000, 13_600);
        assert_eq!(countdown(&e, 10_000 - 720), "in 12m");
        assert_eq!(countdown(&e, 10_000 - 3_900), "in 1h 5m");
        assert_eq!(countdown(&e, 10_000 - 30), "in 1m");
        assert_eq!(countdown(&e, 12_400), "now · 20m left");
    }

    #[test]
    fn overrides_win_over_defaults() {
        let mut columns = StatusColumns::new();
        columns.insert("code review".into(), Column::Doing);
        columns.insert("parked".into(), Column::Waiting);
        assert_eq!(column_for(&ticket("ENROLY-1", "Code Review", "In Progress"), &columns), Column::Doing);
        assert_eq!(column_for(&ticket("ENROLY-1", "Parked", "To Do"), &columns), Column::Waiting);
        assert_eq!(column_for(&ticket("ENROLY-1", "Awaiting Testing", "In Progress"), &columns), Column::Waiting);
    }

    #[test]
    fn ticket_keys_follow_the_project() {
        assert_eq!(ticket_keys("ABC-1 and enroly-2, abc-3", "ABC"), ["ABC-1", "ABC-3"]);
        assert!(ticket_keys("X_ABC-1", "ABC").is_empty());
        assert!(ticket_keys("ABC-1", "").is_empty());
    }

    #[test]
    fn finds_ticket_keys() {
        assert_eq!(ticket_keys("ENROLY-6248: email cadence", "ENROLY"), ["ENROLY-6248"]);
        assert_eq!(ticket_keys("feature/enroly-6781-tags", "ENROLY"), ["ENROLY-6781"]);
        assert_eq!(ticket_keys("Enroly-1 and enroly-1, ENROLY-22", "ENROLY"), ["ENROLY-1", "ENROLY-22"]);
        assert!(ticket_keys("XENROLY-1 enroly- ENROLY-12a BUG-3219", "ENROLY").is_empty());
    }

    #[test]
    fn feature_envs_from_branches() {
        let with = |branch: &str| {
            let mut p = pr(1, "x");
            p.branch = branch.into();
            p
        };
        assert_eq!(feature_env(&with("feature/oliver4")).as_deref(), Some("oliver4"));
        assert_eq!(feature_env(&with("feature/seed/Bag-End")).as_deref(), Some("bag-end"));
        assert_eq!(feature_env(&with("feature/a/b")).as_deref(), Some("a-b"));
        assert_eq!(feature_env(&with("fix/BUG-3219-x")), None);
        assert_eq!(feature_env(&with("feature/")), None);
        let mut merged = with("feature/oliver4");
        merged.merged = true;
        assert_eq!(feature_env(&merged).as_deref(), Some("oliver4"), "merged pull requests keep their env");
        let mut other_repo = with("feature/oliver4");
        other_repo.repo = "enroly/email-generator".into();
        assert_eq!(feature_env(&other_repo), None);
        assert_eq!(feature_env_url("oliver4"), "https://oliver4-admin.cas-staff.net");
        let prs = [with("feature/oliver4"), with("feature/oliver4"), with("feature/oliver3"), with("chore/x")];
        assert_eq!(feature_envs(&prs), ["oliver4", "oliver3"]);
    }

    #[test]
    fn needs_me_reasons() {
        let mut p = pr(1, "x");
        assert!(needs_me(&p).is_empty());
        p.ci = Ci::Failing;
        p.review = Review::ChangesRequested;
        p.conflicts = true;
        assert_eq!(needs_me(&p), [Reason::CiFailing, Reason::ChangesRequested, Reason::Conflicts]);
        p.merged = true;
        assert!(needs_me(&p).is_empty());

        let mut theirs = pr(2, "y");
        theirs.mine = false;
        theirs.ci = Ci::Failing;
        theirs.conflicts = true;
        assert!(needs_me(&theirs).is_empty(), "other people's CI and conflicts aren't mine to fix");
        theirs.review_requested = true;
        assert_eq!(needs_me(&theirs), [Reason::ReviewRequested]);
    }

    #[test]
    fn board_is_tickets_only_and_needs_me_moves_them() {
        let tickets = [ticket("ENROLY-1", "In Progress", "In Progress"), ticket("ENROLY-2", "Code Review", "In Progress")];
        let linked = pr(10, "ENROLY-1 do the thing");
        let mut failing = pr(11, "ENROLY-2 follow-up");
        failing.ci = Ci::Failing;
        let lone = pr(12, "chore: bump deps");
        let mut lone_failing = pr(13, "spike");
        lone_failing.ci = Ci::Failing;
        let prs = [linked, failing, lone, lone_failing];
        let b = board(&tickets, &prs, &[], &StatusColumns::new());
        let keys = |col: Column| -> Vec<&str> {
            b.iter().find(|(c, _)| *c == col).unwrap().1.iter().map(|c| c.ticket.key.as_str()).collect()
        };
        assert_eq!(keys(Column::NeedsMe), ["ENROLY-2"], "orphan PRs that need me don't show");
        assert_eq!(keys(Column::Doing), ["ENROLY-1"]);
        assert!(keys(Column::Waiting).is_empty(), "ENROLY-2 left its status column for Needs me");
        let needs = &b[0].1[0].needs;
        assert_eq!(needs.len(), 1);
        assert!(matches!(needs[0], Need::Pr(p, Reason::CiFailing) if p.number == 11));
        let doing = &b.iter().find(|(c, _)| *c == Column::Doing).unwrap().1[0];
        assert_eq!(doing.prs.len(), 1);
    }

    #[test]
    fn others_tickets_show_only_when_they_need_me() {
        let mut theirs = ticket("ENROLY-3", "In Progress", "In Progress");
        theirs.mine = false;
        let mut waiting_on_me = ticket("ENROLY-4", "Code Review", "In Progress");
        waiting_on_me.mine = false;
        let tickets = [ticket("ENROLY-1", "In Progress", "In Progress"), theirs, waiting_on_me];
        let mut review = pr(20, "ENROLY-4 their change");
        review.mine = false;
        review.review_requested = true;
        let prs = [review];
        let keys = |col: Column| -> Vec<String> {
            let b = board(&tickets, &prs, &[], &StatusColumns::new());
            b.into_iter().find(|(c, _)| *c == col).unwrap().1.iter().map(|c| c.ticket.key.clone()).collect()
        };
        assert_eq!(keys(Column::Doing), ["ENROLY-1"]);
        assert_eq!(keys(Column::NeedsMe), ["ENROLY-4"]);
    }

    pub fn session(id: &str, state: SessionState, key: Option<&str>) -> Session {
        Session {
            id: id.into(),
            title: id.into(),
            provider: OPENCODE.into(),
            project: "cas-shield".into(),
            worktree: None,
            state,
            automation: false,
            ticket_key: key.map(String::from),
            last_activity: "2026-11-27T10:00:00Z".into(),
            run_secs: None,
            ports: Vec::new(),
            by_master: false,
        }
    }

    #[test]
    fn sessions_attach_to_tickets_and_waiting_ones_need_me() {
        let tickets = [ticket("ENROLY-1", "In Progress", "In Progress"), ticket("ENROLY-2", "In Progress", "In Progress")];
        let sessions = [
            session("waiting", SessionState::WaitingInput, Some("ENROLY-1")),
            session("running", SessionState::Running, Some("ENROLY-2")),
            session("orphan", SessionState::Failed, None),
            session("elsewhere", SessionState::Finished, Some("ENROLY-999")),
            session("quiet", SessionState::Idle, None),
        ];
        let b = board(&tickets, &[], &sessions, &StatusColumns::new());
        let keys = |col: Column| -> Vec<&str> {
            b.iter().find(|(c, _)| *c == col).unwrap().1.iter().map(|c| c.ticket.key.as_str()).collect()
        };
        assert_eq!(keys(Column::NeedsMe), ["ENROLY-1"]);
        assert_eq!(keys(Column::Doing), ["ENROLY-2"]);
        let doing = &b.iter().find(|(c, _)| *c == Column::Doing).unwrap().1[0];
        assert_eq!(doing.sessions.len(), 1);
        assert!(doing.needs.is_empty(), "a running session doesn't need me");
    }

    fn widget_ids(sessions: &[Session], tickets: &[Ticket]) -> (Vec<String>, Vec<String>) {
        let b = board(tickets, &[], sessions, &StatusColumns::new());
        let w = widget_sessions(sessions, &on_board(&b));
        let ids = |v: &[&Session]| v.iter().map(|s| s.id.clone()).collect::<Vec<_>>();
        (ids(&w.linked), ids(&w.standalone))
    }

    #[test]
    fn masters_sessions_have_their_own_section_and_need_me_only_for_a_permission() {
        let master = |id: &str, state, key| Session { by_master: true, ..session(id, state, key) };
        let sessions = [
            master("m-done", SessionState::Finished, Some("ENROLY-1")),
            master("m-asks", SessionState::WaitingInput, None),
            master("m-perm", SessionState::WaitingApproval, Some("ENROLY-2")),
            session("mine", SessionState::Idle, None),
        ];
        let tickets = [ticket("ENROLY-1", "In Progress", "In Progress"), ticket("ENROLY-2", "In Progress", "In Progress")];
        let b = board(&tickets, &[], &sessions, &StatusColumns::new());
        let w = widget_sessions(&sessions, &on_board(&b));
        let ids = |v: &[&Session]| v.iter().map(|s| s.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&w.master), ["m-done", "m-asks", "m-perm"], "all of them, on a ticket or not");
        assert_eq!(ids(&w.standalone), ["mine"]);
        let keys = |col: Column| -> Vec<&str> { b.iter().find(|(c, _)| *c == col).unwrap().1.iter().map(|c| c.ticket.key.as_str()).collect() };
        assert_eq!(keys(Column::NeedsMe), ["ENROLY-2"], "Master hears of a finished run; a permission is the user's");
        assert_eq!(keys(Column::Doing), ["ENROLY-1"], "still on its card");
    }

    #[test]
    fn automations_runs_show_the_newest_of_each_and_a_finished_one_needs_nobody() {
        let run = |id: &str, title: &str, state, at: &str| Session { automation: true, title: title.into(), last_activity: at.into(), ..session(id, state, None) };
        let sessions = [
            run("a1", "Triage", SessionState::Finished, "2026-11-28T09:00:00Z"),
            run("a2", "Triage", SessionState::Running, "2026-11-28T11:00:00Z"),
            run("b1", "Digest", SessionState::Failed, "2026-11-28T10:00:00Z"),
            session("mine", SessionState::Idle, None),
        ];
        let w = widget_sessions(&sessions, &HashSet::new());
        let ids = |v: &[&Session]| v.iter().map(|s| s.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&w.automations), ["a2", "b1"], "the newest run of each automation");
        assert_eq!(ids(&w.standalone), ["mine"], "runs aren't standalone sessions");
        assert!(!sessions[0].needs_me() && sessions[2].needs_me(), "a finished run needs nobody; a failed one needs me");
    }

    #[test]
    fn widget_lists_standalone_sessions_and_leaves_ticket_ones_to_their_cards() {
        let mut later = session("later", SessionState::Idle, None);
        later.last_activity = "2026-11-28T10:00:00Z".into();
        let sessions = [
            session("linked", SessionState::Running, Some("ENROLY-1")),
            session("asking", SessionState::WaitingApproval, Some("ENROLY-2")),
            session("quiet", SessionState::Idle, None),
            later,
            session("orphan", SessionState::Failed, None),
        ];
        let tickets = [ticket("ENROLY-1", "In Progress", "In Progress"), ticket("ENROLY-2", "In Progress", "In Progress")];
        let (linked, standalone) = widget_ids(&sessions, &tickets);
        assert!(linked.is_empty(), "a ticket on the board shows its sessions on its card");
        assert_eq!(standalone, ["later", "quiet", "orphan"], "every standalone session, latest first");
    }

    #[test]
    fn widget_leaves_released_tickets_sessions_to_their_dimmed_cards() {
        let sessions = [session("asking", SessionState::WaitingApproval, Some("ENROLY-1"))];
        let tickets = [ticket("ENROLY-1", "Released", "Done")];
        assert!(widget_ids(&sessions, &tickets).0.is_empty());
    }

    #[test]
    fn widget_keeps_active_sessions_of_tickets_off_the_board() {
        let mut theirs = ticket("ENROLY-3", "In Progress", "In Progress");
        theirs.mine = false;
        let sessions = [
            session("gone", SessionState::Idle, Some("ENROLY-9")),
            session("busy", SessionState::Running, Some("ENROLY-9")),
            session("asking", SessionState::WaitingInput, Some("ENROLY-9")),
            session("theirs", SessionState::Running, Some("ENROLY-3")),
            session("open", SessionState::Running, Some("ENROLY-2")),
        ];
        let tickets = [ticket("ENROLY-2", "In Progress", "In Progress"), theirs];
        let (linked, _) = widget_ids(&sessions, &tickets);
        assert_eq!(linked, ["busy", "asking", "theirs"]);
    }

    #[test]
    fn orders_blocked_first_and_done_last() {
        let mut flagged = ticket("ENROLY-2", "Awaiting Release", "In Progress");
        flagged.flagged = true;
        flagged.updated = Some("2026-11-01T00:00:00+00:00".into());
        let done = ticket("ENROLY-3", "Released", "Done");
        let plain = ticket("ENROLY-1", "Awaiting Release", "In Progress");
        let all = [done, plain, flagged];
        let keys: Vec<_> = tickets_in(&all, Column::Release, &StatusColumns::new()).iter().map(|t| t.key.as_str()).collect();
        assert_eq!(keys, ["ENROLY-2", "ENROLY-1", "ENROLY-3"]);
    }
}
