#![forbid(unsafe_code)]

mod model;
mod quick_note;
mod sources;
mod store;
mod sync;
mod view;

use rune::{App, AppSpec, Chrome, KeyEvent, Tx, WindowOptions, WindowSpec};
use rune_kit::shell::{self, PaneState};

use crate::model::{Note, PullRequest, Ticket};
use crate::quick_note::QuickNote;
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
    pub jira: SourceStatus,
    pub github: SourceStatus,
    pub notes: Vec<Note>,
    /// Notes now, the calendar below them from M4.
    pub sidebar: PaneState,
    /// The UI's own connection, for notes and settings. None in headless runs and tests.
    db: Option<store::Store>,
    link: Option<sync::Link>,
}

/// What the detail pane shows.
pub enum Selected<'a> {
    Ticket(&'a Ticket),
    Pr(&'a PullRequest),
}

impl State {
    pub fn selection(&self) -> Option<Selected<'_>> {
        let id = self.selected.as_deref()?;
        if let Some(t) = self.tickets.iter().find(|t| t.key == id) {
            return Some(Selected::Ticket(t));
        }
        self.prs.iter().find(|p| p.id == id).map(Selected::Pr)
    }

    pub fn toggle_show_others(&mut self) {
        self.show_others = !self.show_others;
        let value = if self.show_others { "true" } else { "false" };
        self.persist(|db| db.set_setting(SHOW_OTHERS, value));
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
        }
    }

    /// Prune a selection whose item left the board.
    fn keep_selection_valid(&mut self) {
        if self.selected.is_some() && self.selection().is_none() {
            self.selected = None;
            self.inspector.set_open(false);
        }
    }

    pub fn select(&mut self, key: &str) {
        if self.selected.as_deref() == Some(key) && self.inspector.is_open() {
            self.inspector.set_open(false);
        } else {
            self.selected = Some(key.to_string());
            self.inspector.set_open(true);
        }
    }

    pub fn send(&mut self, cmd: Command) {
        if let Some(link) = &self.link {
            let _ = link.commands.send(cmd);
        }
    }

    fn apply(&mut self, ev: Event) {
        match ev {
            Event::Syncing(src) => self.status(src).syncing = true,
            Event::SigningIn => self.jira.signing_in = true,
            Event::NeedsSignIn => {
                self.jira.syncing = false;
                self.jira.signing_in = false;
                self.jira.needs_sign_in = true;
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

/// Whether this run may touch the real cache, Keychain and network. Headless runs (snapshots,
/// scripts) and unit tests never do: `rune::is_headless()` is false under `cargo test`.
fn live() -> bool {
    !cfg!(test) && !rune::is_headless()
}

fn init() -> State {
    let mut s = State {
        tickets: Vec::new(),
        prs: Vec::new(),
        selected: None,
        inspector: PaneState::new(340.0).range(280.0, 520.0).collapsed(),
        show_others: false,
        jira: SourceStatus::default(),
        github: SourceStatus::default(),
        notes: Vec::new(),
        sidebar: PaneState::new(260.0).range(200.0, 420.0),
        db: None,
        link: None,
    };
    if live() {
        match store::Store::open(&store::default_path()) {
            Ok(db) => {
                s.tickets = db.tickets().unwrap_or_default();
                s.prs = db.prs().unwrap_or_default();
                s.notes = db.notes().unwrap_or_default();
                s.show_others = db.setting(SHOW_OTHERS).ok().flatten().as_deref() == Some("true");
                for src in [Source::Jira, Source::GitHub] {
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
    if !live() {
        return;
    }
    match store::Store::open(&store::default_path()) {
        Ok(db) => s.link = Some(sync::spawn(db, wake)),
        Err(e) => s.jira.error = Some(format!("cache: {e}")),
    }
}

fn poll(s: &mut State, _: f64, _: &mut Tx) -> bool {
    let Some(link) = &s.link else { return false };
    let events: Vec<Event> = link.events.try_iter().collect();
    let changed = !events.is_empty();
    for ev in events {
        s.apply(ev);
    }
    changed
}

fn on_key(s: &mut State, ev: &KeyEvent, _: &mut Tx) -> bool {
    if ev.is_command('r') {
        s.send(Command::Sync);
        return true;
    }
    if shell::is_sidebar_toggle(ev) {
        s.sidebar.toggle();
        return true;
    }
    false
}

/// Headless scenes with fixture data: `cargo run -- --snap target/out.png --scene board`.
fn scene_board(s: &mut State) {
    s.tickets = view::fixtures();
    s.prs = view::pr_fixtures();
    s.notes = view::note_fixtures();
    s.jira.last_ok = Some(1_795_780_000);
    s.github.last_ok = Some(1_795_780_030);
}

fn scene_others(s: &mut State) {
    scene_board(s);
    s.show_others = true;
}

fn scene_pr(s: &mut State) {
    scene_board(s);
    s.selected = Some("enroly/cas-shield#8994".into());
    s.inspector.set_open(true);
}

fn scene_detail(s: &mut State) {
    scene_board(s);
    s.selected = Some("ENROLY-6268".into());
    s.inspector.set_open(true);
}

fn scene_sign_in(s: &mut State) {
    s.jira.needs_sign_in = true;
}

fn main() {
    let chrome = Chrome { full_size_content: true, traffic_lights: Some((16.0, 25.0)), drag_regions: true };
    let main_spec = AppSpec {
        scenes: &[("board", scene_board), ("detail", scene_detail), ("pr", scene_pr), ("others", scene_others), ("sign-in", scene_sign_in)],
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(on_key),
        min_size: Some((960.0, 560.0)),
        ..AppSpec::new("Junction", (1480.0, 880.0), init, view::view)
    };
    // Closing the board hides it and keeps the app (and the note hotkey) running; the Dock icon
    // brings it back.
    let main_app = App::new(main_spec).chrome(chrome).keep_running();
    let main_handle = main_app.handle();

    let note_spec = AppSpec::<QuickNote> {
        scenes: &[("typed", |s| s.field = rune::TextEdit::new("Ask Sam about the ENROLY-6248 rollout"))],
        ..AppSpec::new("Quick note", quick_note::SIZE, || QuickNote::new(None, None), quick_note::view)
    };
    let note_app = App::new(note_spec).windowless();
    let me = note_app.handle();
    let mut note_app = note_app.init(move || QuickNote::new(Some(me), Some(main_handle))).on_focus(|s, focused, tx| {
        if !focused {
            s.dismiss(tx)
        }
    });
    if live() {
        note_app = note_app.global_shortcut(quick_note::HOTKEY, quick_note::summon);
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
        let (x, y) = rt.find("ENROLY-6268").expect("card is on screen");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(rt.state.selected.as_deref(), Some("ENROLY-6268"));
        assert!(rt.state.inspector.is_open());
        assert!(rt.find("open-in-jira").is_some());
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
        // ENROLY-6248's PR has failing CI, so the ticket sits in Needs me; its detail lists the PR.
        let click = |rt: &mut Runtime<State>, key: &str| {
            let (x, y) = rt.find(key).unwrap_or_else(|| panic!("{key} on screen"));
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            for _ in 0..30 {
                rt.frame(1.0 / 60.0);
            }
        };
        assert!(rt.find("enroly/cas-shield#8994").is_none(), "no PR cards on the board");
        click(&mut rt, "ENROLY-6248");
        click(&mut rt, "detail-pr-enroly/cas-shield#8994");
        assert!(matches!(rt.state.selection(), Some(Selected::Pr(p)) if p.number == 8994));
        assert!(rt.find("open-on-github").is_some());
    }

    #[test]
    fn show_others_toggle_reveals_their_tickets() {
        let mut rt = runtime(|s| {
            scene_board(s);
            s.tickets.push(Ticket { key: "ENROLY-7000".into(), mine: false, ..view::fixtures().remove(0) });
        });
        assert!(rt.find("ENROLY-7000").is_none(), "off by default");
        let (x, y) = rt.find("show-others").expect("toggle in the toolbar");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        assert!(rt.state.show_others);
        assert!(rt.find("ENROLY-7000").is_some());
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
    fn a_ticket_leaving_the_sprint_closes_its_detail() {
        let mut rt = runtime(scene_detail);
        rt.state.apply(Event::Tickets { tickets: vec![], at: 1 });
        assert_eq!(rt.state.selected, None);
        assert!(!rt.state.inspector.is_open());
    }
}
