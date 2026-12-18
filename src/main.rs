// `login.rs` calls ServiceManagement and allows it there; nothing else may.
#![deny(unsafe_code)]

mod agent;
mod agent_live;
mod auto_accept;
mod automations;
mod chat;
mod chat_features;
mod chime;
mod commits;
mod composer;
mod context;
mod dropzone;
mod editor;
mod fonts;
mod fullscreen;
mod history;
mod log;
mod master;
mod login;
mod model;
mod notifications;
mod pickers;
mod pr_suggest;
mod pr_watch;
mod queue;
mod quotes;
mod reactions;
mod review;
mod scenes;
mod settings;
mod setup;
mod shortcuts;
mod sounds;
mod sources;
mod subagents;
mod storage;
mod store;
mod sync;
mod terminal;
mod theme;
mod toasts;
mod update;
mod usage;
mod view;

use rune::{App, AppHandle, AppSpec, Chrome, KeyEvent, MenuItem, Tx};
use rune_kit::shell::PaneState;

use crate::model::{CalEvent, PullRequest, Ticket};
use crate::settings::Settings;
use crate::setup::Form;
use crate::sync::{Command, Event, Source};
// Tests across the crate set their state up from the scenes.
#[cfg(test)]
pub(crate) use crate::scenes::*;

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
    /// The pull requests' watches as the store has them (`pr_watch.rs`).
    pub watches: Vec<sources::pr_watch::Row>,
    /// The ticket the side pane shows. None while it shows a standalone session's chat.
    pub selected: Option<String>,
    /// The side pane: the selected ticket's detail and its session's chat, or a standalone
    /// session's chat (`pane_chat`).
    pub inspector: PaneState,
    /// The review beside the side pane's chat, and its line comments (`review/`).
    pub review: review::Review,
    /// Each session's terminals, shown as tabs in the review's pane, and the ports they serve
    /// (`terminal.rs`).
    pub terminals: terminal::Terminals,
    /// The copy button that last copied, by key, and when: it shows a check for `COPIED_FOR`.
    pub copied: Option<(String, std::time::Instant)>,
    /// The toast stack at the window's bottom right (`toasts.rs`).
    pub toasts: opencode_ui::toast::StatusToast<toasts::Action>,
    pub jira: SourceStatus,
    pub github: SourceStatus,
    /// Today's calendar events, by start.
    pub events: Vec<CalEvent>,
    pub calendar: SourceStatus,
    /// What the last OpenCode probe found. None until one answered (or while checking again).
    pub opencode: Option<sources::opencode::Status>,
    /// OpenCode sessions started from tickets, and the Start agent dialog.
    pub agents: agent::Agents,
    /// Master: creating its session, and who prompted its sessions (`master/`).
    pub master: master::Master,
    /// Scheduled automations and their runs, as the worker last read them (`automations.rs`).
    pub automations: automations::Automations,
    /// The Claude Code and Codex plan limits, and the toolbar's popover of them.
    pub usage: usage::Usage,
    /// Junction's own updates: master's, and builds agents asked for.
    pub updates: update::Updates,
    /// What Needs me held, for the chime when something new lands there.
    pub chime: chime::Chime,
    /// The meeting bells rung.
    pub bells: sounds::Bells,
    /// Meetings whose countdown card was dismissed, by event id: no card and no bells for them.
    /// Kept for the run.
    pub dismissed_meetings: std::collections::HashSet<String>,
    /// The board's width and the widget's height, as last laid out: the board ends above the
    /// widget where it would be under it (`view::under_widget`).
    pub board_w: f32,
    pub widget_h: f32,
    /// Where the toolbar's quiet update button would sit and what it has between, as last laid
    /// out (`update::Room`).
    pub update_room: update::Room,
    /// Unix seconds, refreshed every minute in `poll` for the countdown (fixed in scenes).
    pub now: i64,
    pub settings: Settings,
    /// Settings shows instead of the board (setup always does until `Settings::ready`).
    pub settings_open: bool,
    /// The Shortcuts dialog (⌘/) is open.
    pub shortcuts_open: bool,
    pub form: Form,
    /// AppKit restores the window frame from the last run once this is set (`rune_mac`).
    framed: bool,
    /// The UI's own connection, for settings and what the UI writes itself. None in headless runs and tests.
    db: Option<store::Store>,
    link: Option<sync::Link>,
}

impl State {
    /// Opens or closes the Shortcuts dialog (⌘/).
    pub fn toggle_shortcuts(&mut self) {
        self.shortcuts_open = !self.shortcuts_open;
    }

    /// The ticket the detail pane shows.
    pub fn selection(&self) -> Option<&Ticket> {
        let id = self.selected.as_deref()?;
        self.tickets.iter().find(|t| t.key == id)
    }

    /// Folds or unfolds a section of the list layout.
    pub fn toggle_fold(&mut self, col: model::Column) {
        self.update_settings(|s| match s.folded.iter().position(|c| *c == col) {
            Some(i) => {
                s.folded.remove(i);
            }
            None => s.folded.push(col),
        });
    }

    /// Writes through the UI's store connection, when there is one.
    fn persist(&self, f: impl FnOnce(&store::Store) -> rusqlite::Result<()>) {
        if let Some(db) = &self.db
            && let Err(e) = f(db)
        {
            crate::log::error(format_args!("saving failed: {e}"));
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

    /// Sizes the side pane as it was last dragged.
    fn restore_pane_widths(&mut self) {
        if let Some(w) = self.settings.pane_width {
            self.inspector.set_width(w);
        }
    }

    /// Saves the side pane's width once a drag on its edge (or a double-click resetting it) ends:
    /// the chat's, without the review beside it (`review/`).
    fn save_pane_widths(&mut self) {
        if self.inspector.is_resizing() {
            return;
        }
        let w = Some(self.chat_pane_width());
        if self.settings.pane_width.or(Some(self.inspector.default_width())) != w {
            self.update_settings(|st| st.pane_width = w);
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
            // The pane's chat is one of the ticket's sessions (`pane_chat`).
            self.selected = Some(key.to_string());
            self.inspector.set_open(true);
        }
        self.sync_agent_focus();
    }

    /// A press on a ticket's card or list row: `select`, then its chat's composer takes focus.
    /// The arrow keys' walk selects without it, so they keep walking the board.
    pub fn press_ticket(&mut self, key: &str) {
        self.select(key);
        self.focus_composer();
    }

    /// Whether a sync worker runs (not in headless runs and tests).
    pub fn has_worker(&self) -> bool {
        self.link.is_some()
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
            Event::JiraMayWrite(may) => self.form.jira_may_write = may,
            Event::TicketMoved { key, status, result } => self.ticket_moved(key, status, result),
            Event::JiraSites(sites) => {
                self.jira.signing_in = false;
                self.jira.needs_sign_in = false;
                self.got_sites(sites);
            }
            Event::GhAccounts(accounts) => self.got_accounts(accounts),
            Event::OpenCode(status) => {
                self.opencode = Some(status);
                self.refresh_menus_server();
                self.master_probed();
            }
            Event::OpenCodeCli(cli) => self.form.opencode_cli = Some(cli),
            Event::OpenCodeInstalled(result) => self.opencode_installed(result),
            Event::AgentSessions { seq, sessions } => self.got_agent_sessions(seq, sessions),
            Event::TitleGenerated { session, result } => {
                self.agents.live.generating.remove(&session);
                match result {
                    Ok(title) => self.toast_succeed("Title regenerated", title),
                    Err(e) => self.toast_fail("Couldn't regenerate the title", e),
                }
            }
            Event::Exported(result) => match result {
                Ok(path) => self.toast_saved("Session exported", &path),
                Err(e) => self.toast_fail("Couldn't export the session", e),
            },
            Event::DeleteFailed { title, error } => self.toast_fail(format!("Couldn't delete {title}"), error),
            Event::AgentFailed { ticket_key, what, error } => self.agent_failed(ticket_key, what, error),
            Event::MasterFailed(error) => self.master_failed(error),
            Event::Models(models) => self.got_models(*models),
            Event::ServiceSessions(list) => self.agents.service_sessions = Some(list),
            Event::Editors(found) => self.form.editors = Some(found),
            Event::MonoFonts(found) => self.form.mono_fonts = Some(found),
            Event::SessionFolders(usage) => self.form.session_folders = Some(usage),
            Event::Purged(purged) => self.purged_session_folders(purged),
            Event::Usage(p, result) => self.got_usage(p, result),
            Event::Live(e) => self.got_live(e),
            Event::Git(done) => self.got_git(done),
            Event::Attached(to, read) => self.attached(to, read),
            Event::Update(u) => self.got_update(u),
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
            Event::PrWatch(rows) => self.watches = rows,
            Event::Automations(snap) => self.got_automations(*snap),
            Event::AutomationDone(d) => self.automation_done(d),
            Event::AutomationEnded(e) => self.automation_ended(*e),
            Event::PrWoke(woken) => {
                for (session, why) in woken {
                    self.master_prompted(&session, crate::master::wake::Prompter::PrWatch(why));
                }
            }
            Event::Prs { prs, at } => {
                self.prs = prs;
                self.github = SourceStatus { last_ok: Some(at), ..SourceStatus::default() };
                self.keep_selection_valid();
            }
            Event::Failed(src, msg) => {
                // Only as it starts failing: retries of a sync that's down stay quiet.
                if self.status(src).error.is_none() {
                    self.sound(sounds::Sound::Error);
                }
                let st = self.status(src);
                st.syncing = false;
                st.signing_in = false;
                st.error = Some(msg);
            }
        }
    }
}

/// How long a copy button shows its check.
const COPIED_FOR: std::time::Duration = std::time::Duration::from_millis(1500);

/// Junction's items in the app menu. `login` rebuilds the menu when its check changes.
pub fn menu(handle: AppHandle<State>) -> Vec<MenuItem<State>> {
    let mut items = vec![
        MenuItem::new("Settings…", |s: &mut State, _| s.open_settings())
            .id("settings")
            .key_equivalent("cmd+comma".parse().expect("valid accelerator")),
    ];
    if login::bundled() {
        items.push(login::menu_item(handle));
        items.push(
            MenuItem::new("Check for Updates…", |s: &mut State, _| {
                s.settings_open = false;
                s.updates.open = true;
                s.check_updates();
            })
            .id("check-updates"),
        );
    }
    let accel = |s: &str| s.parse().expect("valid accelerator");
    items.extend([
        MenuItem::new("Keyboard Shortcuts", |s: &mut State, _| s.toggle_shortcuts())
            .id("shortcuts")
            .menu("Help")
            .key_equivalent(accel("cmd+slash")),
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
        shortcuts_open: false,
        tickets: Vec::new(),
        prs: Vec::new(),
        watches: Vec::new(),
        selected: None,
        copied: None,
        toasts: Default::default(),
        // Wide enough for the chat under the ticket's detail.
        inspector: PaneState::new(640.0).range(review::NARROW_RANGE.0, review::NARROW_RANGE.1).collapsed(),
        review: review::Review::default(),
        terminals: terminal::Terminals::default(),
        jira: SourceStatus::default(),
        github: SourceStatus::default(),
        events: Vec::new(),
        calendar: SourceStatus::default(),
        opencode: None,
        agents: agent::Agents::default(),
        master: master::Master::default(),
        automations: automations::Automations::default(),
        usage: usage::Usage::default(),
        updates: update::Updates::default(),
        chime: chime::Chime::default(),
        bells: sounds::Bells::default(),
        dismissed_meetings: Default::default(),
        board_w: 0.0,
        widget_h: 0.0,
        update_room: Default::default(),
        now: chrono::Utc::now().timestamp(),
        framed: false,
        db: None,
        link: None,
    };
    if live() {
        match store::Store::open(&store::default_path()) {
            Ok(db) => {
                s.tickets = db.tickets().unwrap_or_default();
                s.prs = db.prs().unwrap_or_default();
                s.watches = db.pr_watch_rows().unwrap_or_default();
                s.agents = agent::Agents::loaded(db.agent_sessions().unwrap_or_default());
                s.agents.live.marked_unread = agent_live::marked_unread(&db);
                s.agents.commits.list = db.pending_commits().unwrap_or_default();
                s.agents.prs.list = db.pending_prs().unwrap_or_default();
                s.agents.reactions = reactions::Reactions::loaded(db.reactions().unwrap_or_default());
                s.terminals.ports = db.session_ports().unwrap_or_default().into_iter().collect();
                // Yesterday's cached agenda isn't today's.
                let today = chrono::Local::now().date_naive();
                s.events = db
                    .events()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|e| chrono::DateTime::from_timestamp(e.end, 0).is_some_and(|t| t.with_timezone(&chrono::Local).date_naive() >= today))
                    .collect();
                if let Some(json) = db.setting(settings::STORE_KEY).ok().flatten() {
                    let (loaded, dropped) = Settings::parse(&json);
                    if !dropped.is_empty() {
                        // The next save writes defaults over these: keep what was stored.
                        crate::log::error(format_args!("settings fields didn't read, using defaults: {}", dropped.join(", ")));
                        if let Err(e) = db.set_setting(settings::BACKUP_KEY, &json) {
                            crate::log::error(format_args!("backing up settings: {e}"));
                        }
                    }
                    s.settings = loaded;
                }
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
    s.review.pane.diff_mode = if s.settings.review_split { rune_kit::diff::DiffMode::Split } else { rune_kit::diff::DiffMode::Unified };
    s
}

fn setup(s: &mut State, wake: rune::Waker) {
    s.agents.live.view.setup(wake.clone(), !live());
    s.agents.live.menus.set_waker(wake.clone());
    s.agents.live.find.set_waker(wake.clone());
    s.agents.live.quotes.set_waker(wake.clone());
    s.review.set_waker(wake.clone());
    s.agents.live.waker = Some(wake.clone());
    if !live() {
        return;
    }
    storage::configure();
    s.agents.live.menus.prompts = opencode_feature_composer_input::prompt_history::PromptHistory::load(true);
    match store::Store::open(&store::default_path()) {
        Ok(db) => s.link = Some(sync::spawn(db, wake, s.settings.clone())),
        Err(e) => s.jira.error = Some(format!("cache: {e}")),
    }
    s.refresh_setup();
    s.watch_agents();
    // After the live thread hears of the sessions, so the chat it reopens is followed.
    s.restore_after_update();
}

fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    if live() && !s.framed {
        s.framed = rune_mac::remember_frame(WINDOW_NAME);
        if !s.framed {
            tx.wake_after(std::time::Duration::from_millis(100));
        }
    }
    s.save_pane_widths();
    s.save_accent_if_rested(tx);
    fonts::apply(s.settings.mono_font.as_deref(), tx);
    let mut copied_changed = false;
    if let Some((_, at)) = &s.copied {
        match COPIED_FOR.checked_sub(at.elapsed()) {
            Some(left) if !left.is_zero() => tx.wake_after(left),
            _ => {
                s.copied = None;
                copied_changed = true;
            }
        }
    }
    // The detail pane opens and closes in several places: focus follows it here too.
    s.sync_agent_focus();
    let chat_changed = chat::poll(s, now, tx) | review::poll(s, tx) | terminal::poll(s, tx) | notifications::poll(s, tx) | copied_changed | update::poll(s, tx) | toasts::poll(s, now, tx);
    let Some(link) = &s.link else { return chat_changed };
    let events: Vec<Event> = link.events.try_iter().collect();
    let mut changed = chat_changed || !events.is_empty();
    for ev in events {
        s.apply(ev);
    }
    chime::poll(s);
    sounds::poll(s);
    // The countdown moves a minute at a time: wake at the next minute boundary.
    // Run times ("Running for 12s", "Running for 11m") tick each second for a minute, then a minute into each run.
    let unix = chrono::Utc::now().timestamp();
    let (runs_before, _) = s.run_times();
    if unix / 60 != s.now / 60 {
        changed = true;
    }
    s.now = unix;
    let (runs, next_run) = s.run_times();
    changed |= runs != runs_before;
    let wall = std::time::Duration::from_secs((60 - unix % 60) as u64);
    tx.wake_after(next_run.map_or(wall, |next| next.min(wall)));
    changed
}

fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    // Settings' editor picker's menu takes its keys (arrows, Return, Escape) first.
    if s.settings_open && opencode_ui::popup::PopupHost::popup(s).is_open() && opencode_ui::popup::key(s, ev, tx) {
        return true;
    }
    // A clip full screen takes its keys over everything behind it.
    if fullscreen::key(s, ev, tx) {
        return true;
    }
    if ev.is_command('/') {
        s.toggle_shortcuts();
        return true;
    }
    // The Shortcuts dialog takes Escape over the chat, Settings and the board behind it.
    if ev.key == rune::Key::Escape && s.shortcuts_open {
        s.shortcuts_open = false;
        return true;
    }
    if toasts::key(s, ev, tx) || chat::on_key(s, ev, tx) || auto_accept::key(s, ev, tx) || review::key(s, ev, tx) || terminal::key(s, ev, tx) {
        return true;
    }
    if ev.is_command(',') {
        s.shortcuts_open = false;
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
    if ev.is_command('n') && !s.settings_open && s.agents.dialog.is_none() && s.settings.opencode {
        s.open_new_session();
        return true;
    }
    if rune::Keybind::new(master::SHORTCUT).matches(ev) && !s.settings_open && s.agents.dialog.is_none() && s.settings.opencode {
        s.open_master();
        return true;
    }
    // The board's keys: arrows walk the cards, Escape closes the detail. A text field has
    // taken its own keys before these arrive; a dialog or Settings keeps them.
    let on_board = !s.settings_open && !s.shortcuts_open && s.agents.dialog.is_none() && ev.mods == rune::Mods::default();
    if on_board {
        let step = match ev.key {
            rune::Key::Up => Some((0, -1)),
            rune::Key::Down => Some((0, 1)),
            rune::Key::Left => Some((-1, 0)),
            rune::Key::Right => Some((1, 0)),
            _ => None,
        };
        if let Some((dx, dy)) = step {
            return s.step_selection(dx, dy);
        }
        if ev.key == rune::Key::Escape && s.inspector.is_open() {
            s.inspector.set_open(false);
            s.sync_agent_focus();
            return true;
        }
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
    false
}

/// The main window's saved-frame name.
const WINDOW_NAME: &str = "Junction";
const DEFAULT_SIZE: (f32, f32) = (1480.0, 880.0);

fn main() {
    // The staged build run as Restart's `--apply-update` helper: it installs and exits here,
    // before AppKit starts (`self_update::hand_off`).
    rune_update::macos::run_if_asked(|| None);
    // A staged build's warm run (`self_update::warm`) exits here; then the update helper hears
    // `main` was reached, the launch runs at foreground priority, and the executable's pages are
    // read ahead from the last launch's record (in Junction's caches).
    let caches = sources::self_update::caches();
    rune::handoff::Handoff::new().cache_dir(&caches).init();
    // A relaunch by `scripts/install-app` while Junction isn't in front stays behind.
    rune_mac::launch();
    fonts::declare_weights();
    let size = if live() { rune_mac::saved_size(WINDOW_NAME).unwrap_or(DEFAULT_SIZE) } else { DEFAULT_SIZE };
    let chrome = Chrome { full_size_content: true, traffic_lights: Some((16.0, 25.0)), drag_regions: true };
    let main_spec = AppSpec {
        scenes: scenes::ALL,
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(on_key),
        min_size: Some((960.0, 560.0)),
        fonts: fonts::fonts(),
        families: fonts::FAMILIES,
        ..AppSpec::new("Junction", size, init, view::view)
    };
    // Closing the board hides it and keeps the app (its agents' notifications too) running; the
    // Dock icon brings it back.
    // The input method's text goes to the terminal that has the keyboard (`terminal.rs`).
    let mut main_app = App::new(main_spec).chrome(chrome).keep_running().on_ime(terminal::ime);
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
        crate::log::error(format_args!("app icon: {e}"));
    }

    main_app.run();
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
    fn arrows_walk_the_board_and_escape_closes_the_detail() {
        let mut s = init();
        scene_board(&mut s);
        let order = s.walk_order();
        assert!(order.len() > 1, "cards in more than one column");
        assert!(s.step_selection(0, 1));
        assert_eq!(s.selected.as_deref(), Some(order[0][0].as_str()), "the first card");
        assert!(s.inspector.is_open());
        s.step_selection(1, 0);
        assert_eq!(s.selected.as_deref(), Some(order[1][0].as_str()), "the next column");
        s.step_selection(-1, 0);
        s.step_selection(-1, 0);
        assert_eq!(s.selected.as_deref(), Some(order[0][0].as_str()), "clamped at the first column");
        if order[0].len() > 1 {
            s.step_selection(0, 1);
            assert_eq!(s.selected.as_deref(), Some(order[0][1].as_str()));
        }
        let mut tx = rune::Tx::default();
        assert!(on_key(&mut s, &rune::KeyEvent { key: rune::Key::Escape, mods: Default::default() }, &mut tx));
        assert!(!s.inspector.is_open());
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

    /// A click on the element keyed `key`, then a few frames.
    fn tap(rt: &mut Runtime<State>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("{key} on screen"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
    }

    fn settle(rt: &mut Runtime<State>) {
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
    }

    fn prompts(s: &State) -> Vec<String> {
        let t = s.agents.live.transcript().expect("a transcript");
        let shown = t.visible_len(history::session_revert(s, "ses_2"));
        t.messages[..shown].iter().filter_map(|m| match m {
            opencode_kit::model::Message::User { text, .. } => Some(text.to_string()),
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
        let ids: Vec<&str> = s.agents.live.transcript().unwrap().messages.iter().map(|m| m.id()).collect();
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
        let vis = |rt: &rune::Runtime<State>, key: &str| rt.state.settings.model_visibility.get(key).copied();
        assert_eq!(vis(&rt, "opencode/kestrel-free"), None, "listed after the seeding: no switch");
        let models = rt.state.agents.models.clone().unwrap().unwrap();
        let shown = |rt: &rune::Runtime<State>, key: &str| models.list.iter().find(|m| m.key() == key).unwrap().shown(&rt.state.settings.model_visibility);
        assert!(!shown(&rt, "opencode/kestrel-free"), "so it's hidden, though Desktop would show it");

        press(&mut rt, "model-claude-agent/opus");
        assert_eq!(vis(&rt, "claude-agent/opus"), Some(false), "hidden");
        press(&mut rt, "model-claude-agent/opus");
        assert_eq!(vis(&rt, "claude-agent/opus"), Some(true), "shown again");

        press(&mut rt, "models-all-openai");
        let openai: Vec<bool> = ["gpt-6.2-sol", "gpt-6.2-astra", "gpt-5.6-luna"].iter().map(|id| shown(&rt, &format!("openai/{id}"))).collect();
        assert_eq!(openai, [true, true, true], "Show all, as one was hidden");

        press(&mut rt, "models-reset");
        assert!(models.list.iter().all(|m| shown(&rt, &m.key()) == m.shown_by_default), "Desktop's default list");
        assert!(rt.find("models-reset").is_none(), "nothing to reset");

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
    fn the_tickets_chat_fills_its_pane_and_its_tabs_switch_it() {
        let mut rt = runtime(scene_agents);
        settle(&mut rt);
        assert!(rt.find("detail-chat").is_some(), "the ticket's detail shows a session's chat");
        let (x, y) = rt.find("chat-ses_2").expect("ses_2's tab");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(&mut rt);
        assert_eq!(rt.state.agents.live.focused.as_deref(), Some("ses_2"));
        assert!(rt.find("close-chat").is_none(), "the detail's close closes it all");

        let (x, y) = rt.find("close-detail").expect("the detail's close button");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(&mut rt);
        assert!(!rt.state.inspector.is_open());
        assert_eq!(rt.state.agents.live.focused, None);
        rt.state.select("LUM-268");
        assert_eq!(rt.state.pane_chat().map(|a| a.id.as_str()), Some("ses_2"), "the ticket reopens on the session last shown");
    }

    #[test]
    fn a_right_click_marks_a_session_unread_until_its_chat_opens() {
        use crate::model::SessionState;
        let mut rt = runtime(scene_board);
        settle(&mut rt);
        let (x, y) = rt.find("session-ses_t4").expect("the idle standalone session under Sessions");
        rt.pointer_move(x, y);
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
        settle(&mut rt);
        assert!(rt.popup_menu().is_some(), "its menu opened");
        rt.resolve_popup(Some("unread")).unwrap();
        settle(&mut rt);
        assert_eq!(rt.state.session_state("ses_t4"), Some(SessionState::Finished), "green again");

        let (x, y) = rt.find("session-ses_t4").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(&mut rt);
        assert_eq!(rt.state.session_state("ses_t4"), Some(SessionState::Idle), "opening it reads it");
    }

    #[test]
    fn a_sessions_menu_takes_one_over_from_master_or_hands_one_to_it() {
        use crate::model::Owner;
        let mut rt = runtime(scenes::scene_master);
        settle(&mut rt);
        let pick = |rt: &mut Runtime<State>, key: &str, item: &str| {
            let (x, y) = rt.find(key).unwrap_or_else(|| panic!("{key}"));
            rt.pointer_move(x, y);
            rt.secondary_down(x, y);
            rt.secondary_up(x, y);
            settle(rt);
            assert!(rt.popup_menu().is_some(), "its menu opened");
            rt.resolve_popup(Some(item)).unwrap();
            settle(rt);
        };
        pick(&mut rt, "session-ses_m1", "take-over");
        let owner = |rt: &Runtime<State>, id: &str| rt.state.agents.sessions.iter().find(|a| a.id == id).unwrap().owner;
        assert_eq!(owner(&rt, "ses_m1"), Owner::User, "mine now");
        assert!(rt.find("session-ses_m1").is_some(), "listed with my own sessions");
        pick(&mut rt, "session-ses_t4", "hand");
        assert_eq!(owner(&rt, "ses_t4"), Owner::ByMaster);
    }

    #[test]
    fn masters_own_session_cant_be_disconnected_or_deleted() {
        let mut rt = runtime(scenes::scene_master);
        settle(&mut rt);
        let id = rt.state.master_session().expect("the scene records Master").id.clone();
        rt.state.open_chat(&id);
        settle(&mut rt);
        assert_eq!(rt.state.agents.live.focused.as_deref(), Some(id.as_str()), "its chat is open");
        assert!(rt.find("disconnect-chat").is_none(), "no Disconnect in its header");
        rt.state.ask_disconnect(&id, crate::agent::DisconnectFrom::Chat);
        rt.state.ask_delete(&id);
        assert_eq!((rt.state.agents.confirm_disconnect.clone(), rt.state.agents.confirm_delete.clone()), (None, None));
        rt.state.disconnect_agent(&id);
        rt.state.delete_session(&id);
        assert!(rt.state.master_session().is_some(), "still recorded");
    }

    #[test]
    fn settings_approves_pauses_and_deletes_automations_asking_first() {
        let mut rt = runtime(scenes::scene_settings_automations);
        settle(&mut rt);
        let press = |rt: &mut Runtime<State>, key: &str| {
            let (x, y) = rt.find(key).unwrap_or_else(|| panic!("{key}"));
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            settle(rt);
        };
        assert!(rt.find("automation-pause-1").is_none(), "a pending one can only be approved");
        press(&mut rt, "automation-approve-1");
        assert!(rt.state.automations.busy.contains(&1), "its buttons wait for the job");
        rt.state.automation_done(sources::automations::Done { id: 1, name: "Ticket reproduction triage".into(), result: Ok("Approved: it runs on its schedule".into()) });
        assert!(rt.state.automations.busy.is_empty());
        assert_eq!(rt.state.toasts.current().map(|t| t.title.as_str()), Some("Approved: it runs on its schedule"));
        press(&mut rt, "automation-delete-2");
        assert_eq!(rt.state.automations.confirm_delete, Some(2), "asks first");
        assert!(!rt.state.automations.busy.contains(&2), "nothing sent yet");
        press(&mut rt, "automation-delete-confirm-2");
        assert!(rt.state.automations.busy.contains(&2) && rt.state.automations.confirm_delete.is_none());
        rt.state.settings_open = true;
        settle(&mut rt);
        press(&mut rt, "automation-run-ses_aut_2_3");
        assert!(!rt.state.settings_open, "a run opens out of Settings");
        assert_eq!(rt.state.agents.live.focused.as_deref(), None, "not recorded in this scene: nothing to open");
    }

    #[test]
    fn an_automations_finished_run_is_quiet_and_a_new_pending_one_is_a_toast() {
        let mut rt = runtime(scenes::scene_automations);
        settle(&mut rt);
        let s = &mut rt.state;
        assert_eq!(s.automation_notice("session.execution.succeeded", "ses_aut_2_3", "ses_aut_2_3"), Some(true), "finished: quiet");
        assert_eq!(s.automation_notice("session.execution.failed", "ses_aut_3_3", "ses_aut_3_3"), Some(false), "failed: I hear of it");
        assert_eq!(s.automation_notice("permission.asked", "ses_aut_3_3", "ses_aut_3_3"), Some(false), "a permission waits on me");
        assert_eq!(s.automation_notice("session.execution.succeeded", "ses_m1", "ses_m1"), None, "not a run");
        let mut snap = s.automations.snap.clone();
        s.got_automations(snap.clone());
        snap.automations.push(sources::automations::Automation { id: 9, name: "Release notes".into(), prompt: "p".into(), state: "active".into(), ..Default::default() });
        s.got_automations(snap);
        assert_eq!(s.toasts.current().map(|t| t.title.as_str()), Some("Automation waiting for your approval"));
    }

    #[test]
    fn a_standalone_session_takes_the_pane_alone() {
        let mut rt = runtime(scene_agent_standalone);
        rt.state.select("LUM-268");
        settle(&mut rt);
        assert!(rt.state.inspector.is_open() && rt.state.pane_chat().is_none(), "the ticket has no session of its own");
        let id = rt.state.agents.sessions[0].id.clone();
        let (x, y) = rt.find(&format!("session-{id}")).expect("the standalone session under Sessions");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(&mut rt);
        assert!(rt.state.inspector.is_open() && rt.state.selected.is_none(), "no ticket, so no detail");
        assert!(rt.find("close-chat").is_some());
        assert_eq!(rt.state.agents.live.focused.as_deref(), Some(id.as_str()));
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
        assert_eq!(s.settings.pane_width, None, "untouched panes save nothing");
        s.inspector.drag_to(800.0);
        s.save_pane_widths();
        assert_eq!(s.settings.pane_width, Some(800.0));

        let mut next = init();
        next.settings = s.settings.clone();
        next.restore_pane_widths();
        assert_eq!(next.inspector.width(), 800.0);
        assert!(!next.inspector.is_open(), "restoring a width doesn't open the detail pane");
    }

    #[test]
    fn the_accent_picker_follows_the_theme_until_one_is_picked() {
        use theme::Appearance;
        let mut s = init();
        s.set_appearance(Appearance::Light);
        let own = rune_kit::Hsv::from_color(theme::kit(&s.settings.look()).c.bg_accent).hex();
        assert_eq!(s.form.accent_hex.text, own, "the picker opens on the theme's own accent");

        let mut tx = rune::Tx::default();
        s.set_accent(rune_kit::Hsv::from_hex("#ff0000").unwrap(), &mut tx);
        assert_eq!(s.settings.accent.as_deref(), Some("#ff0000"));
        assert!(s.form.accent_unsaved.is_some(), "saved once the picker rests");
        s.form.accent_unsaved = Some(std::time::Instant::now() - std::time::Duration::from_secs(1));
        s.save_accent_if_rested(&mut tx);
        assert!(s.form.accent_unsaved.is_none());

        s.set_appearance(Appearance::Dark);
        assert_eq!(s.settings.accent.as_deref(), Some("#ff0000"), "the accent is kept across appearances");
        s.reset_accent();
        assert_eq!(s.settings.accent, None);
        let own = rune_kit::Hsv::from_color(theme::kit(&s.settings.look()).c.bg_accent).hex();
        assert_eq!(s.form.accent_hex.text, own);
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
    fn cmd_slash_toggles_the_shortcuts_and_escape_closes_them() {
        let mut s = init();
        scene_board(&mut s);
        let mut tx = Tx::default();
        let cmd_slash = rune::KeyEvent { key: rune::Key::Command('/'), mods: rune::Mods { cmd: true, ..Default::default() } };
        assert!(on_key(&mut s, &cmd_slash, &mut tx));
        assert!(s.shortcuts_open);
        assert!(on_key(&mut s, &cmd_slash, &mut tx));
        assert!(!s.shortcuts_open);

        s.shortcuts_open = true;
        s.inspector.set_open(true);
        assert!(on_key(&mut s, &rune::KeyEvent { key: rune::Key::Escape, mods: Default::default() }, &mut tx));
        assert!(!s.shortcuts_open);
        assert!(s.inspector.is_open(), "Escape closes the dialog, not the ticket behind it");
    }

    #[test]
    fn settings_opens_on_its_first_page() {
        let mut s = init();
        s.open_settings_at(setup::SettingsPage::Models);
        s.open_settings();
        assert_eq!(s.form.page, setup::SettingsPage::Models, "already open, it stays on its page");
        s.close_settings();
        s.open_settings();
        assert_eq!(s.form.page, setup::SettingsPage::default());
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
    fn dragging_a_checkout_reorders_the_list() {
        let mut s = init();
        scene_connections(&mut s);
        s.form.page = setup::SettingsPage::Checkouts;
        let mut rt = Runtime::new(s, view::view, (1480.0, 880.0), Env { system_dark: true, scale: 2.0 });
        rt.frame(0.0);
        settle(&mut rt);
        let names = |s: &State| s.settings.checkouts.iter().map(|c| c.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&rt.state), ["lumen", "junction"]);
        let (x, y) = rt.find("checkout-grip-0").expect("the first checkout's grip");
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        for step in 1..=8 {
            // Past the second row's middle.
            rt.pointer_move(x, y + step as f32 * 12.0);
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(rt.state.form.checkout_order.target().map(|t| t.gap), Some(2), "it would land after the second");
        rt.pointer_up(x, y + 96.0);
        settle(&mut rt);
        assert_eq!(names(&rt.state), ["junction", "lumen"]);
        assert_eq!(rt.state.form.checkout_names.iter().map(|e| e.text.clone()).collect::<Vec<_>>(), ["junction", "lumen"], "the name fields follow");

        // A drag in a name field selects its text and leaves the order be.
        let (x, y) = rt.find("checkout-name-0").expect("the first checkout's name");
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        for step in 1..=8 {
            rt.pointer_move(x, y + step as f32 * 6.0);
            rt.frame(1.0 / 60.0);
        }
        rt.pointer_up(x, y + 48.0);
        settle(&mut rt);
        assert_eq!(names(&rt.state), ["junction", "lumen"]);
    }

    #[test]
    fn others_tickets_stay_off_the_board() {
        let rt = runtime(|s| {
            scene_board(s);
            s.tickets.push(Ticket { key: "LUM-0".into(), mine: false, ..view::fixtures().remove(0) });
        });
        assert!(rt.find("LUM-0").is_none());
        assert!(rt.find("show-others").is_none(), "no toggle");
    }

    #[test]
    fn a_ticket_detail_pr_opens_in_one_click() {
        let mut rt = runtime(scene_detail);
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        let (x, y) = rt.find("detail-pr-lumen-labs/lumen#8985").expect("the PR's row, which opens it");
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
        let rt = runtime(scene_detail_env);
        assert!(rt.find("open-env-sam4").is_some(), "LUM-268's PR is on feature/sam4");
        assert!(rt.find("copy-env-sam4").is_some(), "with a button copying its admin url");
    }

    #[test]
    fn a_ticket_leaving_the_sprint_closes_its_detail() {
        let mut rt = runtime(scene_detail);
        rt.state.apply(Event::Tickets { tickets: vec![], at: 1 });
        assert_eq!(rt.state.selected, None);
        assert!(!rt.state.inspector.is_open());
    }

    #[test]
    fn first_run_shows_setup_until_jira_github_and_opencode_are_ready() {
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
        // OpenCode 1 is installed: setup offers OpenCode 2 and waits for it.
        let cli = |version: &str| {
            let installed = sources::opencode_install::Installed { path: "/x/opencode".into(), version: version.into() };
            sources::opencode_install::Cli { installed: Some(installed), latest: Some("2.4.4".into()) }
        };
        rt.update(|s, _| s.apply(sync::Event::OpenCodeCli(cli("1.19.6"))));
        rt.frame(1.0 / 60.0);
        assert!(rt.find("opencode-install").is_some(), "an Update button");
        let (x, y) = rt.find("finish-setup").expect("finish button");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        assert!(!rt.state.settings.ready(), "OpenCode 1 doesn't finish setup");
        rt.update(|s, _| s.apply(sync::Event::OpenCodeInstalled(Ok(cli("2.4.4").installed.unwrap()))));
        rt.frame(1.0 / 60.0);
        assert!(rt.find("opencode-install").is_none(), "nothing to update");
        let (x, y) = rt.find("finish-setup").expect("finish button");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.state.settings.ready());
        assert!(rt.state.settings.opencode, "setup turns OpenCode on");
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
        let mut rt = runtime(scene_board);
        tap(&mut rt, "open-settings");
        assert!(rt.state.settings_open && rt.find("setup-theme").is_some(), "opens on Appearance");
        assert!(rt.find("board").is_some(), "a dialog over the board");
        assert!(rt.find("setup-jira").is_none());
        tap(&mut rt, "settings-page-jira");
        assert!(rt.find("setup-jira").is_some() && rt.find("setup-theme").is_none());
        assert!(rt.find("settings-done").is_none(), "no Done button: changes save as they're made");
        tap(&mut rt, "settings-dialog/header/close");
        assert!(!rt.state.settings_open && rt.find("settings-dialog").is_none());
    }

    #[test]
    fn the_settings_search_narrows_the_sidebar_and_shows_its_first_match() {
        let mut rt = runtime(scene_board);
        tap(&mut rt, "open-settings");
        rt.update(|s, _| s.form.search = rune::TextEdit::new("volume"));
        settle(&mut rt);
        assert!(rt.find("settings-page-notifications").is_some() && rt.find("settings-page-jira").is_none());
        assert!(rt.find("setup-sounds").is_some(), "the match shows without picking it");
        rt.update(|s, _| s.form.search = rune::TextEdit::new("zzz"));
        settle(&mut rt);
        assert!(rt.find("settings-page-notifications").is_none() && rt.find("setup-sounds").is_none());
    }

    #[test]
    fn a_column_override_moves_the_card() {
        let mut rt = runtime(scene_board);
        assert!(rt.find("col-doing-list").is_some());
        // LUM-871 is Awaiting Testing: Waiting by default.
        let in_col = |rt: &Runtime<State>, col: model::Column| {
            model::board(&rt.state.tickets, &rt.state.prs, &rt.state.board_sessions(), &rt.state.settings.columns)
                .into_iter()
                .find(|(c, _)| *c == col)
                .is_some_and(|(_, cards)| cards.iter().any(|c| c.ticket.key == "LUM-871"))
        };
        assert!(in_col(&rt, model::Column::Waiting));
        rt.update(|s, _| s.update_settings(|x| { x.columns.insert("awaiting testing".into(), model::Column::Doing); }));
        assert!(in_col(&rt, model::Column::Doing));
    }

    #[test]
    fn the_update_button_sits_in_the_middle_of_the_window_with_the_detail_open_or_not() {
        let mut rt = runtime(scenes::scene_update_available);
        rt.update(|s, _| s.updates.open = false);
        settle(&mut rt);
        let (x, _) = rt.find("open-update").expect("the update button");
        assert!((x - 740.0).abs() < 1.0, "centred in the 1480pt window, at {x}");
        rt.update(|s, _| {
            s.selected = Some("LUM-268".into());
            s.inspector.set_open(true);
        });
        settle(&mut rt);
        let (x, _) = rt.find("open-update").expect("the update button");
        assert!((x - 740.0).abs() < 2.0, "still centred with the detail open, at {x}");
    }

    #[test]
    fn the_quiet_update_button_is_left_out_where_it_wont_fit_between_the_toolbars_controls() {
        let mut rt = runtime(scenes::scene_board);
        settle(&mut rt);
        assert!(rt.find("open-update").is_some(), "room on the board's toolbar");
        let mut rt = runtime(scenes::scene_review);
        settle(&mut rt);
        assert!(!rt.state.update_room.fits(), "the window's middle is past the board's toolbar: {:?}", rt.state.update_room);
        assert!(rt.find("open-update").is_none(), "left out with the chat and review open");
    }

    #[test]
    fn the_editor_picker_lists_editors_with_their_icons_and_saves_the_pick() {
        let mut rt = runtime(scenes::scene_settings);
        rt.update(|s, _| s.form.page = setup::SettingsPage::Chat);
        settle(&mut rt);
        tap(&mut rt, "editor-menu");
        settle(&mut rt);
        for id in ["default", "vscode", "cursor", "zed"] {
            assert!(rt.find(&format!("popup-item-{id}")).is_some(), "{id} is listed");
        }
        tap(&mut rt, "popup-item-vscode");
        settle(&mut rt);
        assert_eq!(rt.state.settings.editor.as_deref(), Some("vscode"));
        assert!(rt.find("popup-item-vscode").is_none(), "the menu closed");
        tap(&mut rt, "editor-menu");
        settle(&mut rt);
        tap(&mut rt, "popup-item-default");
        settle(&mut rt);
        assert_eq!(rt.state.settings.editor, None, "System default is no editor");
    }

    #[test]
    fn calendar_off_hides_today() {
        let mut rt = runtime(scene_board);
        assert!(rt.find("today").is_some());
        rt.update(|s, _| s.update_settings(|x| x.calendar = false));
        rt.frame(1.0 / 60.0);
        assert!(rt.find("today").is_none());
    }

    #[test]
    fn the_widgets_agenda_opens_from_its_header_and_stays_open() {
        let mut rt = runtime(scene_board);
        settle(&mut rt);
        assert!(rt.find("next-meeting").is_some());
        assert!(rt.find("agenda").is_none(), "folded to the next meeting at first");
        let (x, y) = rt.find("today-header").expect("the widget's header");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(&mut rt);
        assert!(rt.find("agenda").is_some());
        assert!(rt.state.settings.agenda_open);
    }

    #[test]
    fn the_next_meeting_can_be_dismissed() {
        let mut rt = runtime(scene_board);
        settle(&mut rt);
        let (x, y) = rt.find("dismiss-meeting").expect("the meeting's ×");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(&mut rt);
        assert!(rt.find("next-meeting").is_none());
        assert!(rt.find("today-header").is_some(), "Today stays");
    }

    #[test]
    fn the_widgets_sessions_fold_from_their_header_and_stay_folded() {
        let mut rt = runtime(scene_board);
        settle(&mut rt);
        assert!(rt.find("session-ses_t4").is_some(), "open at first");
        assert!(rt.find("session-ses_t2").is_none(), "a ticket's session shows on its card");
        let (x, y) = rt.find("sessions-header").expect("the sessions header");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(&mut rt);
        assert!(rt.find("session-ses_t4").is_none());
        assert!(rt.find("new-session").is_some(), "the + stays");
        assert!(!rt.state.settings.sessions_open);
    }

    #[test]
    fn list_sections_start_open_and_folding_is_saved() {
        let mut rt = runtime(scene_board);
        assert!(rt.state.settings.folded.is_empty(), "every section open at first");
        rt.update(|s, _| s.toggle_fold(model::Column::Release));
        assert_eq!(rt.state.settings.folded, vec![model::Column::Release]);
        rt.update(|s, _| s.toggle_fold(model::Column::Release));
        assert!(rt.state.settings.folded.is_empty());
    }
}
