// `login.rs` calls ServiceManagement and allows it there; nothing else may.
#![deny(unsafe_code)]

mod agent;
mod agent_live;
mod chat;
mod chat_features;
mod commits;
mod composer;
mod editor;
mod fonts;
mod history;
mod login;
mod model;
mod notifications;
mod quick_note;
mod settings;
mod setup;
mod sources;
mod store;
mod sync;
mod theme;
mod usage;
mod view;

use rune::{App, AppHandle, AppSpec, Chrome, KeyEvent, MenuItem, Shortcut, ShortcutError, ShortcutId, Tx, WindowOptions, WindowSpec};
use rune_kit::shell::{self, PaneState};

use crate::model::{CalEvent, Note, PullRequest, Ticket};
use crate::quick_note::QuickNote;
use crate::settings::Settings;
use crate::setup::Form;
use crate::sync::{Command, Event, Source};

#[derive(Default)]
pub struct SourceStatus {
    pub syncing: bool,
    /// Jira only: the browser sign-in is in progress.
    pub signing_in: bool,
    /// Jira only: there's no stored session.
    pub needs_sign_in: bool,
    /// Unix seconds of the last successful sync.
    pub last_ok: Option<i64>,
    pub error: Option<String>,
}

pub struct State {
    pub tickets: Vec<Ticket>,
    pub prs: Vec<PullRequest>,
    /// A ticket key or a pull request id.
    pub selected: Option<String>,
    pub inspector: PaneState,
    /// Show tickets assigned to other people (ones my pull requests name) in the status columns.
    pub show_others: bool,
    /// The list layout's folded sections. Release starts folded: it's what's already done.
    pub folded: Vec<model::Column>,
    pub jira: SourceStatus,
    pub github: SourceStatus,
    pub notes: Vec<Note>,
    /// Today's calendar events, by start.
    pub events: Vec<CalEvent>,
    pub calendar: SourceStatus,
    /// What the last OpenCode probe found. None until one answered (or while checking again).
    pub opencode: Option<sources::opencode::Status>,
    /// OpenCode sessions started from tickets, and the Start agent dialog.
    pub agents: agent::Agents,
    /// The Claude Code and Codex plan limits, and the toolbar's popover of them.
    pub usage: usage::Usage,
    /// Unix seconds, refreshed every minute in `poll` for the countdown (fixed in scenes).
    pub now: i64,
    /// Notes on top, today's calendar below.
    pub sidebar: PaneState,
    pub settings: Settings,
    /// Settings shows instead of the board (setup always does until `Settings::ready`).
    pub settings_open: bool,
    pub form: Form,
    /// The quick note panel, which owns the global shortcut, and that shortcut's registration.
    note: Option<AppHandle<QuickNote>>,
    hotkey: Option<ShortcutId>,
    /// AppKit restores the window frame from the last run once this is set (`rune_mac`).
    framed: bool,
    /// The UI's own connection, for notes and settings. None in headless runs and tests.
    db: Option<store::Store>,
    link: Option<sync::Link>,
}

impl State {
    /// The ticket the detail pane shows.
    pub fn selection(&self) -> Option<&Ticket> {
        let id = self.selected.as_deref()?;
        self.tickets.iter().find(|t| t.key == id)
    }

    pub fn toggle_show_others(&mut self) {
        self.show_others = !self.show_others;
        let value = if self.show_others { "true" } else { "false" };
        self.persist(|db| db.set_setting(SHOW_OTHERS, value));
    }

    /// Folds or unfolds a section of the list layout.
    pub fn toggle_fold(&mut self, col: model::Column) {
        match self.folded.iter().position(|c| *c == col) {
            Some(i) => {
                self.folded.remove(i);
            }
            None => self.folded.push(col),
        }
    }

    pub fn add_note(&mut self, text: &str) {
        let now = chrono::Utc::now().timestamp();
        let next_id = self.notes.iter().map(|n| n.id).max().unwrap_or(0) + 1;
        let note = match &self.db {
            Some(db) => match db.add_note(text, now) {
                Ok(n) => n,
                Err(e) => return eprintln!("junction: saving note failed: {e}"),
            },
            None => Note { id: next_id, text: text.to_string(), created_at: now, done: false },
        };
        self.notes.push(note);
        self.sidebar.set_open(true);
    }

    pub fn toggle_note(&mut self, id: i64) {
        let Some(n) = self.notes.iter_mut().find(|n| n.id == id) else { return };
        n.done = !n.done;
        let done = n.done;
        self.persist(|db| db.set_note_done(id, done, chrono::Utc::now().timestamp()));
    }

    pub fn delete_note(&mut self, id: i64) {
        self.notes.retain(|n| n.id != id);
        self.persist(|db| db.delete_note(id));
    }

    /// Writes through the UI's store connection, when there is one.
    fn persist(&self, f: impl FnOnce(&store::Store) -> rusqlite::Result<()>) {
        if let Some(db) = &self.db
            && let Err(e) = f(db)
        {
            eprintln!("junction: saving failed: {e}");
        }
    }

    pub fn status(&mut self, source: Source) -> &mut SourceStatus {
        match source {
            Source::Jira => &mut self.jira,
            Source::GitHub => &mut self.github,
            Source::Calendar => &mut self.calendar,
        }
    }

    /// Prune a selection whose item left the board.
    fn keep_selection_valid(&mut self) {
        if self.selected.is_some() && self.selection().is_none() {
            self.selected = None;
            self.inspector.set_open(false);
        }
    }

    /// Steps the UI zoom in (`dir` 1) or out (-1).
    pub fn zoom(&mut self, dir: i32) {
        let next = settings::zoom_step(self.settings.zoom, dir);
        self.update_settings(|s| s.zoom = next);
    }

    /// Sizes the sidebar and the detail pane as they were last dragged, and shows or hides the
    /// sidebar as it was left.
    fn restore_pane_widths(&mut self) {
        if let Some(open) = self.settings.sidebar_open {
            self.sidebar.set_open(open);
        }
        if let Some(w) = self.settings.sidebar_width {
            self.sidebar.set_width(w);
        }
        if let Some(w) = self.settings.inspector_width {
            self.inspector.set_width(w);
        }
        if let Some(w) = self.settings.chat_width {
            self.agents.live.pane.set_width(w);
        }
    }

    /// Saves the panes' widths once a drag on an edge (or a double-click resetting one) ends, and
    /// whether the sidebar is open, however it was shown or hidden (its button, ⌘B, a drag, a
    /// new note).
    fn save_pane_widths(&mut self) {
        if self.sidebar.is_resizing() || self.inspector.is_resizing() {
            return;
        }
        let open = self.sidebar.is_open();
        if self.settings.sidebar_open.unwrap_or(true) != open {
            self.update_settings(|st| st.sidebar_open = Some(open));
        }
        let (side, insp) = (Some(self.sidebar.width()), Some(self.inspector.width()));
        if self.settings.sidebar_width.or(Some(self.sidebar.default_width())) != side
            || self.settings.inspector_width.or(Some(self.inspector.default_width())) != insp
        {
            self.update_settings(|st| {
                st.sidebar_width = side;
                st.inspector_width = insp;
            });
        }
    }

    /// Whether `key`'s card draws as selected: only while its detail is open. Closing the pane
    /// keeps `selected` so the detail stays drawn as the pane slides shut.
    pub fn shows_selected(&self, key: &str) -> bool {
        self.selected.as_deref() == Some(key) && self.inspector.is_open()
    }

    pub fn select(&mut self, key: &str) {
        if self.selected.as_deref() == Some(key) && self.inspector.is_open() {
            self.inspector.set_open(false);
        } else {
            // The chat belongs to the ticket it was opened from.
            if self.selected.as_deref() != Some(key) {
                self.agents.live.pane.set_open(false);
            }
            self.selected = Some(key.to_string());
            self.inspector.set_open(true);
        }
        self.sync_agent_focus();
    }

    pub fn send(&mut self, cmd: Command) {
        if let Some(link) = &self.link {
            let _ = link.commands.send(cmd);
        }
    }

    fn apply(&mut self, ev: Event) {
        match ev {
            Event::Syncing(src) => self.status(src).syncing = true,
            Event::SigningIn(src) => self.status(src).signing_in = true,
            Event::Idle(src) => {
                let st = self.status(src);
                st.syncing = false;
                st.signing_in = false;
                st.needs_sign_in = false;
            }
            Event::JiraSites(sites) => {
                self.jira.signing_in = false;
                self.jira.needs_sign_in = false;
                self.got_sites(sites);
            }
            Event::GhAccounts(accounts) => self.got_accounts(accounts),
            Event::OpenCode(status) => {
                self.opencode = Some(status);
                self.refresh_menus_server();
            }
            Event::AgentSessions(sessions) => self.got_agent_sessions(sessions),
            Event::AgentStartFailed { ticket_key, error } => self.agent_start_failed(ticket_key, error),
            Event::AgentDeleteFailed { session, error } => self.agent_delete_failed(session, error),
            Event::Models(models) => self.got_models(models),
            Event::Editors(found) => self.form.editors = Some(found),
            Event::Usage(p, result) => self.got_usage(p, result),
            Event::Live(e) => self.got_live(e),
            Event::Git(done) => self.got_git(done),
            Event::NeedsSignIn(src) => {
                let st = self.status(src);
                st.syncing = false;
                st.signing_in = false;
                st.needs_sign_in = true;
            }
            Event::Events { events, at } => {
                self.events = events;
                self.calendar = SourceStatus { last_ok: Some(at), ..SourceStatus::default() };
            }
            Event::Tickets { tickets, at } => {
                self.tickets = tickets;
                self.jira = SourceStatus { last_ok: Some(at), ..SourceStatus::default() };
                self.keep_selection_valid();
            }
            Event::Prs { prs, at } => {
                self.prs = prs;
                self.github = SourceStatus { last_ok: Some(at), ..SourceStatus::default() };
                self.keep_selection_valid();
            }
            Event::Failed(src, msg) => {
                let st = self.status(src);
                st.syncing = false;
                st.signing_in = false;
                st.error = Some(msg);
            }
        }
    }
}

const SHOW_OTHERS: &str = "show_others";

impl State {
    /// Registers the quick note shortcut (None: none), then releases the previous one.
    pub fn register_hotkey(&mut self, next: Option<&Shortcut>) -> Result<(), ShortcutError> {
        let Some(note) = self.note.clone() else { return Err(ShortcutError::NotRunning) };
        let new = next.map(|sc| note.register_shortcut(sc.clone(), |n: &mut QuickNote, tx| quick_note::summon(n, tx))).transpose()?;
        if let Some(old) = self.hotkey
            && let Err(e) = note.unregister_shortcut(old)
        {
            if let Some(new) = new {
                let _ = note.unregister_shortcut(new);
            }
            return Err(e);
        }
        self.hotkey = new;
        Ok(())
    }

    /// Hands over the quick note panel and registers the saved shortcut on it.
    fn attach_note(&mut self, note: AppHandle<QuickNote>) {
        self.note = Some(note);
        self.push_theme_to_note();
        let saved: Option<Shortcut> = self.settings.hotkey.parse().ok();
        if let Err(e) = self.register_hotkey(saved.as_ref()) {
            eprintln!("junction: quick note shortcut {}: {e}", self.settings.hotkey);
            self.form.hotkey.mark_unregistered();
        }
    }
}

/// Junction's items in the app menu. `login` rebuilds the menu when its check changes.
pub fn menu(handle: AppHandle<State>) -> Vec<MenuItem<State>> {
    let mut items = vec![
        MenuItem::new("Settings…", |s: &mut State, _| s.open_settings())
            .id("settings")
            .key_equivalent("cmd+comma".parse().expect("valid accelerator")),
    ];
    if login::bundled() {
        items.push(login::menu_item(handle));
    }
    let accel = |s: &str| s.parse().expect("valid accelerator");
    items.extend([
        MenuItem::new("Actual Size", |s: &mut State, _| s.update_settings(|st| st.zoom = 1.0))
            .id("zoom-reset")
            .menu("View")
            .key_equivalent(accel("cmd+0")),
        MenuItem::new("Zoom In", |s: &mut State, _| s.zoom(1)).id("zoom-in").menu("View").key_equivalent(accel("cmd+equal")),
        MenuItem::new("Zoom Out", |s: &mut State, _| s.zoom(-1)).id("zoom-out").menu("View").key_equivalent(accel("cmd+minus")),
    ]);
    items
}

/// Whether this run may touch the real cache, Keychain and network. Headless runs (snapshots,
/// scripts) and unit tests never do: `rune::is_headless()` is false under `cargo test`.
pub fn live() -> bool {
    !cfg!(test) && !rune::is_headless()
}

fn init() -> State {
    let settings = Settings::default();
    let mut s = State {
        form: Form::new(&settings),
        settings,
        settings_open: false,
        note: None,
        hotkey: None,
        tickets: Vec::new(),
        prs: Vec::new(),
        selected: None,
        inspector: PaneState::new(340.0).range(280.0, 520.0).collapsed(),
        show_others: false,
        folded: vec![model::Column::Release],
        jira: SourceStatus::default(),
        github: SourceStatus::default(),
        notes: Vec::new(),
        events: Vec::new(),
        calendar: SourceStatus::default(),
        opencode: None,
        agents: agent::Agents::default(),
        usage: usage::Usage::default(),
        now: chrono::Utc::now().timestamp(),
        sidebar: PaneState::new(260.0).range(200.0, 420.0),
        framed: false,
        db: None,
        link: None,
    };
    if live() {
        match store::Store::open(&store::default_path()) {
            Ok(db) => {
                s.tickets = db.tickets().unwrap_or_default();
                s.prs = db.prs().unwrap_or_default();
                s.notes = db.notes().unwrap_or_default();
                s.agents = agent::Agents::loaded(db.agent_sessions().unwrap_or_default());
                s.agents.commits.list = db.pending_commits().unwrap_or_default();
                // Yesterday's cached agenda isn't today's.
                let today = chrono::Local::now().date_naive();
                s.events = db
                    .events()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|e| chrono::DateTime::from_timestamp(e.end, 0).is_some_and(|t| t.with_timezone(&chrono::Local).date_naive() >= today))
                    .collect();
                s.show_others = db.setting(SHOW_OTHERS).ok().flatten().as_deref() == Some("true");
                s.settings = db.setting(settings::STORE_KEY).ok().flatten().map(|j| Settings::from_json(&j)).unwrap_or_default();
                s.form = Form::new(&s.settings);
                s.restore_pane_widths();
                for src in [Source::Jira, Source::GitHub, Source::Calendar] {
                    let st = db.sync_state(src.store_key()).unwrap_or_default();
                    s.status(src).last_ok = st.last_ok;
                    s.status(src).error = st.last_error;
                }
                s.db = Some(db);
            }
            Err(e) => s.jira.error = Some(format!("cache: {e}")),
        }
    }
    s
}

fn setup(s: &mut State, wake: rune::Waker) {
    s.agents.live.view.setup(wake.clone(), !live());
    s.agents.live.menus.set_waker(wake.clone());
    s.agents.live.find.set_waker(wake.clone());
    s.agents.live.waker = Some(wake.clone());
    if !live() {
        return;
    }
    match store::Store::open(&store::default_path()) {
        Ok(db) => s.link = Some(sync::spawn(db, wake, s.settings.clone())),
        Err(e) => s.jira.error = Some(format!("cache: {e}")),
    }
    s.refresh_setup();
    s.watch_agents();
}

fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    if live() && !s.framed {
        s.framed = rune_mac::remember_frame(WINDOW_NAME);
        if !s.framed {
            tx.wake_after(std::time::Duration::from_millis(100));
        }
    }
    s.save_pane_widths();
    // The detail pane opens and closes in several places: focus follows it here too.
    s.sync_agent_focus();
    let chat_changed = chat::poll(s, now, tx) | notifications::poll(s, tx);
    let Some(link) = &s.link else { return chat_changed };
    let events: Vec<Event> = link.events.try_iter().collect();
    let mut changed = chat_changed || !events.is_empty();
    for ev in events {
        s.apply(ev);
    }
    // The countdown moves a minute at a time: wake at the next minute boundary.
    let unix = chrono::Utc::now().timestamp();
    if unix / 60 != s.now / 60 {
        changed = true;
    }
    s.now = unix;
    tx.wake_after(std::time::Duration::from_secs((60 - unix % 60) as u64));
    changed
}

fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if chat::on_key(s, ev, tx) {
        return true;
    }
    if ev.is_command(',') {
        s.open_settings();
        return true;
    }
    if ev.key == rune::Key::Escape && s.settings_open && s.settings.ready() && s.form.open.is_none() {
        s.close_settings();
        return true;
    }
    if ev.is_command('r') {
        s.send(Command::Sync);
        return true;
    }
    // ⌘+ arrives as '=' (or '+' with Shift held).
    if ev.is_command('=') || ev.is_command('+') {
        s.zoom(1);
        return true;
    }
    if ev.is_command('-') {
        s.zoom(-1);
        return true;
    }
    if ev.is_command('0') {
        s.update_settings(|st| st.zoom = 1.0);
        return true;
    }
    if shell::is_sidebar_toggle(ev) {
        s.sidebar.toggle();
        return true;
    }
    false
}

/// Settings that make the board show, for scenes and tests.
fn ready_settings() -> Settings {
    Settings {
        jira_site: Some("https://lumen.atlassian.net".into()),
        jira_project: "LUM".into(),
        github_account: Some("samrivera".into()),
        calendar: true,
        opencode: true,
        onboarded: true,
        ..Settings::default()
    }
}

/// OpenCode sessions for the board scenes, with their live state: one waiting on me on
/// LUM-880, one running on LUM-268, and a finished one and an idle one whose tickets
/// aren't on the board.
fn agent_fixtures(s: &mut State) {
    use model::SessionState::*;
    let fixtures = [
        ("ses_t1", "LUM-880", "Invoice preview renders blank for multi-room bookings", WaitingInput),
        ("ses_t2", "LUM-268", "Tag catalog: hide archived tags from the bulk-apply menu", Running),
        ("ses_t3", "LUM-101", "Investigate flaky calendar import test", Finished),
        ("ses_t4", "LUM-102", "Draft CDK migration notes", Idle),
    ];
    s.agents.sessions = fixtures
        .iter()
        .map(|&(id, key, title, _)| model::AgentSession {
            id: id.into(),
            ticket_key: key.into(),
            service: "mac.local".into(),
            checkout: "lumen".into(),
            directory: "/Users/sam/work/lumen".into(),
            worktree: false,
            title: format!("{key}: {title}"),
            created_at: view::FIXTURE_NOW - 3600,
            sent: true,
            error: None,
        })
        .collect();
    s.agents.live.sessions = fixtures
        .iter()
        .map(|&(id, _, _, state)| sources::opencode_live::LiveSession {
            id: id.into(),
            state,
            pending: vec![],
            model: Some("openai/gpt-6.2-sol".into()),
            updated: (view::FIXTURE_NOW - 1200) * 1000,
            idle: None,
            revert: None,
        })
        .collect();
}

/// Headless scenes with fixture data: `cargo run -- --snap target/out.png --scene board`.
fn scene_board(s: &mut State) {
    s.settings = ready_settings();
    s.form = Form::new(&s.settings);
    s.tickets = view::fixtures();
    s.prs = view::pr_fixtures();
    s.notes = view::note_fixtures();
    agent_fixtures(s);
    s.jira.last_ok = Some(1_795_780_000);
    s.github.last_ok = Some(1_795_780_030);
    s.now = view::FIXTURE_NOW;
    s.events = view::event_fixtures();
    s.calendar.last_ok = Some(1_795_780_040);
}

/// The board as one list, a section per column.
fn scene_board_list(s: &mut State) {
    scene_board(s);
    s.settings.board = settings::BoardLayout::List;
}

fn scene_detail_list(s: &mut State) {
    scene_detail(s);
    s.settings.board = settings::BoardLayout::List;
}

fn scene_meeting_now(s: &mut State) {
    scene_board(s);
    s.now = view::FIXTURE_NOW + 50 * 60;
}

fn scene_calendar_sign_in(s: &mut State) {
    scene_board(s);
    s.events.clear();
    s.calendar = SourceStatus { needs_sign_in: true, ..SourceStatus::default() };
}

fn scene_others(s: &mut State) {
    scene_board(s);
    s.show_others = true;
}

/// The detail scene in the Light theme.
fn scene_light(s: &mut State) {
    scene_detail(s);
    s.settings.appearance = theme::Appearance::Light;
}

/// The detail scene in a custom theme: black window, a lifted panel and cards, orange accent.
fn scene_custom(s: &mut State) {
    scene_detail(s);
    s.settings.appearance = theme::Appearance::Custom;
    s.settings.theme = Some(theme::Theme {
        window: "#000000".into(),
        bg: "#0e0e10".into(),
        card: "#1a1a1d".into(),
        fg: "#ededed".into(),
        accent: "#e2703a".into(),
    });
}

fn scene_detail(s: &mut State) {
    scene_board(s);
    s.selected = Some("LUM-268".into());
    s.inspector.set_open(true);
}

fn scene_sign_in(s: &mut State) {
    s.jira.needs_sign_in = true;
    s.form.accounts = Some(Err(sources::github::NO_GH.into()));
}

/// First run, part way: Jira connected, GitHub accounts listed, Calendar on without a client.
fn scene_setup(s: &mut State) {
    s.settings.jira_site = Some("https://lumen.atlassian.net".into());
    s.settings.jira_project = "LUM".into();
    s.settings.github_account = Some("samrivera".into());
    s.settings.calendar = true;
    s.form.sites = view::site_fixtures();
    s.form.accounts = Some(Ok(vec![
        sources::github::Account { login: "samrivera".into(), active: true },
        sources::github::Account { login: "sam-personal".into(), active: false },
    ]));
}

/// The toolbar's usage popover open on Claude Code's and Codex's limits.
fn scene_usage(s: &mut State) {
    scene_board(s);
    s.settings.usage = vec![sources::usage::Provider::Claude, sources::usage::Provider::Codex];
    s.usage.reads = usage::fixture(s.now * 1000);
    s.usage.open = true;
}

/// Settings › Models with the service's models listed and two switched from their default.
fn scene_settings_models(s: &mut State) {
    scene_settings(s);
    s.settings.opencode = true;
    s.agents.models = Some(Ok(model_fixtures()));
    s.settings.model_visibility.insert("openai/gpt-6.2-astra".into(), false);
    s.settings.model_visibility.insert("openai/gpt-5.6-luna".into(), true);
    s.form.tab = setup::SettingsTab::Models;
}

fn scene_settings(s: &mut State) {
    scene_board(s);
    s.settings.columns.insert("code review".into(), model::Column::Doing);
    s.settings_open = true;
    s.form.sites = view::site_fixtures();
    s.form.accounts = Some(Ok(vec![sources::github::Account { login: "samrivera".into(), active: true }]));
    s.form.google_client = Some("1234567890-abcdefghijklmnop.apps.googleusercontent.com".into());
    s.form.editors = Some(vec!["vscode", "cursor", "zed"]);
    s.settings.editor = Some("zed".into());
}

/// Settings' Connections tab, OpenCode connected.
fn scene_connections(s: &mut State) {
    scene_settings(s);
    s.form.tab = setup::SettingsTab::Connections;
    s.settings.opencode = true;
    s.settings.checkouts = checkout_fixtures();
    s.form.checkout_names = Form::new(&s.settings).checkout_names;
    s.opencode = Some(sources::opencode::Status::Connected { version: "2.4.3".into(), url: "http://127.0.0.1:4096".into() });
    s.settings.usage = vec![sources::usage::Provider::Claude];
}

/// Checkouts for scenes.
fn checkout_fixtures() -> Vec<settings::Checkout> {
    vec![settings::Checkout::at("/Users/sam/work/lumen"), settings::Checkout { name: "junction".into(), path: "/Users/sam/work/junction".into() }]
}

/// Models as the service lists them, for scenes; OpenCode last used GPT-6.2 Sol.
fn model_fixtures() -> sources::opencode::Models {
    let m = |provider: &str, id: &str, name: &str, shown: bool| {
        let group = match provider {
            "openai" => "OpenAI",
            "claude-agent" => "Claude Agent",
            _ => "OpenCode",
        };
        sources::opencode::ModelOption { choice: settings::ModelChoice { provider: provider.into(), id: id.into() }, name: name.into(), group: group.into(), shown_by_default: shown }
    };
    sources::opencode::Models {
        list: vec![
            m("openai", "gpt-6.2-sol", "GPT-6.2 Sol", true),
            m("openai", "gpt-6.2-astra", "GPT-6.2 Astra", true),
            m("openai", "gpt-5.6-luna", "GPT-5.6 Luna", false),
            m("claude-agent", "opus", "Opus", true),
            m("claude-agent", "sonnet", "Sonnet", true),
            m("opencode", "big-pickle", "Big Pickle", true),
        ],
        recent: Some(settings::ModelChoice { provider: "openai".into(), id: "gpt-6.2-sol".into() }),
    }
}

/// The detail scene with OpenCode on, two checkouts and the service's models listed.
fn scene_opencode_detail(s: &mut State) {
    scene_detail(s);
    s.settings.opencode = true;
    s.agents.models = Some(Ok(model_fixtures()));
    s.settings.checkouts = checkout_fixtures();
    s.form = Form::new(&s.settings);
    s.opencode = Some(sources::opencode::Status::Connected { version: "2.4.3".into(), url: "http://127.0.0.1:4096".into() });
}

/// The Start agent dialog on LUM-268, notes typed.
fn scene_start_agent(s: &mut State) {
    scene_opencode_detail(s);
    s.open_start_agent("LUM-268");
    if let Some(d) = &mut s.agents.dialog {
        d.notes = rune::TextEdit::new("The bulk-apply menu is built in the tag service; leave the catalog page alone.");
    }
}

/// The Start agent dialog with its model menu open.
fn scene_start_agent_models(s: &mut State) {
    scene_start_agent(s);
    if let Some(d) = &mut s.agents.dialog {
        d.open_menu = Some(agent::MODEL_MENU);
    }
}

/// The Start agent dialog with no checkouts yet.
fn scene_start_agent_empty(s: &mut State) {
    scene_opencode_detail(s);
    s.settings.checkouts.clear();
    s.open_start_agent("LUM-268");
}

/// LUM-268's agents: one started in a worktree, one whose first prompt failed, one starting.
fn scene_agents(s: &mut State) {
    scene_opencode_detail(s);
    let session = |id: &str, worktree: bool, sent: bool, error: Option<&str>| model::AgentSession {
        id: id.into(),
        ticket_key: "LUM-268".into(),
        service: "mac.local".into(),
        checkout: "lumen".into(),
        directory: if worktree { "/Users/sam/.local/share/opencode/worktree/brave-otter".into() } else { "/Users/sam/work/lumen".into() },
        worktree,
        title: "LUM-268: Tag catalog: hide archived tags from the bulk-apply menu".into(),
        created_at: view::FIXTURE_NOW,
        sent,
        error: error.map(String::from),
    };
    s.agents.sessions = vec![session("ses_2", true, true, None), session("ses_1", false, false, Some("OpenCode isn't answering at http://127.0.0.1:4096"))];
    s.agents.starting.push(("LUM-268".into(), "junction, new worktree".into()));
}

/// A transcript part way through planning, for scenes.
fn transcript_fixture(session: &str) -> opencode_kit::model::Transcript {
    use opencode_kit::model::{Assistant, Message, Part, ToolStatus};
    let tool = |id: &str, name: &str, status: ToolStatus, title: &str| Part::Tool {
        id: id.into(),
        name: name.into(),
        status,
        title: title.into(),
        input: serde_json::Value::Null,
        files: vec![],
        metadata: serde_json::Value::Null,
    };
    let reply = |id: &str, parts: Vec<Part>| Message::Assistant(Assistant { id: id.into(), parts, ..Assistant::default() });
    opencode_kit::model::Transcript {
        session: session.into(),
        messages: vec![
            Message::User { id: "msg_1".into(), text: "Read the Jira ticket LUM-268 and this codebase, and come up with a plan.".into() },
            reply(
                "msg_2",
                vec![
                    Part::Text { text: "I'll start with the ticket, then find where the bulk-apply menu gets its tags.".into() },
                    tool("t1", "jira_get_issue", ToolStatus::Completed, "LUM-268"),
                    tool("t2", "grep", ToolStatus::Completed, "bulkApply|archived"),
                    tool("t3", "read", ToolStatus::Completed, "packages/tags/src/bulk-apply-menu.ts"),
                    Part::Text {
                        text: "The menu lists tags from `TagService.list()`, which has no **archived** filter. The catalog page uses the same call, so the filter belongs in the menu's query, not the service.\n\nFiles:\n\n- `packages/tags/src/tag-query.ts`\n- `packages/tags/src/bulk-apply-menu.ts`\n\nThe query would become:\n\n```ts\nconst tags = await TagService.list({ venueId, includeArchived: false, orderBy: { field: \"name\", direction: \"asc\" } });\n```".into(),
                    },
                    tool("t4", "bash", ToolStatus::Running, "Run the tag service tests"),
                ],
            ),
        ],
    }
}

/// LUM-268's agent waiting on approval to run tests, its transcript in focus; another
/// card's agent asking a question.
fn scene_agent_live(s: &mut State) {
    scene_agents(s);
    s.agents.starting.clear();
    s.agents.sessions.retain(|a| a.sent);
    let permission = opencode_kit::model::parse_permission(&serde_json::json!({
        "id": "per_1", "sessionID": "ses_2", "action": "bash",
        "resources": ["pnpm --filter @lumen/tags test"],
        "message": "Run the tag service tests",
    }))
    .expect("permission parses");
    s.agents.live.sessions = vec![sources::opencode_live::LiveSession {
        id: "ses_2".into(),
        state: model::SessionState::WaitingApproval,
        pending: vec![permission],
        model: Some("openai/gpt-6.2-sol".into()),
        updated: view::FIXTURE_NOW * 1000,
        idle: None,
        revert: None,
    }];
    s.agents.live.online = Some(Ok(()));
    s.open_chat("ses_2");
    s.agents.live.transcript = Some(transcript_fixture("ses_2"));
}

/// The agent running with nothing pending: the chat shows its composer.
fn scene_agent_chat(s: &mut State) {
    scene_agent_live(s);
    let l = &mut s.agents.live.sessions[0];
    l.state = model::SessionState::Running;
    l.pending.clear();
    s.agents.live.composer = rune::TextEdit::new("Filter in the menu's query, and add a test for archived tags.");
    s.agents.live.paths.push(opencode_kit::client::PathAttachment {
        name: "bulk-apply-menu.ts".into(),
        mime: "text/plain".into(),
        path: "/Users/sam/work/lumen/packages/tags/src/bulk-apply-menu.ts".into(),
    });
}

/// The agent's run finished with three suggested commits: one as suggested, one whose files
/// changed since, one with nothing left to commit; and one committed earlier.
fn scene_agent_commits(s: &mut State) {
    scene_agent_chat(s);
    let l = &mut s.agents.live.sessions[0];
    l.state = model::SessionState::Finished;
    s.agents.live.composer = rune::TextEdit::new("");
    s.agents.live.paths.clear();
    let dir = s.agents.sessions[0].directory.clone();
    let suggest = |message: &str, files: &[&str]| model::CommitSuggestion {
        id: 0,
        session: "ses_2".into(),
        directory: dir.clone(),
        message: message.into(),
        files: files.iter().map(|f| f.to_string()).collect(),
        fingerprint: String::new(),
        created_at: view::FIXTURE_NOW,
        state: model::CommitState::Pending,
    };
    s.got_commit(suggest("Hide archived tags from the bulk-apply menu\n\nThe menu's query asks for unarchived tags; the catalog page still lists them all.", &["packages/tags/src/bulk-apply-menu.ts", "packages/tags/src/tag-query.ts"]));
    s.got_commit(suggest("Test that archived tags stay out of the bulk-apply menu", &["packages/tags/src/bulk-apply-menu.test.ts"]));
    s.got_commit(suggest("Tidy the tag service's imports", &["packages/tags/src/tag-service.ts"]));
    // The agent's calls, as code mode records them: one `execute` making each suggestion.
    let calls: Vec<serde_json::Value> = s
        .agents
        .commits
        .list
        .iter()
        .map(|c| serde_json::json!({"tool": "junction.suggest_commit", "status": "completed", "input": {"message": c.message, "files": c.files}}))
        .collect();
    let execute = opencode_kit::model::Part::Tool {
        id: "t9".into(),
        name: "execute".into(),
        status: opencode_kit::model::ToolStatus::Completed,
        title: String::new(),
        input: serde_json::json!({"code": "await tools.junction.suggest_commit({ ... })"}),
        files: vec![],
        metadata: serde_json::json!({"toolCalls": calls}),
    };
    let summary = opencode_kit::model::Part::Text { text: "The change is in. I've suggested it as three commits for you to review.".into() };
    if let Some(t) = &mut s.agents.live.transcript {
        t.messages.push(opencode_kit::model::Message::Assistant(opencode_kit::model::Assistant { id: "msg_3".into(), parts: vec![execute, summary], ..Default::default() }));
    }
    use sources::git::Freshness;
    s.agents.commits.fresh.insert(2, Ok(Freshness::Changed));
    s.agents.commits.fresh.insert(3, Ok(Freshness::Clean));
    s.agents.commits.last.insert("ses_2".into(), ("4f2c91a".into(), "Add includeArchived to TagService.list".into()));
}

/// Commit's popover open on a worktree's detached HEAD: the message, the files and a branch to
/// create.
fn scene_agent_commit(s: &mut State) {
    scene_agent_commits(s);
    s.open_commit(1);
    s.got_git(commits::GitDone::Branch { id: 1, result: Ok(None) });
}

/// The agent's run finished, the chat's box empty, with the next prompt it suggests.
fn scene_agent_suggestion(s: &mut State) {
    scene_agent_chat(s);
    let idle = view::FIXTURE_NOW * 1000;
    let l = &mut s.agents.live.sessions[0];
    l.state = model::SessionState::Finished;
    l.idle = Some(idle);
    s.agents.live.composer = rune::TextEdit::new("");
    s.agents.live.paths.clear();
    s.agents.live.suggestions.insert("ses_2".into(), (idle, "Add a test that archived tags stay out of the bulk-apply menu".into()));
}

/// The running agent's plan: its pill over the composer, its list open.
fn scene_agent_todos(s: &mut State) {
    use opencode_kit::model::{Message, Part, ToolStatus};
    scene_agent_chat(s);
    s.agents.live.composer = rune::TextEdit::new("");
    s.agents.live.paths.clear();
    let plan = serde_json::json!({"todos": [
        {"content": "Read LUM-268 and the bulk-apply menu", "status": "completed"},
        {"content": "Filter archived tags in the menu's query", "status": "completed"},
        {"content": "Add a test that archived tags stay out of the menu", "status": "in_progress"},
        {"content": "Check the catalog page still lists them", "status": "pending"},
        {"content": "Open a pull request", "status": "pending"},
    ]});
    if let Some(t) = s.agents.live.transcript.as_mut()
        && let Some(Message::Assistant(a)) = t.messages.last_mut()
    {
        a.parts.insert(0, Part::Tool { id: "todo1".into(), name: "todowrite".into(), status: ToolStatus::Completed, title: String::new(), input: plan, files: vec![], metadata: serde_json::Value::Null });
    }
    s.agents.live.transcript_version += 1;
    s.agents.live.todo_open = true;
}

/// A finished run with a second prompt and its answer, the chat's box empty.
fn scene_agent_two_prompts(s: &mut State) {
    use opencode_kit::model::{Assistant, Message, Part};
    scene_agent_chat(s);
    let l = &mut s.agents.live.sessions[0];
    l.state = model::SessionState::Finished;
    l.idle = Some(view::FIXTURE_NOW * 1000);
    s.agents.live.composer = rune::TextEdit::new("");
    s.agents.live.paths.clear();
    if let Some(t) = s.agents.live.transcript.as_mut() {
        if let Some(Message::Assistant(a)) = t.messages.last_mut() {
            a.parts.pop();
            a.completed = Some(view::FIXTURE_NOW * 1000);
        }
        t.messages.push(Message::User { id: "msg_3".into(), text: "Filter in the menu's query, and add a test for archived tags.".into() });
        t.messages.push(Message::Assistant(Assistant {
            id: "msg_4".into(),
            parts: vec![Part::Text { text: "Done: the menu's query filters archived tags, and `bulk-apply-menu.test.ts` covers it.".into() }],
            completed: Some(view::FIXTURE_NOW * 1000),
            ..Assistant::default()
        }));
    }
    s.agents.live.transcript_version += 1;
}

/// The second prompt rewound: it and its answer leave the timeline, the prompt is back in the box
/// and the bar over it offers Undo.
fn scene_agent_reverted(s: &mut State) {
    scene_agent_two_prompts(s);
    opencode_feature_history::rewind::rewind_to(s, "ses_2", "msg_3", &mut rune::Tx::default());
}

/// Jump to message (⌥⌘G) open on the conversation's prompts.
fn scene_agent_jump(s: &mut State) {
    scene_agent_two_prompts(s);
    opencode_feature_history::message_nav::jump::open(s, &mut rune::Tx::default());
}

/// Find open in the chat's transcript on "tags", its first match lit.
fn scene_agent_find(s: &mut State) {
    scene_agent_chat(s);
    s.agents.live.composer = rune::TextEdit::new("");
    s.agents.live.paths.clear();
    let mut tx = rune::Tx::default();
    opencode_feature_find::open(s, &mut tx);
    s.agents.live.find.input.replace_text(String::from("tags"));
    opencode_feature_find::typed(s, &mut tx);
}

/// The chat's `@` list open on the folder's skills, subagents and files (fixture data in the
/// server's shapes; a live run asks the service).
fn scene_agent_mentions(s: &mut State) {
    scene_agent_suggestion(s);
    s.agents.live.suggestions.clear();
    s.agents.live.menus.mentions.load(&serde_json::json!({
        "agent_list": [{"id": "explore", "description": "Fast codebase search", "mode": "subagent"}, {"id": "general", "description": "Multi-step research and tasks", "mode": "subagent"}],
        "skills": [{"id": "ticket", "name": "ticket", "description": "Read a Jira ticket and the codebase to make a plan"}, {"id": "release-notes", "name": "release-notes", "description": "Draft release notes from merged pull requests"}],
        "files": ["packages/tags/src/bulk-apply-menu.ts", "packages/tags/src/tag-service.ts", "packages/tags/test/bulk-apply-menu.test.ts"],
    }));
    s.agents.live.composer = rune::TextEdit::new("Check @");
    s.agents.live.composer.focused = true;
    s.menus_input(&mut rune::Tx::default());
}

/// The chat's `/` list open on the service's commands.
fn scene_agent_commands(s: &mut State) {
    scene_agent_suggestion(s);
    s.agents.live.suggestions.clear();
    s.agents.live.menus.slash.commands = ["init", "review", "goal", "automation"]
        .iter()
        .map(|n| opencode_feature_composer_input::slash::Command { name: (*n).into(), description: format!("The {n} command") })
        .collect();
    s.agents.live.composer = rune::TextEdit::new("/");
    s.agents.live.composer.focused = true;
    s.menus_input(&mut rune::Tx::default());
}

/// The chat in a light custom theme: warm paper, teal accent.
fn scene_agent_custom(s: &mut State) {
    scene_agent_chat(s);
    s.settings.appearance = theme::Appearance::Custom;
    s.settings.theme = Some(theme::Theme {
        window: "#e9dfcf".into(),
        bg: "#f6efe3".into(),
        card: "#fffaf1".into(),
        fg: "#2b2118".into(),
        accent: "#1f7a6b".into(),
    });
}

/// The agent asking a question with options.
fn scene_agent_question(s: &mut State) {
    scene_agent_live(s);
    let form = opencode_kit::model::parse_form(&serde_json::json!({"form": {
        "id": "frm_1", "sessionID": "ses_2", "state": "pending", "title": "Where should archived tags be filtered?",
        "fields": [{"key": "where", "title": "Filter in", "type": "string", "required": true,
            "options": [{"value": "menu", "label": "The bulk-apply menu"}, {"value": "service", "label": "TagService.list()"}]}]
    }}))
    .expect("form parses");
    let l = &mut s.agents.live.sessions[0];
    l.state = model::SessionState::WaitingInput;
    l.pending = vec![form];
    s.agents.live.dock.picks.insert("frm_1/where".into(), vec!["menu".into()]);
}

/// The delete confirmation for LUM-268's worktree session.
fn scene_delete_agent(s: &mut State) {
    scene_agents(s);
    s.agents.confirm_delete = Some("ses_2".into());
}

/// Settings' Connections tab with OpenCode on and no service answering.
fn scene_opencode_down(s: &mut State) {
    scene_connections(s);
    s.opencode = Some(sources::opencode::Status::NotRunning { url: "http://127.0.0.1:4096".into(), registered: false, reason: "nothing is listening".into() });
}

/// The main window's saved-frame name.
const WINDOW_NAME: &str = "Junction";
const DEFAULT_SIZE: (f32, f32) = (1480.0, 880.0);

fn main() {
    // A relaunch by `scripts/install-app` while Junction isn't in front stays behind.
    rune_mac::launch();
    fonts::declare_weights();
    let size = if live() { rune_mac::saved_size(WINDOW_NAME).unwrap_or(DEFAULT_SIZE) } else { DEFAULT_SIZE };
    let chrome = Chrome { full_size_content: true, traffic_lights: Some((16.0, 25.0)), drag_regions: true };
    let main_spec = AppSpec {
        scenes: &[("board", scene_board), ("board-list", scene_board_list), ("detail", scene_detail), ("detail-list", scene_detail_list), ("light", scene_light), ("custom", scene_custom), ("others", scene_others), ("meeting-now", scene_meeting_now), ("calendar-sign-in", scene_calendar_sign_in), ("sign-in", scene_sign_in), ("setup", scene_setup), ("settings", scene_settings), ("settings-models", scene_settings_models), ("usage", scene_usage), ("connections", scene_connections), ("opencode-down", scene_opencode_down), ("start-agent", scene_start_agent), ("start-agent-models", scene_start_agent_models), ("start-agent-empty", scene_start_agent_empty), ("agents", scene_agents), ("agent-live", scene_agent_live), ("agent-chat", scene_agent_chat), ("agent-custom", scene_agent_custom), ("agent-suggestion", scene_agent_suggestion), ("agent-commits", scene_agent_commits), ("agent-commit", scene_agent_commit), ("agent-todos", scene_agent_todos), ("agent-find", scene_agent_find), ("agent-reverted", scene_agent_reverted), ("agent-jump", scene_agent_jump), ("agent-mentions", scene_agent_mentions), ("agent-commands", scene_agent_commands), ("agent-question", scene_agent_question), ("delete-agent", scene_delete_agent)],
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(on_key),
        min_size: Some((960.0, 560.0)),
        fonts: fonts::fonts(),
        families: fonts::FAMILIES,
        ..AppSpec::new("Junction", size, init, view::view)
    };
    // Closing the board hides it and keeps the app (and the note hotkey) running; the Dock icon
    // brings it back.
    let mut main_app = App::new(main_spec).chrome(chrome).keep_running();
    let main_handle = main_app.handle();
    if live() {
        for item in menu(main_handle.clone()) {
            main_app = main_app.menu_item(item);
        }
    }
    // A bundle has the .icns from scripts/install-app; `cargo run` would get the generic Dock icon.
    if !login::bundled()
        && let Err(e) = rune::set_app_icon(include_bytes!("../assets/icon.svg"))
    {
        eprintln!("junction: app icon: {e}");
    }

    let note_spec = AppSpec::<QuickNote> {
        scenes: &[("typed", |s| s.field = rune::TextEdit::new("Ask Alex about the LUM-248 rollout"))],
        fonts: fonts::fonts(),
        families: fonts::FAMILIES,
        ..AppSpec::new("Quick note", quick_note::SIZE, || QuickNote::new(None, None), quick_note::view)
    };
    let note_app = App::new(note_spec).windowless();
    let me = note_app.handle();
    let note_handle = me.clone();
    let main_for_note = main_handle.clone();
    let note_app = note_app.init(move || QuickNote::new(Some(note_handle.clone()), Some(main_for_note.clone()))).on_focus(|s, focused, tx| {
        if !focused {
            s.dismiss(tx)
        }
    });
    // The shortcut is the user's (Settings), registered at runtime so it can change.
    if live() {
        main_handle.update(move |s: &mut State, _| s.attach_note(me));
    }
    // Non-activating panel: takes keys without pulling Junction in front, so focus goes back to
    // the app the note was taken over.
    let note_options = WindowOptions::launcher_panel();

    rune::run_windows(move |_| {
        let windows: Vec<rune::AnyWindowSpec> = vec![
            WindowSpec::from_app("main", main_app).into(),
            WindowSpec::from_app("note", note_app).configured_options(note_options).into(),
        ];
        windows
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};

    /// The live agents scene's state, without a runtime: for tests of host glue.
    pub(crate) fn agent_state() -> State {
        let mut s = init();
        scene_agent_live(&mut s);
        s
    }

    fn runtime(scene: fn(&mut State)) -> Runtime<State> {
        let mut s = init();
        scene(&mut s);
        let env = Env { system_dark: true, scale: 2.0 };
        let mut rt = Runtime::new(s, view::view, (1480.0, 880.0), env);
        rt.frame(0.0);
        rt
    }

    #[test]
    fn clicking_a_card_opens_its_detail() {
        let mut rt = runtime(scene_board);
        let (x, y) = rt.find("LUM-268").expect("card is on screen");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(rt.state.selected.as_deref(), Some("LUM-268"));
        assert!(rt.state.inspector.is_open());
        assert!(rt.find("open-in-jira").is_some());
    }

    fn settle(rt: &mut Runtime<State>) {
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
    }

    fn prompts(s: &State) -> Vec<String> {
        let t = s.agents.live.transcript.as_ref().expect("a transcript");
        let shown = t.visible_len(history::session_revert(s, "ses_2"));
        t.messages[..shown].iter().filter_map(|m| match m {
            opencode_kit::model::Message::User { text, .. } => Some(text.clone()),
            _ => None,
        }).collect()
    }

    #[test]
    fn rewinding_hides_the_prompt_and_puts_it_back_in_the_box_until_undo() {
        let mut rt = runtime(scene_agent_reverted);
        assert_eq!(history::session_revert(&rt.state, "ses_2"), Some("msg_3"));
        assert_eq!(prompts(&rt.state).len(), 1, "the second prompt left the timeline");
        assert_eq!(rt.state.agents.live.composer.text, "Filter in the menu's query, and add a test for archived tags.");
        let (x, y) = rt.find("revert-undo").expect("the revert bar's Undo");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(&mut rt);
        assert_eq!(history::session_revert(&rt.state, "ses_2"), None);
        assert_eq!(prompts(&rt.state).len(), 2);
        assert!(rt.find("revert-bar").is_none());
        assert_eq!(rt.state.agents.live.composer.text, "", "the draft from before the rewind is back");
    }

    #[test]
    fn sending_after_a_rewind_commits_it() {
        let mut s = init();
        scene_agent_reverted(&mut s);
        session_view::composer::ComposerHost::composer_send(&mut s, &mut rune::Tx::default());
        assert_eq!(history::session_revert(&s, "ses_2"), None);
        let ids: Vec<&str> = s.agents.live.transcript.as_ref().unwrap().messages.iter().map(|m| m.id()).collect();
        assert_eq!(ids.len(), 3, "{ids:?}");
        assert_eq!(&ids[..2], ["msg_1", "msg_2"], "the reverted prompt and its answer are gone");
        assert_eq!(prompts(&s).last().map(String::as_str), Some("Filter in the menu's query, and add a test for archived tags."));
    }

    #[test]
    fn forking_from_a_prompt_records_the_fork_under_the_ticket_and_opens_it() {
        use opencode_feature_history::rewind::RewindHost;
        let mut s = init();
        scene_agent_two_prompts(&mut s);
        let before = s.agents.sessions.len();
        s.fork_from_message("ses_2", "msg_3", &mut rune::Tx::default());
        assert_eq!(s.agents.sessions.len(), before + 1);
        let fork = s.agents.sessions[0].clone();
        assert_ne!(fork.id, "ses_2");
        assert_eq!(fork.ticket_key, "LUM-268");
        assert!(fork.sent);
        assert_eq!(s.agents.live.chat.as_deref(), Some(fork.id.as_str()), "the chat opens on the fork");
        assert_eq!(s.agents.live.composer.text, "Filter in the menu's query, and add a test for archived tags.");
    }

    #[test]
    fn settings_models_switches_hide_and_show_models_and_reset() {
        let mut rt = runtime(scene_settings_models);
        settle(&mut rt);
        let press = |rt: &mut rune::Runtime<State>, key: &str| {
            let (x, y) = rt.find(key).unwrap_or_else(|| panic!("{key}"));
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            settle(rt);
        };
        press(&mut rt, "model-claude-agent/opus");
        assert_eq!(rt.state.settings.model_visibility.get("claude-agent/opus"), Some(&false), "hidden");
        press(&mut rt, "model-claude-agent/opus");
        assert!(!rt.state.settings.model_visibility.contains_key("claude-agent/opus"), "shown again is its default: no switch kept");

        press(&mut rt, "models-all-openai");
        let openai: Vec<bool> = ["gpt-6.2-sol", "gpt-6.2-astra", "gpt-5.6-luna"].iter().map(|id| rt.state.settings.model_visibility.get(&format!("openai/{id}")).copied().unwrap_or(true)).collect();
        assert_eq!(openai, [true, true, true], "Show all, as one was hidden");
        assert_eq!(rt.state.settings.model_visibility.get("openai/gpt-5.6-luna"), Some(&true), "kept: it's hidden by default");

        press(&mut rt, "models-reset");
        assert!(rt.state.settings.model_visibility.is_empty());

        rt.state.form.model_filter = rune::TextEdit::new("opus");
        rt.invalidate();
        settle(&mut rt);
        assert!(rt.find("model-claude-agent/opus").is_some(), "opus matches");
        assert!(rt.find("model-openai/gpt-6.2-sol").is_none(), "sol doesn't");
    }

    #[test]
    fn code_blocks_wrap_and_each_blocks_button_unwraps_it() {
        let mut rt = runtime(scene_agent_chat);
        settle(&mut rt);
        assert!(rt.state.settings.wrap_code, "wrapped by default");
        let (x, y) = rt.find("wrap").expect("the code block's wrap button");
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(&mut rt);
        let toggled: Vec<bool> = rt.state.agents.live.code_wrap.values().copied().collect();
        assert_eq!(toggled, [false], "that block unwraps");
    }

    #[test]
    fn open_chat_opens_the_chat_pane_and_its_grip_resizes_it() {
        let mut rt = runtime(scene_agents);
        settle(&mut rt);
        assert!(!rt.state.agents.live.pane.is_open() && rt.find("chat-grip").is_none(), "closed until asked");
        let (x, y) = rt.find("chat-ses_2").expect("Open chat on the card");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(&mut rt);
        assert!(rt.state.agents.live.pane.is_open() && rt.find("close-chat").is_some());
        assert_eq!(rt.state.agents.live.focused.as_deref(), Some("ses_2"));

        let before = rt.state.agents.live.pane.width();
        let (x, y) = rt.find("chat-grip").expect("the chat's grip");
        rt.pointer_down(x, y);
        rt.pointer_move(x - 20.0, y);
        rt.pointer_move(x - 60.0, y);
        rt.pointer_up(x - 60.0, y);
        settle(&mut rt);
        assert_eq!(rt.state.agents.live.pane.width(), before + 60.0, "dragging left widens it");
        assert_eq!(rt.state.settings.chat_width, Some(before + 60.0), "and the width is kept");

        let (x, y) = rt.find("close-chat").expect("the chat's close button");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(&mut rt);
        assert!(!rt.state.agents.live.pane.is_open() && rt.find("chat-grip").is_none());
        assert_eq!(rt.state.agents.live.focused, None);
    }

    #[test]
    fn closing_the_detail_deselects_the_card() {
        let mut rt = runtime(scene_board);
        let (x, y) = rt.find("LUM-268").expect("card is on screen");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.state.shows_selected("LUM-268"));
        let (x, y) = rt.find("close-detail").expect("close button is on screen");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        assert!(!rt.state.inspector.is_open());
        assert!(!rt.state.shows_selected("LUM-268"));
    }

    #[test]
    fn dragged_pane_widths_are_saved_and_restored() {
        let mut s = init();
        s.save_pane_widths();
        assert_eq!(s.settings.sidebar_width, None, "untouched panes save nothing");
        s.sidebar.drag_to(333.4);
        s.inspector.drag_to(400.0);
        s.save_pane_widths();
        assert_eq!(s.settings.sidebar_width, Some(333.0));
        assert_eq!(s.settings.inspector_width, Some(400.0));

        let mut next = init();
        next.settings = s.settings.clone();
        next.restore_pane_widths();
        assert_eq!(next.sidebar.width(), 333.0);
        assert_eq!(next.inspector.width(), 400.0);
        assert!(!next.inspector.is_open(), "restoring a width doesn't open the detail pane");
    }

    #[test]
    fn closing_the_sidebar_from_its_button_is_saved() {
        let mut rt = runtime(scene_board);
        // The app's own poll, which runs after every handler (the test runtime has none).
        rt.poll = Some(poll);
        settle(&mut rt);
        let (x, y) = rt.find("sidebar-toggle").expect("the sidebar's button");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(&mut rt);
        assert!(!rt.state.sidebar.is_open());
        assert_eq!(rt.state.settings.sidebar_open, Some(false));
    }

    #[test]
    fn the_sidebar_stays_open_or_closed_across_launches() {
        let mut s = init();
        s.save_pane_widths();
        assert_eq!(s.settings.sidebar_open, None, "open, as it starts: nothing to save");
        s.sidebar.toggle();
        s.save_pane_widths();
        assert_eq!(s.settings.sidebar_open, Some(false));

        let mut next = init();
        next.settings = s.settings.clone();
        next.restore_pane_widths();
        assert!(!next.sidebar.is_open(), "closed, as it was left");

        next.add_note("Ring Sam");
        next.save_pane_widths();
        assert_eq!(next.settings.sidebar_open, Some(true), "a new note opened it, and that's kept too");
    }

    #[test]
    fn custom_starts_from_the_theme_on_screen_and_is_kept_while_light_is_picked() {
        use theme::{Appearance, Role, Theme};
        let mut s = init();
        s.set_appearance(Appearance::Light);
        let light = Theme::from_kit(&theme::kit(&s.settings.look()));
        s.set_appearance(Appearance::Custom);
        assert_eq!(s.settings.theme.as_ref(), Some(&light), "Custom opens on the Light colours");
        assert_eq!(s.form.theme_hex[Role::Card.index()].text, light.card);

        s.set_theme_color(Role::Accent, rune_kit::Hsv::from_hex("#ff0000").unwrap());
        assert_eq!(s.settings.theme.as_ref().unwrap().accent, "#ff0000");

        s.set_appearance(Appearance::Dark);
        assert_eq!(s.settings.look(), theme::Look::Dark);
        assert_eq!(s.settings.theme.as_ref().unwrap().accent, "#ff0000", "the custom theme is kept");
    }

    #[test]
    fn closing_settings_saves_a_project_key_still_being_typed() {
        let mut s = init();
        s.settings_open = true;
        s.form.project = rune::TextEdit::new("cas");
        s.close_settings();
        assert_eq!(s.settings.jira_project, "CAS");
        assert!(!s.settings_open);

        s.form.project = rune::TextEdit::new("not a key!");
        s.close_settings();
        assert_eq!(s.settings.jira_project, "CAS", "an invalid key isn't saved");
        assert_eq!(s.form.project.text, "CAS", "the field goes back to the saved key");
    }

    #[test]
    fn sync_failure_keeps_tickets_and_shows_the_error() {
        let mut rt = runtime(scene_board);
        let n = rt.state.tickets.len();
        rt.state.apply(Event::Syncing(Source::Jira));
        rt.state.apply(Event::Syncing(Source::GitHub));
        rt.state.apply(Event::Failed(Source::Jira, "offline".into()));
        assert_eq!(rt.state.tickets.len(), n);
        assert_eq!(rt.state.jira.error.as_deref(), Some("offline"));
        assert!(!rt.state.jira.syncing);
        assert!(rt.state.github.syncing, "one source failing leaves the other alone");
    }

    #[test]
    fn a_ticket_in_needs_me_leads_to_its_pr() {
        let mut rt = runtime(scene_board);
        // LUM-248's PR has failing CI, so the ticket sits in Needs me; its detail lists the PR.
        let click = |rt: &mut Runtime<State>, key: &str| {
            let (x, y) = rt.find(key).unwrap_or_else(|| panic!("{key} on screen"));
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            for _ in 0..30 {
                rt.frame(1.0 / 60.0);
            }
        };
        assert!(rt.find("lumen-labs/lumen#8994").is_none(), "no PR cards on the board");
        click(&mut rt, "LUM-248");
        assert!(rt.find("detail-pr-lumen-labs/lumen#8994").is_some(), "the detail lists the PR");
        click(&mut rt, "detail-pr-lumen-labs/lumen#8994");
        assert_eq!(rt.state.selected.as_deref(), Some("LUM-248"), "opening the PR leaves the ticket selected");
        assert_eq!(rt.take_url_requests(), ["https://github.com/lumen-labs/lumen/pull/8994"]);
    }

    #[test]
    fn show_others_toggle_reveals_their_tickets() {
        let mut rt = runtime(|s| {
            scene_board(s);
            s.tickets.push(Ticket { key: "LUM-0".into(), mine: false, ..view::fixtures().remove(0) });
        });
        assert!(rt.find("LUM-0").is_none(), "off by default");
        let (x, y) = rt.find("show-others").expect("toggle in the toolbar");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        assert!(rt.state.show_others);
        assert!(rt.find("LUM-0").is_some());
    }

    #[test]
    fn notes_add_toggle_delete_from_the_sidebar() {
        let mut rt = runtime(scene_board);
        let before = rt.state.notes.len();
        rt.update(|s, _| s.add_note("call the bank"));
        // Let the new row's entrance and the list's shift settle before clicking it.
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        let id = rt.state.notes.iter().find(|n| n.text == "call the bank").unwrap().id;
        assert_eq!(rt.state.notes.len(), before + 1);
        let tap = |rt: &mut Runtime<State>, key: String| {
            let (x, y) = rt.find(&key).unwrap_or_else(|| panic!("{key} on screen"));
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            for _ in 0..10 {
                rt.frame(1.0 / 60.0);
            }
        };
        tap(&mut rt, format!("note-done-{id}"));
        assert!(rt.state.notes.iter().find(|n| n.id == id).unwrap().done);
        tap(&mut rt, format!("note-delete-{id}"));
        assert_eq!(rt.state.notes.len(), before);
    }

    #[test]
    fn a_ticket_detail_pr_has_a_one_click_open_button() {
        let mut rt = runtime(scene_detail);
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        let (x, y) = rt.find("open-pr-lumen-labs/lumen#8985").expect("open button on the PR row");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(rt.state.selected.as_deref(), Some("LUM-268"), "opening the PR doesn't also select it");
    }

    #[test]
    fn details_link_to_the_feature_env() {
        // Feature envs are cas-shield's; the fixtures' repo isn't.
        let rt = runtime(|s| {
            scene_detail(s);
            s.prs.iter_mut().for_each(|p| p.repo = model::FEATURE_ENV_REPO.into());
        });
        assert!(rt.find("open-env-sam4").is_some(), "LUM-268's PR is on feature/sam4");
    }

    #[test]
    fn a_ticket_leaving_the_sprint_closes_its_detail() {
        let mut rt = runtime(scene_detail);
        rt.state.apply(Event::Tickets { tickets: vec![], at: 1 });
        assert_eq!(rt.state.selected, None);
        assert!(!rt.state.inspector.is_open());
    }

    #[test]
    fn first_run_shows_setup_until_jira_and_github_are_picked() {
        let mut rt = runtime(|_| {});
        assert!(rt.find("setup").is_some() && rt.find("board").is_none());
        rt.update(|s, _| s.got_sites(view::site_fixtures()));
        assert_eq!(rt.state.settings.jira_site.as_deref(), Some("https://lumen.atlassian.net"), "the first site is suggested");
        rt.update(|s, _| {
            s.got_accounts(Ok(vec![
                sources::github::Account { login: "work".into(), active: true },
                sources::github::Account { login: "personal".into(), active: false },
            ]))
        });
        assert_eq!(rt.state.settings.github_account.as_deref(), Some("work"), "gh's active account is suggested");
        rt.frame(1.0 / 60.0);
        let (x, y) = rt.find("finish-setup").expect("finish button");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.state.settings.ready());
        assert!(rt.find("board").is_some());
    }

    #[test]
    fn suggestions_never_replace_a_choice() {
        let mut rt = runtime(scene_board);
        rt.update(|s, _| {
            s.got_sites(vec![sources::jira::Site { url: "https://other.atlassian.net".into(), name: "other".into(), cloud_id: "x".into() }]);
            s.got_accounts(Ok(vec![sources::github::Account { login: "someone".into(), active: true }]));
        });
        assert_eq!(rt.state.settings.jira_site.as_deref(), Some("https://lumen.atlassian.net"));
        assert_eq!(rt.state.settings.github_account.as_deref(), Some("samrivera"));
    }

    #[test]
    fn settings_open_from_the_toolbar_and_close_from_the_top_right() {
        let mut s = init();
        scene_board(&mut s);
        let mut rt = Runtime::new(s, view::view, (1480.0, 2600.0), Env { system_dark: true, scale: 2.0 });
        rt.frame(0.0);
        let tap = |rt: &mut Runtime<State>, key: &str| {
            let (x, y) = rt.find(key).unwrap_or_else(|| panic!("{key} on screen"));
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            for _ in 0..10 {
                rt.frame(1.0 / 60.0);
            }
        };
        tap(&mut rt, "open-settings");
        assert!(rt.state.settings_open && rt.find("setup-columns").is_some(), "opens on Customisation");
        assert!(rt.find("setup-jira").is_none());
        let (x, y) = rt.find("segment1").expect("Connections tab");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.find("setup-jira").is_some() && rt.find("setup-columns").is_none());
        assert!(rt.find("settings-done").is_none(), "no Done button: changes save as they're made");
        tap(&mut rt, "settings-close");
        assert!(!rt.state.settings_open && rt.find("board").is_some());
    }

    #[test]
    fn a_column_override_moves_the_card() {
        let mut rt = runtime(scene_board);
        assert!(rt.find("col-doing-list").is_some());
        // LUM-871 is Awaiting Testing: Waiting by default.
        let in_col = |rt: &Runtime<State>, col: model::Column| {
            model::board(&rt.state.tickets, &rt.state.prs, &rt.state.board_sessions(), false, &rt.state.settings.columns)
                .into_iter()
                .find(|(c, _)| *c == col)
                .is_some_and(|(_, cards)| cards.iter().any(|c| c.ticket.key == "LUM-871"))
        };
        assert!(in_col(&rt, model::Column::Waiting));
        rt.update(|s, _| s.update_settings(|x| { x.columns.insert("awaiting testing".into(), model::Column::Doing); }));
        assert!(in_col(&rt, model::Column::Doing));
    }

    #[test]
    fn calendar_off_hides_today() {
        let mut rt = runtime(scene_board);
        assert!(rt.find("today").is_some());
        rt.update(|s, _| s.update_settings(|x| x.calendar = false));
        rt.frame(1.0 / 60.0);
        assert!(rt.find("today").is_none());
    }
}
