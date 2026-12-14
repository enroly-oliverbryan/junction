//! The master: one long-running OpenCode session that hears what changes on each sync round and
//! from every other session, and acts on it (`JUNCTION-MASTER.md`). This is the UI's side:
//! creating its session when it's on, the circle in the board's widget, opening its chat, and
//! delivering a digest to it after each sync round (`digest`) with what changed and what the
//! sessions did meanwhile.

pub mod busy;
pub mod digest;
pub mod feedback;
pub mod folder;
pub mod quiet;
pub mod reset;
pub mod signals;
pub mod timeline;

use digest::{Happened, Outbox, SessionEvent};
use rune::{Color, El, Icon, el, icon};
use rune_kit::Kit;
use signals::Change;

use crate::State;
use crate::model::{AgentSession, Role, SessionState};
use crate::sources::opencode::Status;
use crate::sources::opencode_live::LiveCommand;
use crate::sync::Command;

/// The master's side of the UI state.
#[derive(Default)]
pub struct Master {
    /// What the recorded sessions did since the last round (`digest::collect`).
    pub events: Vec<SessionEvent>,
    /// Digests built and not yet delivered, oldest first.
    pub outbox: Outbox,
    /// Its runs that said something or acted since its chat was last shown: the circle's count.
    /// A digest it answers with `NO_REPLY` alone doesn't count.
    pub unread: u32,
    /// It acted (`LiveEvent::MasterActed`) in the run under way.
    pub acted: bool,
    /// Creating its session is under way (`Command::EnsureMaster`).
    pub creating: bool,
    /// Why the last try at creating it failed; tried again on the next OpenCode probe.
    pub error: Option<String>,
    /// Its folder was written this run.
    folder_written: bool,
    /// Its last answer to compact or fresh (`recommend_reset`), as (choice, reason), until
    /// applied (`reset`).
    pub reset: Option<(String, String)>,
    /// Its context tokens after its last run (`LiveEvent::MasterRun`).
    pub tokens: Option<u64>,
    /// When Junction asked it compact or fresh, and the ask's message id, until answered and
    /// applied (or `reset::ANSWER_WITHIN` passes).
    pub asked_at: Option<std::time::Instant>,
    pub ask_id: Option<String>,
    /// A fresh start under way, and the new master's first message's id once it's sent.
    pub fresh: Option<reset::Fresh>,
    pub fresh_id: Option<String>,
}

/// The circle's mark: a hub, one node linked to three.
static MARK: Icon = Icon {
    name: "junction-master-hub",
    view: 16.0,
    body: r#"<path d="M8 8V3.2M8 8L12.4 10.6M8 8L3.6 10.6" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/><circle cx="8" cy="8" r="2.6" fill="currentColor"/><circle cx="8" cy="2.6" r="1.6" fill="currentColor"/><circle cx="13" cy="11" r="1.6" fill="currentColor"/><circle cx="3" cy="11" r="1.6" fill="currentColor"/>"#,
};

impl State {
    /// A sync round finished (`sync::Event::Round`): with the master on, what it changed and
    /// what the sessions did since the last make a digest, queued and delivered. With it off,
    /// nothing piles up.
    pub fn master_round(&mut self, changes: Vec<Change>, away: bool) {
        if !self.settings.master || !self.settings.opencode {
            self.master.events.clear();
            self.master.outbox.clear();
            return;
        }
        let time = chrono::Local::now().format("%H:%M").to_string();
        let sessions = self.digest_sessions();
        let cx = digest::Context { tickets: &self.tickets, prs: &self.prs, sessions: &sessions, time: &time };
        let events = std::mem::take(&mut self.master.events);
        if let Some(d) = digest::build(opencode_kit::client::message_id(), &changes, &events, away, &cx)
            && let Some(dropped) = self.master.outbox.push(d)
        {
            crate::log::error(format_args!("the master's digests pile up: dropped \"{}\" ({})", dropped.description, dropped.id));
        }
        self.deliver_master();
    }

    /// The recorded sessions (not the master's) as the digest names them.
    fn digest_sessions(&self) -> Vec<digest::SessionLine> {
        let live = &self.agents.live;
        self.agents
            .sessions
            .iter()
            .filter(|a| !a.is_master())
            .map(|a| digest::SessionLine {
                id: a.id.clone(),
                ticket: a.ticket().map(str::to_owned),
                title: a.title.clone(),
                state: live.get(&a.id).map_or("unknown", |l| l.state.label()).to_owned(),
                directory: a.directory.clone(),
            })
            .collect()
    }

    /// Sends the oldest waiting digest, unless one is on its way, the master isn't recorded,
    /// OpenCode's stream is down or a fresh start is under way (it goes to the new master). A
    /// failed one waits for the next round end.
    pub(crate) fn deliver_master(&mut self) {
        if !matches!(self.agents.live.online, Some(Ok(()))) || self.master_starting_fresh() {
            return;
        }
        let Some(session) = self.master_session().map(|a| a.id.clone()) else { return };
        let Some(d) = self.master.outbox.next() else { return };
        let timeline = timeline::Entry { kind: "digest", fields: serde_json::json!({ "id": d.id, "description": d.description, "text": d.text }) };
        let cmd = LiveCommand::Synthetic {
            session,
            id: d.id.clone(),
            text: d.text.clone(),
            description: d.description.clone(),
            metadata: serde_json::json!({ "source": "junction", "kind": "digest" }),
            resume: true,
            timeline: Some(timeline),
        };
        self.live(cmd);
    }

    /// A synthetic's outcome (`LiveEvent::SyntheticSent`): the next digest goes.
    pub(crate) fn master_sent(&mut self, id: &str, result: Result<(), String>) {
        if self.master_reset_sent(id, &result) {
            return;
        }
        let ok = result.is_ok();
        if let Err(e) = &result {
            crate::log::error(format_args!("delivering a digest to the master ({id}): {e}"));
        }
        if self.master.outbox.answered(id, ok).is_some() {
            self.deliver_master();
        }
    }

    /// One of the master's runs, read after it ended (`LiveEvent::MasterRun`): it counts as
    /// unread when it said something or acted, unless its chat is on show. A quiet run is
    /// marked seen in OpenCode, so the circle shows no Finished dot for it. Its tokens go on to
    /// the compaction check.
    pub(crate) fn master_run(&mut self, session: &str, tokens: Option<u64>, said: bool, idle: Option<i64>) {
        if !self.master_session().is_some_and(|a| a.id == session) {
            return;
        }
        let shown = self.inspector.is_open() && self.agents.live.focused.as_deref() == Some(session);
        let acted = std::mem::take(&mut self.master.acted);
        if (said || acted) && !shown {
            self.master.unread += 1;
        }
        if !said && !acted
            && let Some(idle) = idle
            && self.agents.live.viewed.get(session) != Some(&idle)
        {
            self.agents.live.viewed.insert(session.to_owned(), idle);
            self.live(LiveCommand::Viewed { session: session.to_owned(), idle });
        }
        if let Some(tokens) = tokens {
            self.master_tokens(session, tokens);
        }
    }

    /// Notes what a recorded session (not the master) did, for the next digest. Nothing while
    /// the master is off.
    pub(crate) fn master_heard(&mut self, session: &str, what: Happened) {
        if !self.settings.master {
            return;
        }
        let Some(a) = self.agents.sessions.iter().find(|a| a.id == session && !a.is_master()) else { return };
        let e = SessionEvent { session: a.id.clone(), ticket: a.ticket().map(str::to_owned), title: a.title.clone(), what };
        digest::collect(&mut self.master.events, e);
    }

    /// The master answered compact or fresh (`LiveEvent::ResetRecommended`): kept until it's
    /// idle and applied (`reset`). Not while a fresh start is under way.
    pub(crate) fn master_reset_recommended(&mut self, choice: String, reason: String) {
        if self.master_starting_fresh() {
            return;
        }
        self.master.reset = Some((choice, reason));
    }

    /// The master's record, while it's on. None when it's off, or not created yet.
    pub fn master_session(&self) -> Option<&AgentSession> {
        if !self.settings.master || !self.settings.opencode {
            return None;
        }
        self.agents.sessions.iter().find(|a| a.role == Role::Master)
    }

    /// Whether `id` is a master session (current or archived).
    pub fn is_master(&self, id: &str) -> bool {
        self.agents.sessions.iter().any(|a| a.id == id && a.is_master())
    }

    /// With the master on: writes its folder once a run, and creates its session when OpenCode
    /// is up and none is recorded. Cheap to call often; one creation at a time.
    pub fn ensure_master(&mut self) {
        if !self.settings.master || !self.settings.opencode || self.master.creating {
            return;
        }
        let recorded = self.agents.sessions.iter().any(|a| a.role == Role::Master);
        let create = !recorded && matches!(self.opencode, Some(Status::Connected { .. }));
        if !create && self.master.folder_written {
            return;
        }
        self.master.creating = create;
        self.master.folder_written = true;
        let model = self.settings.master_model.clone();
        self.send(Command::EnsureMaster { create, model });
    }

    /// The worker recorded the sessions (`Event::AgentSessions`): a creation under way is done
    /// once the master is among them.
    pub(crate) fn master_recorded(&mut self) {
        self.master_fresh_recorded();
        if self.agents.sessions.iter().any(|a| a.role == Role::Master) {
            self.master.creating = false;
            self.master.error = None;
            // Digests built before it was there go now.
            self.deliver_master();
        }
    }

    pub(crate) fn master_failed(&mut self, error: String) {
        if self.master_fresh_failed(&error) {
            return;
        }
        crate::log::error(format_args!("creating the master session: {error}"));
        self.master.creating = false;
        self.master.error = Some(error);
    }

    /// Opens the master's chat alone in the side pane, as a standalone session's.
    pub fn open_master(&mut self) {
        let Some(id) = self.master_session().map(|a| a.id.clone()) else { return };
        self.open_chat(&id);
    }

    /// The chat now shows `id`: when it's the master's, its digests count as read.
    pub(crate) fn master_shown(&mut self, id: &str) {
        if self.master_session().is_some_and(|a| a.id == id) {
            self.master.unread = 0;
        }
    }
}

/// Settings › Master's model menu, by `Form::open`.
const MODEL_MENU: &str = "master-model";
/// The model menu's entry for OpenCode's default model (`Settings::master_model` None).
const DEFAULT_MODEL: &str = "OpenCode's default";

/// Settings › Master: on or off, its model (the Start agent dialog's list) and
/// the compaction threshold.
pub fn settings_section(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    use crate::setup::{error, left, note, section, switch_row};
    use rune_kit::{Field, SegmentedControl, Select, Switch};
    let on = s.settings.master && s.settings.opencode;
    let state = match (on, s.master_session()) {
        (false, _) => ("Off".to_owned(), k.c.text_faint),
        (true, Some(_)) => ("On".to_owned(), crate::view::green(k)),
        (true, None) if s.master.error.is_some() => ("Not started".to_owned(), crate::view::red(k)),
        (true, None) => ("Starting".to_owned(), k.c.text_muted),
    };
    let switch = switch_row(
        Switch::new(s.settings.master)
            .label("Run the master session")
            .on_toggle(|s: &mut State| {
                s.update_settings(|st| st.master = !st.master);
                s.ensure_master();
            })
            .build(k),
    )
    .key("master-enabled");
    let mut sec = section("setup-master", "Master", Some(state), k).child(switch).child(note(
        "One long-running OpenCode session that hears what each sync changed, queues news into your ticket sessions and starts sessions to fix things. Its circle sits in the board's Sessions.",
        k,
    ));
    if !on {
        return sec;
    }
    if let Some(e) = &s.master.error {
        sec = sec.child(error(format!("Couldn't start the master: {e}"), k));
    }
    let model = match s.offered_models() {
        None => note("Listing models", k),
        Some(Err(e)) => error(format!("Couldn't list models: {e}"), k),
        Some(Ok(models)) => {
            let labels = crate::agent::model_labels(&models);
            let mut options: Vec<(&str, &str)> = vec![("OpenCode", DEFAULT_MODEL)];
            options.extend(models.list.iter().zip(&labels).map(|(m, l)| (m.group.as_str(), l.as_str())));
            let current = match &s.settings.master_model {
                None => Some(DEFAULT_MODEL),
                Some(c) => models.list.iter().position(|m| m.choice == *c).map(|i| labels[i].as_str()),
            };
            let choices: Vec<(String, crate::settings::ModelChoice)> = labels.iter().cloned().zip(models.list.iter().map(|m| m.choice.clone())).collect();
            Select::grouped(MODEL_MENU, &options)
                .current(current)
                .placeholder("Pick a model")
                .label("Master's model")
                .open(s.form.open.as_deref() == Some(MODEL_MENU))
                .on_toggle(|s: &mut State| s.form.open = if s.form.open.as_deref() == Some(MODEL_MENU) { None } else { Some(MODEL_MENU.to_owned()) })
                .on_close(|s: &mut State| s.form.open = None)
                .on_choose(move |s: &mut State, label: &str, _: &mut rune::Tx| {
                    let picked = choices.iter().find(|(l, _)| l == label).map(|(_, c)| c.clone());
                    s.form.open = None;
                    s.update_settings(|st| st.master_model = picked);
                })
                .build(k, layer)
        }
    };
    let thresholds = crate::settings::MASTER_THRESHOLDS.map(|t| format!("{}k", t / 1000));
    let labels: Vec<&str> = thresholds.iter().map(String::as_str).collect();
    let selected = crate::settings::MASTER_THRESHOLDS.iter().position(|t| *t == s.settings.master_threshold);
    let threshold = SegmentedControl::new(&labels, selected)
        .label("Compaction threshold")
        .on_pick(|s: &mut State, i: usize, _: &mut rune::Tx| s.update_settings(|st| st.master_threshold = crate::settings::MASTER_THRESHOLDS[i]))
        .build(k)
        .key("master-threshold");
    sec.child(Field::new().label("Model").control(model).suffix("Used when its session starts; its chat's picker changes it after.").build(k))
        .child(
            Field::new()
                .label("Compact at")
                .control(left(threshold))
                .suffix("Tokens in its context. There, it picks between compacting and starting fresh from its notes.")
                .build(k),
        )
}

/// The circle pinned in the widget's Sessions header, folded or not: the accent, the master's
/// mark, and its state's dot when it isn't idle; its label counts its runs unread. A press
/// opens its chat.
/// None while the master is off or not created yet.
pub fn circle(s: &State, k: &Kit) -> Option<El> {
    let a = s.master_session()?;
    let c = &k.c;
    let state = s.agents.live.get(&a.id).map(|l| l.state);
    let unread = s.master.unread;
    let open = s.inspector.is_open() && s.selected.is_none() && s.agents.live.focused.as_deref() == Some(a.id.as_str());
    let inner = icon(&MARK, 14.0).color(c.text_contrast).a11y_hidden();
    let mut label = "Master".to_owned();
    if let Some(st) = state.filter(|st| *st != SessionState::Idle) {
        label.push_str(&format!(", {}", crate::model::state_label(st, s.run_secs(&a.id)).to_lowercase()));
    }
    if unread > 0 {
        label.push_str(&format!(", {unread} unread"));
    }
    // The accent lit from the top left, with a light rim; open, the rim is the text colour.
    let lit = c.bg_accent.mix(Color::WHITE, 0.12);
    let shade = c.bg_accent.mix(Color::BLACK, 0.35);
    let disc = el()
        .size(22.0, 22.0)
        .radius(11.0)
        .center()
        .fill(c.bg_accent)
        .linear_gradient(std::f32::consts::PI * 0.85, [(0.0, lit), (1.0, shade)])
        .child(inner);
    let disc = if open { disc.border(1.5, c.text_base) } else { disc.border(1.0, Color::WHITE.alpha(0.45)) };
    let mut ring = el().size(22.0, 22.0).child(disc);
    if let Some(st) = state.filter(|st| *st != SessionState::Idle) {
        // Ringed in the widget's ground, so it reads over the accent's edge.
        let dot = el().size(8.0, 8.0).radius(4.0).fill(crate::view::session_color(st, k));
        let halo = el().size(12.0, 12.0).radius(6.0).center().fill(c.layer_01).child(dot);
        ring = ring.child(halo.pin(None, None, Some(-4.0), Some(-4.0)));
    }
    let button = el()
        .key("master-circle")
        .role("button")
        .label(label)
        .help("Master")
        .padding(2.0)
        .radius(13.0)
        .child(ring)
        .on_press(|s: &mut State| s.open_master());
    Some(k.interactive(button))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_master_stays_off_the_board_and_opens_alone() {
        let mut s = crate::init();
        crate::scene_master(&mut s);
        let id = s.master_session().map(|a| a.id.clone()).expect("the scene has a master");
        assert!(s.board_sessions().iter().all(|x| x.id != id), "not a card, a row or Needs me");
        s.master.unread = 3;
        s.open_master();
        assert_eq!(s.agents.live.focused.as_deref(), Some(id.as_str()));
        assert_eq!(s.selected, None, "alone in the pane");
        assert_eq!(s.master.unread, 0, "shown, its digests are read");
        s.settings.master = false;
        assert!(s.master_session().is_none(), "off: no circle, the record stays");
        assert!(s.is_master(&id));
    }

    #[test]
    fn a_round_delivers_what_sessions_did() {
        use crate::sources::opencode_live::LiveEvent;
        let mut s = crate::init();
        crate::scene_master(&mut s);
        s.agents.live.online = Some(Ok(()));
        s.master.unread = 0;
        s.agents.sessions.push(AgentSession { id: "ses_1".into(), ticket_key: "LUM-1".into(), title: "LUM-1: work".into(), sent: true, ..Default::default() });
        let notice = |ty: &str, session: &str| LiveEvent::Notice { ty: ty.into(), data: serde_json::Value::Null, session: session.into(), root: session.into(), running_child: false };
        s.got_live(notice("session.execution.succeeded", "ses_1"));
        s.got_live(notice("session.execution.succeeded", "ses_1"));
        s.got_live(notice("form.created", "ses_1"));
        s.got_live(notice("session.execution.succeeded", "ses_master"));
        assert_eq!(s.master.events.len(), 2, "one per kind, none of the master's own: {:?}", s.master.events);

        s.master_round(Vec::new(), false);
        assert!(s.master.events.is_empty());
        assert_eq!(s.master.outbox.len(), 1);
        // On its way: another round doesn't send a second meanwhile.
        s.master_round(Vec::new(), false);
        assert_eq!(s.master.outbox.len(), 1, "nothing new to say");
        let id = s.master.outbox.sending().expect("on its way");
        s.got_live(LiveEvent::SyntheticSent { id: id.clone(), result: Err("offline".into()) });
        assert_eq!((s.master.outbox.len(), s.master.unread), (1, 0), "kept for the next round");
        s.master_round(Vec::new(), false);
        assert_eq!(s.master.outbox.sending().as_deref(), Some(id.as_str()), "tried again under its id");
        s.got_live(LiveEvent::SyntheticSent { id, result: Ok(()) });
        assert_eq!((s.master.outbox.len(), s.master.unread), (0, 0), "delivered, not yet answered");

        s.got_live(LiveEvent::ToldMaster { session: "ses_1".into(), message: "Blocked".into() });
        s.got_live(LiveEvent::ToldMaster { session: "ses_1".into(), message: "Blocked".into() });
        assert_eq!(s.master.events.len(), 2, "every message kept");
        s.master.events.clear();

        s.settings.master = false;
        s.got_live(notice("form.created", "ses_1"));
        assert!(s.master.events.is_empty(), "off: nothing piles up");
    }

    #[test]
    fn only_runs_that_said_something_or_acted_count_unread() {
        use crate::sources::opencode_live::LiveEvent;
        let mut s = crate::init();
        crate::scene_master(&mut s);
        let id = s.master_session().map(|a| a.id.clone()).expect("the scene has a master");
        s.master.unread = 0;
        let run = |said, idle: i64| LiveEvent::MasterRun { session: id.clone(), tokens: None, said, idle: Some(idle) };
        s.got_live(run(false, 1));
        assert_eq!(s.master.unread, 0, "NO_REPLY");
        assert_eq!(s.agents.live.viewed.get(&id), Some(&1), "a quiet run is marked seen: no Finished dot");
        s.got_live(run(true, 2));
        assert_eq!(s.master.unread, 1, "it said something");
        assert_eq!(s.agents.live.viewed.get(&id), Some(&1), "left unseen");
        s.got_live(LiveEvent::MasterActed);
        s.got_live(run(false, 3));
        assert_eq!(s.master.unread, 2, "it acted, then said NO_REPLY");
        assert_eq!(s.agents.live.viewed.get(&id), Some(&1));
        s.got_live(run(false, 4));
        assert_eq!(s.master.unread, 2, "the act counted once");
        s.got_live(LiveEvent::MasterRun { session: "ses_other".into(), tokens: None, said: true, idle: None });
        assert_eq!(s.master.unread, 2, "not the master's");
        s.open_master();
        s.got_live(run(true, 5));
        assert_eq!(s.master.unread, 0, "its chat on show");
    }

    #[test]
    fn it_is_created_once_opencode_is_up_and_not_twice() {
        let mut s = crate::init();
        s.settings.master = true;
        s.ensure_master();
        assert!(!s.master.creating, "OpenCode isn't up yet: only the folder");
        s.opencode = Some(Status::Connected { version: "2.4.4".into(), url: "http://127.0.0.1:4096".into() });
        s.ensure_master();
        assert!(s.master.creating);
        s.master_failed("offline".into());
        assert!(!s.master.creating && s.master.error.is_some());
        s.ensure_master();
        assert!(s.master.creating, "tried again");
        let master = AgentSession { id: "ses_m".into(), role: Role::Master, title: "Master".into(), sent: true, ..Default::default() };
        s.set_agent_sessions(vec![master]);
        assert!(!s.master.creating && s.master.error.is_none());
        s.ensure_master();
        assert!(!s.master.creating, "recorded: nothing more to create");
    }
}
