//! Master (`docs/MASTER.md`): one long-running OpenCode session the user asks to start, follow
//! and report on sessions in their checkouts. This is the UI's side: creating its session on the
//! first press of its button over the widget's Sessions, opening its chat, the widget's Master
//! section of the sessions it started, waking it when one of them ends a run (`wake`), its own
//! runs ending quietly (an unread dot on its button; it posts a notification itself with
//! `notify_user`), Take over and Hand to Master, and Settings › Master. Its folder and
//! instructions are `folder`; its tools are `sources::master_tool`, served by the live thread.

pub mod folder;
pub mod wake;

use std::collections::{HashMap, HashSet};

use rune::{Color, El, Icon, col, el, icon, row, text};
use rune_kit::{Kit, Spinner};
use serde_json::Value;

use crate::State;
use crate::model::{AgentSession, Owner, Session, SessionState};
use crate::sources::opencode::Status;
use crate::sources::opencode_live::LiveCommand;
use crate::sync::Command;
use wake::{Ended, Prompter, Wake};

/// The UI's Master state.
#[derive(Default)]
pub struct Master {
    /// Creating its session is under way (`Command::EnsureMaster`).
    pub creating: bool,
    /// Why the last try at creating it failed; tried again on the next press.
    pub error: Option<String>,
    /// Its chat opens once it's recorded: the press that created it asked for it.
    open_when_ready: bool,
    /// Its folder was written this run (its instructions follow Junction's).
    folder_written: bool,
    /// Who last prompted each of Master's sessions, when it wasn't Master: their next run's
    /// note says so.
    pub prompted: HashMap<String, Prompter>,
}

/// Opens Master's chat from anywhere on the board.
pub const SHORTCUT: &str = "shift+mod+m";

/// Master's mark: a hub, one node linked to three.
pub static MARK: Icon = Icon {
    name: "junction-master-hub",
    view: 16.0,
    body: r#"<path d="M8 8V3.2M8 8L12.4 10.6M8 8L3.6 10.6" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/><circle cx="8" cy="8" r="2.6" fill="currentColor"/><circle cx="8" cy="2.6" r="1.6" fill="currentColor"/><circle cx="13" cy="11" r="1.6" fill="currentColor"/><circle cx="3" cy="11" r="1.6" fill="currentColor"/>"#,
};

impl State {
    /// The Master session's record, once created.
    pub fn master_session(&self) -> Option<&AgentSession> {
        if !self.settings.opencode {
            return None;
        }
        self.agents.sessions.iter().find(|a| a.is_master())
    }

    /// The model Master is created on: its own setting, else the Start agent dialog's last.
    fn master_model(&self) -> Option<crate::settings::ModelChoice> {
        self.settings.master_model.clone().or_else(|| self.settings.agent_model.clone())
    }

    /// Opens Master's chat alone in the side pane, creating its session first when there's
    /// none (the chat opens once it's recorded).
    pub fn open_master(&mut self) {
        if !self.settings.opencode {
            return;
        }
        if let Some(id) = self.master_session().map(|a| a.id.clone()) {
            return self.open_chat(&id);
        }
        self.master.open_when_ready = true;
        if !self.master.creating {
            self.master.creating = true;
            self.master.error = None;
            self.master.folder_written = true;
            let model = self.master_model();
            self.send(Command::EnsureMaster { create: true, model });
        }
    }

    /// OpenCode answered a probe: once a run, Master's folder is written again, so a recorded
    /// Master reads this build's instructions.
    pub(crate) fn master_probed(&mut self) {
        if self.master.folder_written || !matches!(self.opencode, Some(Status::Connected { .. })) || self.master_session().is_none() {
            return;
        }
        self.master.folder_written = true;
        self.send(Command::EnsureMaster { create: false, model: None });
    }

    /// The recorded sessions changed (`Event::AgentSessions`): a creation under way is done once
    /// Master is among them, and its chat opens when the press asked for it.
    pub(crate) fn master_recorded(&mut self) {
        let Some(id) = self.master_session().map(|a| a.id.clone()) else { return };
        self.master.creating = false;
        self.master.error = None;
        if std::mem::take(&mut self.master.open_when_ready) {
            self.open_chat(&id);
        }
        // Forgets the sessions no longer Master's.
        let ids: HashSet<&str> = self.agents.sessions.iter().filter(|a| a.by_master()).map(|a| a.id.as_str()).collect();
        self.master.prompted.retain(|id, _| ids.contains(id.as_str()));
    }

    pub(crate) fn master_failed(&mut self, error: String) {
        crate::log::error(format_args!("creating the Master session: {error}"));
        self.master.creating = false;
        self.master.open_when_ready = false;
        self.toast_fail("Couldn't start Master", error.clone());
        self.master.error = Some(error);
    }

    /// Who sent a Master session's latest prompt: Master (`LiveEvent::MasterPrompted`), the
    /// user (the chat's composer) or PR watching (`Event::PrWoke`).
    pub(crate) fn master_prompted(&mut self, session: &str, by: Prompter) {
        if by == Prompter::Master {
            self.master.prompted.remove(session);
        } else if self.agents.sessions.iter().any(|a| a.id == session && a.by_master()) {
            self.master.prompted.insert(session.to_owned(), by);
        }
    }

    /// A Master session's note to Master about `a`.
    fn wake_master(&mut self, master: String, a: &AgentSession, ended: Ended) {
        let by = self.master.prompted.get(&a.id).cloned().unwrap_or_default();
        let wake = Wake { master, session: a.id.clone(), title: a.title.clone(), ticket: a.ticket().map(str::to_owned), ended, by };
        self.live(LiveCommand::WakeMaster(Box::new(wake)));
    }

    /// Hand to Master (a session's menu): one of the user's sessions becomes Master's, and Master
    /// is woken to read it and ask the user what they want done.
    pub fn hand_to_master(&mut self, id: &str) {
        let Some(master) = self.master_session().map(|a| a.id.clone()) else { return };
        let Some(a) = self.set_owner(id, Owner::User, Owner::ByMaster) else { return };
        self.master.prompted.remove(id);
        self.wake_master(master, &a, Ended::Handed);
        self.toast_succeed("Handed to Master", a.short_title().to_owned());
    }

    /// Take over (a session's menu): one of Master's sessions becomes the user's own, and Master
    /// is told.
    pub fn take_over(&mut self, id: &str) {
        let Some(a) = self.set_owner(id, Owner::ByMaster, Owner::User) else { return };
        self.master.prompted.remove(id);
        if let Some(master) = self.master_session().map(|a| a.id.clone()) {
            self.wake_master(master, &a, Ended::TakenOver);
        }
        self.toast_succeed("Took over from Master", a.short_title().to_owned());
    }

    /// Moves session `id` from `from` to `to`, in the store and here; its record after, or None
    /// when it isn't `from`'s.
    fn set_owner(&mut self, id: &str, from: Owner, to: Owner) -> Option<AgentSession> {
        let a = self.agents.sessions.iter_mut().find(|a| a.id == id && a.owner == from)?;
        a.owner = to;
        let a = a.clone();
        self.persist(|db| db.set_agent_owner(id, to));
        Some(a)
    }

    /// A notice from the live thread (`LiveEvent::Notice`) about Master or one of its sessions.
    /// Master's own run ending is quiet: its button's dot says it replied, and it posts a
    /// notification itself when one is due (`notify_user`). Master is woken when one of its
    /// sessions' runs finished (with no subagent still going), failed, or stopped on a question or
    /// permission. True when the user isn't to hear of it (no sound or notification): all but a
    /// permission, which only the user can grant, and Master's own questions and permissions.
    pub(crate) fn master_notice(&mut self, ty: &str, data: &Value, session: &str, root: &str, running_child: bool) -> bool {
        let Some(master) = self.master_session().map(|a| a.id.clone()) else { return false };
        if root == master {
            return ty.starts_with("session.execution.");
        }
        let Some(a) = self.agents.sessions.iter().find(|a| a.id == root && a.by_master()).cloned() else { return false };
        let ended = match ty {
            "session.execution.succeeded" if session == root && !running_child => Ended::Finished,
            "session.execution.succeeded" => return true,
            "session.execution.failed" if session == root => Ended::Failed,
            "form.created" => match opencode_kit::model::parse_form(data) {
                Some(p) => Ended::Question(p),
                None => return false,
            },
            "permission.asked" => match opencode_kit::model::parse_permission(data) {
                Some(p) => Ended::Permission(p),
                None => return false,
            },
            _ => return false,
        };
        let quiet = !matches!(ended, Ended::Permission(_));
        self.wake_master(master, &a, ended);
        quiet
    }
}

/// The button over the widget's Sessions: Master's mark on the accent, its state's dot when it
/// isn't idle, a spinner while it's being created. A press opens its chat, creating it first.
pub fn button(s: &State, k: &Kit) -> El {
    let c = &k.c;
    let a = s.master_session();
    let state = a.and_then(|a| s.session_state(&a.id));
    let open = s.inspector.is_open() && s.selected.is_none() && a.is_some_and(|a| s.agents.live.focused.as_deref() == Some(a.id.as_str()));
    let mut label = "Master".to_owned();
    if s.master.creating {
        label.push_str(", starting");
    } else if state == Some(SessionState::Finished) {
        label.push_str(", unread reply");
    } else if let Some(st) = state.filter(|st| *st != SessionState::Idle) {
        label.push_str(&format!(", {}", crate::model::state_label(st, a.and_then(|a| s.run_secs(&a.id))).to_lowercase()));
    }
    let inner = if s.master.creating { Spinner::new().size(12.0).build(k) } else { icon(&MARK, 14.0).color(c.text_contrast).a11y_hidden() };
    // The accent lit from the top left, with a light rim; open, the rim is the text colour.
    let lit = c.bg_accent.mix(Color::WHITE, 0.12);
    let shade = c.bg_accent.mix(Color::BLACK, 0.35);
    let disc = el().size(22.0, 22.0).radius(11.0).center().fill(c.bg_accent).linear_gradient(std::f32::consts::PI * 0.85, [(0.0, lit), (1.0, shade)]).child(inner);
    let disc = if open { disc.border(1.5, c.text_base) } else { disc.border(1.0, Color::WHITE.alpha(0.45)) };
    let mut ring = el().size(22.0, 22.0).child(disc);
    if let Some(st) = state.filter(|st| *st != SessionState::Idle) {
        // Ringed in the widget's ground, so it reads over the accent's edge. A reply not yet read
        // is the unread dot, in the text's colour.
        let fill = if st == SessionState::Finished { c.text_base } else { crate::view::session_color(st, k) };
        let dot = el().size(8.0, 8.0).radius(4.0).fill(fill);
        let halo = el().size(12.0, 12.0).radius(6.0).center().fill(c.layer_01).child(dot);
        ring = ring.child(halo.pin(None, None, Some(-4.0), Some(-4.0)));
    }
    let button = el()
        .key("master-button")
        .role("button")
        .label(label)
        .help("Master (⇧⌘M): ask it to start and follow sessions for you")
        .padding(2.0)
        .radius(13.0)
        .child(ring)
        .on_press(|s: &mut State| s.open_master());
    k.interactive(button)
}

/// Master's small mark, beside a session of Master's on its ticket's card and tab.
pub fn mark(k: &Kit) -> El {
    icon(&MARK, 11.0).color(k.c.text_faint).label("Started by Master").help("Started by Master")
}

/// The widget's Master section: Master's sessions, folded from its header (`Settings::master_open`).
/// None while Master has none.
pub fn section(s: &State, sessions: &[&Session], k: &Kit, layer: &mut Vec<El>) -> Option<El> {
    if sessions.is_empty() {
        return None;
    }
    let c = &k.c;
    let folded = !s.settings.master_open;
    let header = row()
        .key("master-sessions-header")
        .role("button")
        .label(if folded { "Show Master's sessions" } else { "Hide Master's sessions" })
        .w_full()
        .center_y()
        .gap(6.0)
        .px(4.0)
        .py(2.0)
        .radius(k.radius.sm)
        .child(rune::icon(if folded { &rune_kit::glyphs::CARET_RIGHT } else { &rune_kit::glyphs::TRIANGLE_DOWN }, 12.0).color(c.text_faint))
        .child(icon(&MARK, 12.0).color(c.text_muted).a11y_hidden())
        .child(text("Master").font(k.ty.small_medium).color(c.text_muted))
        .child(text(sessions.len().to_string()).font(k.ty.small).color(c.text_faint))
        .child(el().grow(1.0))
        .on_press(|s: &mut State| s.update_settings(|st| st.master_open = !st.master_open));
    let mut sec = col().key("master-sessions").w_full().gap(2.0).child(k.interactive(header));
    if !folded {
        for sess in sessions {
            sec = sec.child(crate::view::session_row(s, sess, k, layer));
        }
    }
    Some(sec)
}

/// Settings › Master's model menu, by `Form::open`.
const MODEL_MENU: &str = "master-model";
/// The model menu's entry for following the Start agent dialog (`Settings::master_model` None).
const DEFAULT_MODEL: &str = "As the Start agent dialog";

/// Settings › Master: what it is, and the model its session is created on.
pub fn settings_section(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    use crate::setup::{error, note, section};
    use rune_kit::{Field, Select};
    let state = match (s.settings.opencode, s.master_session()) {
        (false, _) => ("OpenCode is off".to_owned(), k.c.text_faint),
        (true, Some(_)) => ("Started".to_owned(), crate::view::green(k)),
        (true, None) if s.master.creating => ("Starting".to_owned(), k.c.text_muted),
        (true, None) => ("Not started".to_owned(), k.c.text_faint),
    };
    let mut sec = section("setup-master", "Master", Some(state), k).child(note(
        "One long-running OpenCode session that starts and follows sessions in your checkouts for you, and is told when each one finishes, fails or asks something. Open it from its button over Sessions (⇧⌘M).",
        k,
    ));
    if let Some(e) = &s.master.error {
        sec = sec.child(error(format!("Couldn't start Master: {e}"), k));
    }
    if !s.settings.opencode {
        return sec;
    }
    let model = match s.offered_models() {
        None => note("Listing models", k),
        Some(Err(e)) => error(format!("Couldn't list models: {e}"), k),
        Some(Ok(models)) => {
            let labels = crate::agent::model_labels(&models);
            let mut options: Vec<(&str, &str)> = vec![("Junction", DEFAULT_MODEL)];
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
    sec.child(Field::new().label("Model").control(model).suffix("Used when its session is created; its chat's model picker changes it after.").build(k))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Owner;
    use serde_json::json;

    fn recorded(s: &mut State) -> (String, String) {
        s.settings.opencode = true;
        let master = AgentSession { id: "ses_m".into(), title: "Master".into(), owner: Owner::Master, sent: true, ..Default::default() };
        let child = AgentSession { id: "ses_c".into(), ticket_key: "LUM-7".into(), title: "LUM-7: Copy button".into(), owner: Owner::ByMaster, sent: true, ..Default::default() };
        let mine = AgentSession { id: "ses_u".into(), title: "Mine".into(), sent: true, ..Default::default() };
        s.set_agent_sessions(vec![master, child, mine]);
        ("ses_m".into(), "ses_c".into())
    }

    type Sent = tokio::sync::mpsc::UnboundedReceiver<Command>;

    /// Catches what `s` sends the worker.
    fn linked(s: &mut State) -> Sent {
        let (commands, rx) = tokio::sync::mpsc::unbounded_channel();
        s.link = Some(crate::sync::Link { commands, events: std::sync::mpsc::channel().1 });
        rx
    }

    fn wakes(rx: &mut Sent) -> Vec<Wake> {
        std::iter::from_fn(|| rx.try_recv().ok()).filter_map(|c| if let Command::Live(LiveCommand::WakeMaster(w)) = c { Some(*w) } else { None }).collect()
    }

    #[test]
    fn a_press_creates_master_once_then_opens_its_chat() {
        let mut s = crate::init();
        s.settings.opencode = true;
        s.open_master();
        assert!(s.master.creating);
        s.open_master();
        assert!(s.master.creating, "one creation at a time");
        s.master_failed("offline".into());
        assert!(!s.master.creating && s.master.error.is_some());
        s.open_master();
        assert!(s.master.creating && s.master.error.is_none(), "tried again");
        let master = AgentSession { id: "ses_m".into(), owner: Owner::Master, title: "Master".into(), sent: true, ..Default::default() };
        s.got_agent_sessions(1, vec![master]);
        assert!(!s.master.creating);
        assert_eq!(s.agents.live.chat.as_deref(), Some("ses_m"), "its chat opened");
        assert!(s.board_sessions().iter().all(|x| x.id != "ses_m"), "not a card, a row or Needs me");
    }

    #[test]
    fn masters_sessions_wake_it_and_stay_quiet_but_for_permissions() {
        let mut s = crate::init();
        let (_, child) = recorded(&mut s);
        let mut rx = linked(&mut s);
        let sid = json!({ "sessionID": child });
        assert!(s.master_notice("session.execution.succeeded", &sid, &child, &child, false), "quiet");
        assert!(s.master_notice("session.execution.succeeded", &sid, &child, &child, true), "a subagent still going: quiet, no wake yet");
        assert!(s.master_notice("session.execution.failed", &sid, &child, &child, false));
        let form = json!({ "form": { "id": "frm_1", "sessionID": child, "title": "Which store?", "fields": [] } });
        assert!(s.master_notice("form.created", &form, &child, &child, false));
        let perm = json!({ "id": "per_1", "sessionID": child, "action": "bash" });
        assert!(!s.master_notice("permission.asked", &perm, &child, &child, false), "the user hears of a permission");
        let sent = wakes(&mut rx);
        assert_eq!(sent[0].master, "ses_m");
        let ended: Vec<Ended> = sent.into_iter().map(|w| w.ended).collect();
        assert!(matches!(ended.as_slice(), [Ended::Finished, Ended::Failed, Ended::Question(_), Ended::Permission(_)]), "{ended:?}");
        let mine = json!({ "sessionID": "ses_u" });
        assert!(!s.master_notice("session.execution.succeeded", &mine, "ses_u", "ses_u", false), "the user's own sessions never reach Master");
        assert!(wakes(&mut rx).is_empty());
    }

    #[test]
    fn a_note_says_when_the_user_prompted_the_session() {
        let mut s = crate::init();
        let (_, child) = recorded(&mut s);
        let mut rx = linked(&mut s);
        s.master_prompted(&child, Prompter::User);
        s.master_prompted("ses_u", Prompter::User);
        assert!(!s.master.prompted.contains_key("ses_u"), "only Master's sessions");
        s.master_notice("session.execution.succeeded", &json!({}), &child, &child, false);
        s.master_prompted(&child, Prompter::Master);
        s.master_notice("session.execution.succeeded", &json!({}), &child, &child, false);
        s.apply(crate::sync::Event::PrWoke(vec![(child.clone(), "From GitHub: #7 conflicts with master".into()), ("ses_u".into(), "x".into())]));
        s.master_notice("session.execution.succeeded", &json!({}), &child, &child, false);
        let by: Vec<Prompter> = wakes(&mut rx).into_iter().map(|w| w.by).collect();
        assert_eq!(by, [Prompter::User, Prompter::Master, Prompter::PrWatch("From GitHub: #7 conflicts with master".into())]);
    }

    #[test]
    fn masters_own_runs_end_quietly() {
        let mut s = crate::init();
        let (master, _) = recorded(&mut s);
        let mut rx = linked(&mut s);
        assert!(s.master_notice("session.execution.succeeded", &json!({}), &master, &master, false), "no sound or notification");
        assert!(s.master_notice("session.execution.failed", &json!({}), &master, &master, false));
        let form = json!({ "form": { "id": "frm_2", "sessionID": master, "title": "Which checkout?", "fields": [] } });
        assert!(!s.master_notice("form.created", &form, &master, &master, false), "a question it asks me is mine");
        assert!(wakes(&mut rx).is_empty(), "Master isn't woken about itself");
    }

    #[test]
    fn sessions_change_hands_and_master_hears_of_it() {
        let mut s = crate::init();
        let (_, child) = recorded(&mut s);
        let mut rx = linked(&mut s);
        s.take_over("ses_u");
        assert!(wakes(&mut rx).is_empty(), "already mine");
        s.take_over(&child);
        assert_eq!(s.agents.sessions.iter().find(|a| a.id == child).unwrap().owner, Owner::User);
        assert!(!s.master_notice("session.execution.succeeded", &json!({}), &child, &child, false), "no longer Master's: I hear of it");
        s.hand_to_master("ses_u");
        assert_eq!(s.agents.sessions.iter().find(|a| a.id == "ses_u").unwrap().owner, Owner::ByMaster);
        let ended: Vec<(String, Ended)> = wakes(&mut rx).into_iter().map(|w| (w.session, w.ended)).collect();
        assert_eq!(ended, [(child, Ended::TakenOver), ("ses_u".into(), Ended::Handed)]);
        s.hand_to_master("ses_m");
        assert!(wakes(&mut rx).is_empty(), "Master isn't handed itself");
    }
}
