#![forbid(unsafe_code)]

mod model;
mod sources;
mod store;
mod sync;
mod view;

use rune::{AppSpec, Chrome, KeyEvent, Tx};
use rune_kit::shell::PaneState;

use crate::model::Ticket;
use crate::sync::{Command, Event};

#[derive(Default)]
pub struct JiraStatus {
    pub syncing: bool,
    pub signing_in: bool,
    pub needs_sign_in: bool,
    /// Unix seconds of the last successful sync.
    pub last_ok: Option<i64>,
    pub error: Option<String>,
}

pub struct State {
    pub tickets: Vec<Ticket>,
    pub selected: Option<String>,
    pub inspector: PaneState,
    pub jira: JiraStatus,
    link: Option<sync::Link>,
}

impl State {
    pub fn selected_ticket(&self) -> Option<&Ticket> {
        let key = self.selected.as_deref()?;
        self.tickets.iter().find(|t| t.key == key)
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
            Event::Syncing => self.jira.syncing = true,
            Event::SigningIn => self.jira.signing_in = true,
            Event::NeedsSignIn => {
                self.jira.syncing = false;
                self.jira.signing_in = false;
                self.jira.needs_sign_in = true;
            }
            Event::Tickets { tickets, at } => {
                self.tickets = tickets;
                self.jira = JiraStatus { last_ok: Some(at), ..JiraStatus::default() };
                if self.selected_ticket().is_none() {
                    self.selected = None;
                    self.inspector.set_open(false);
                }
            }
            Event::Failed(msg) => {
                self.jira.syncing = false;
                self.jira.signing_in = false;
                self.jira.error = Some(msg);
            }
        }
    }
}

fn init() -> State {
    let mut s = State {
        tickets: Vec::new(),
        selected: None,
        inspector: PaneState::new(340.0).range(280.0, 520.0).collapsed(),
        jira: JiraStatus::default(),
        link: None,
    };
    // Headless runs (snapshots, scripts, tests) never touch the real cache or network.
    if !rune::is_headless() {
        match store::Store::open(&store::default_path()) {
            Ok(db) => {
                s.tickets = db.tickets().unwrap_or_default();
                let st = db.sync_state("jira").unwrap_or_default();
                s.jira.last_ok = st.last_ok;
                s.jira.error = st.last_error;
            }
            Err(e) => s.jira.error = Some(format!("cache: {e}")),
        }
    }
    s
}

fn setup(s: &mut State, wake: rune::Waker) {
    if rune::is_headless() {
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
    false
}

/// Headless scenes with fixture data: `cargo run -- --snap target/out.png --scene board`.
fn scene_board(s: &mut State) {
    s.tickets = view::fixtures();
    s.jira.last_ok = Some(1_795_780_000);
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
    let spec = AppSpec {
        scenes: &[("board", scene_board), ("detail", scene_detail), ("sign-in", scene_sign_in)],
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(on_key),
        min_size: Some((960.0, 560.0)),
        ..AppSpec::new("Junction", (1480.0, 880.0), init, view::view)
    };
    rune::App::new(spec).chrome(chrome).run();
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
        rt.state.apply(Event::Syncing);
        rt.state.apply(Event::Failed("Jira: offline".into()));
        assert_eq!(rt.state.tickets.len(), n);
        assert_eq!(rt.state.jira.error.as_deref(), Some("Jira: offline"));
        assert!(!rt.state.jira.syncing);
    }

    #[test]
    fn a_ticket_leaving_the_sprint_closes_its_detail() {
        let mut rt = runtime(scene_detail);
        rt.state.apply(Event::Tickets { tickets: vec![], at: 1 });
        assert_eq!(rt.state.selected, None);
        assert!(!rt.state.inspector.is_open());
    }
}
