//! The live side of a ticket's OpenCode sessions in Junction: their status on the board, what
//! they wait on (approvals, questions) with controls to answer, Stop, and the chat pane: one
//! session's transcript with a reply box, beside the ticket's detail. The live thread
//! (`sources::opencode_live`) does the IO; this keeps what it reports and sends it what the
//! user does.
//!
//! The chat pane's session is the one in focus (the live thread keeps its transcript); none
//! while the pane is closed. A finished run shown there counts as seen.

use std::collections::HashMap;

use opencode_kit::model::{Field, FieldKind, Message, Part, Pending, ToolStatus, Transcript};
use rune::{El, ScrollSpec, TextEdit, col, el, row, text};
use rune_kit::shell::PaneState;
use rune_kit::{IconButton, IconButtonVariant, Kit, Markdown, Switch, TextArea, TextInput, glyphs};
use serde_json::{Value, json};

use crate::State;
use crate::model::{AgentSession, OPENCODE, Session, SessionState};
use crate::sources::opencode_live::{LiveCommand, LiveEvent, LiveSession};
use crate::sync::Command;
use crate::view::{amber, blue, button, green, red, session_color, state_dot};

/// Transcript messages shown: the newest.
const SHOWN_MESSAGES: usize = 40;

pub struct AgentLive {
    /// The chat pane, between the board and the ticket's detail.
    pub pane: PaneState,
    /// The session the chat pane shows.
    pub chat: Option<String>,
    /// Each watched session's status and requests, as last reported.
    pub sessions: Vec<LiveSession>,
    /// Whether the event stream is open; None before the live thread said.
    pub online: Option<Result<(), String>>,
    pub transcript: Option<Transcript>,
    /// The session the live thread keeps a transcript of (the last focus sent).
    pub focused: Option<String>,
    /// The sessions the live thread was last told to follow.
    watched: Vec<String>,
    /// Session and why the last request about it failed.
    pub errors: Vec<(String, String)>,
    pub followup: TextEdit,
    /// Form answers being filled in, by `form/field`: typed text, picked options, switches.
    pub texts: HashMap<String, TextEdit>,
    pub picks: HashMap<String, Vec<String>>,
    pub flags: HashMap<String, bool>,
    /// The idle time each session was last marked seen at, so it's sent once.
    viewed: HashMap<String, i64>,
}

impl Default for AgentLive {
    fn default() -> Self {
        AgentLive {
            pane: PaneState::new(440.0).range(340.0, 760.0).collapsed(),
            chat: None,
            sessions: Vec::new(),
            online: None,
            transcript: None,
            focused: None,
            watched: Vec::new(),
            errors: Vec::new(),
            followup: TextEdit::new(""),
            texts: HashMap::new(),
            picks: HashMap::new(),
            flags: HashMap::new(),
            viewed: HashMap::new(),
        }
    }
}

impl AgentLive {
    pub fn get(&self, id: &str) -> Option<&LiveSession> {
        self.sessions.iter().find(|s| s.id == id)
    }

    fn error(&self, id: &str) -> Option<&str> {
        self.errors.iter().find(|(s, _)| s == id).map(|(_, e)| e.as_str())
    }
}

fn field_key(form: &str, field: &str) -> String {
    format!("{form}/{field}")
}

impl State {
    fn live(&mut self, cmd: LiveCommand) {
        self.send(Command::Live(cmd));
    }

    /// Tells the live thread which sessions to follow, when that changed, and what to focus.
    pub fn watch_agents(&mut self) {
        if !self.settings.opencode {
            return;
        }
        let ids: Vec<String> = self.agents.sessions.iter().map(|s| s.id.clone()).collect();
        if ids != self.agents.live.watched {
            self.agents.live.watched = ids.clone();
            self.live(LiveCommand::Watch(ids));
        }
        self.sync_agent_focus();
    }

    /// OpenCode was turned on or off: start over, so the (new) live thread hears everything.
    pub fn reset_agent_live(&mut self) {
        self.agents.live = AgentLive::default();
        self.watch_agents();
    }

    /// The session whose transcript the chat pane shows, if it's open.
    fn wanted_focus(&self) -> Option<String> {
        if !self.settings.opencode || !self.agents.live.pane.is_open() {
            return None;
        }
        self.agents.live.chat.clone().filter(|id| self.agents.sessions.iter().any(|s| s.id == *id))
    }

    /// Opens the chat pane on `session`.
    pub fn open_chat(&mut self, session: &str) {
        self.agents.live.chat = Some(session.to_owned());
        self.agents.live.pane.set_open(true);
        self.sync_agent_focus();
    }

    pub fn close_chat(&mut self) {
        self.agents.live.pane.set_open(false);
        self.sync_agent_focus();
    }

    /// Moves focus to `wanted_focus` when it changed (cheap to call often).
    pub fn sync_agent_focus(&mut self) {
        let want = self.wanted_focus();
        if want != self.agents.live.focused {
            self.agents.live.focused = want.clone();
            self.agents.live.transcript = None;
            self.agents.live.followup = TextEdit::new("");
            self.live(LiveCommand::Focus(want));
        }
        self.mark_viewed();
    }

    /// A finished or failed run in focus has been seen.
    fn mark_viewed(&mut self) {
        let Some(id) = self.agents.live.focused.clone() else { return };
        let Some((state, Some(idle))) = self.agents.live.get(&id).map(|l| (l.state, l.idle)) else { return };
        if matches!(state, SessionState::Finished | SessionState::Failed) && self.agents.live.viewed.get(&id) != Some(&idle) {
            self.agents.live.viewed.insert(id.clone(), idle);
            self.live(LiveCommand::Viewed { session: id, idle });
        }
    }

    pub fn got_live(&mut self, e: LiveEvent) {
        let live = &mut self.agents.live;
        match e {
            LiveEvent::Sessions(v) => {
                live.sessions = v;
                self.mark_viewed();
            }
            LiveEvent::Online(r) => live.online = Some(r),
            LiveEvent::Transcript(t) => {
                if t.as_ref().is_none_or(|t| Some(&t.session) == live.focused.as_ref()) {
                    live.transcript = t;
                }
            }
            LiveEvent::Failed { session, error } => {
                live.errors.retain(|(s, _)| *s != session);
                live.errors.push((session, error));
            }
        }
    }

    /// Junction's OpenCode sessions with their live state, as the board takes them.
    pub fn board_sessions(&self) -> Vec<Session> {
        let mut all = Vec::new();
        if !self.settings.opencode {
            return all;
        }
        for a in &self.agents.sessions {
            let Some(l) = self.agents.live.get(&a.id) else { continue };
            let at = if l.updated > 0 { l.updated / 1000 } else { a.created_at };
            all.push(Session {
                id: a.id.clone(),
                title: a.title.clone(),
                provider: OPENCODE.into(),
                project: a.checkout.clone(),
                state: l.state,
                ticket_key: Some(a.ticket_key.clone()),
                last_activity: chrono::DateTime::from_timestamp(at, 0).map(|t| t.to_rfc3339()).unwrap_or_default(),
            });
        }
        all
    }

    fn clear_error(&mut self, session: &str) {
        self.agents.live.errors.retain(|(s, _)| s != session);
    }

    fn reply_permission(&mut self, session: String, request: String, decision: &'static str) {
        self.clear_error(&session);
        self.live(LiveCommand::Reply { session, request, decision });
    }

    fn answer_form(&mut self, form: &Pending) {
        let Pending::Form { id, session, fields, .. } = form else { return };
        let answer = form_answer(&self.agents.live, id, fields);
        self.clear_error(session);
        self.live(LiveCommand::Answer { session: session.clone(), form: id.clone(), answer });
    }

    fn cancel_form(&mut self, session: String, form: String) {
        self.clear_error(&session);
        self.live(LiveCommand::CancelForm { session, form });
    }

    fn stop_agent(&mut self, session: String) {
        self.clear_error(&session);
        self.live(LiveCommand::Stop(session));
    }

    fn send_followup(&mut self) {
        let text = self.agents.live.followup.text.trim().to_owned();
        let Some(session) = self.agents.live.focused.clone() else { return };
        if text.is_empty() {
            return;
        }
        self.agents.live.followup = TextEdit::new("");
        self.clear_error(&session);
        self.live(LiveCommand::Send { session, text });
    }

    fn pick(&mut self, key: &str, value: &str, multi: bool) {
        let picks = self.agents.live.picks.entry(key.to_owned()).or_default();
        if multi {
            match picks.iter().position(|v| v == value) {
                Some(i) => {
                    picks.remove(i);
                }
                None => picks.push(value.to_owned()),
            }
        } else {
            *picks = vec![value.to_owned()];
        }
    }
}

/// One field's answer, or None when it's empty.
fn field_answer(live: &AgentLive, form: &str, f: &Field) -> Option<Value> {
    let key = field_key(form, &f.key);
    let typed = live.texts.get(&key).map(|t| t.text.trim().to_owned()).filter(|t| !t.is_empty());
    let picked = live.picks.get(&key).filter(|p| !p.is_empty());
    match f.kind {
        FieldKind::Boolean => Some(Value::Bool(live.flags.get(&key).copied().unwrap_or(false))),
        FieldKind::Multi => picked.map(|p| json!(p)),
        FieldKind::Number => typed.and_then(|t| t.parse::<f64>().ok()).map(|n| json!(n)),
        FieldKind::Text => picked.and_then(|p| p.first().cloned()).or(typed).map(Value::String),
    }
}

/// `{ field: value }` for `reply_form`, empty fields left out.
fn form_answer(live: &AgentLive, form: &str, fields: &[Field]) -> Value {
    let map: serde_json::Map<String, Value> = fields.iter().filter_map(|f| field_answer(live, form, f).map(|v| (f.key.clone(), v))).collect();
    Value::Object(map)
}

fn form_ready(live: &AgentLive, form: &str, fields: &[Field]) -> bool {
    fields.iter().all(|f| !f.required || field_answer(live, form, f).is_some())
}

/// The live part of a session's card: status, requests, Stop, then the transcript when in
/// focus (or Read). For a session whose first prompt went.
pub fn live_body(s: &State, a: &AgentSession, k: &Kit) -> El {
    let live = &s.agents.live;
    let chatting = live.pane.is_open() && live.chat.as_deref() == Some(a.id.as_str());
    let mut body = col().w_full().gap(8.0).child(status_line(s, &a.id, k));
    // Its requests show here to answer without the chat; in the chat instead while it's open.
    if let Some(l) = live.get(&a.id).filter(|_| !chatting) {
        for p in &l.pending {
            body = body.child(pending(s, p, "card", k));
        }
    }
    if let Some(e) = live.error(&a.id).filter(|_| !chatting) {
        body = body.child(text(e.to_owned()).font(k.ty.small).color(red(k)).wrap());
    }
    let mut actions = row().gap(8.0);
    if is_running(s, &a.id) && !chatting {
        actions = actions.child(stop_button(&a.id, "card", k));
    }
    let id = a.id.clone();
    let chat = button(if chatting { "Chat open" } else { "Open chat" }).disabled(chatting).on_press(move |s: &mut State| s.open_chat(&id));
    body.child(actions.child(chat.build(k).key(format!("chat-{}", a.id))))
}

/// Whether the session has a run going (or one waiting on me).
fn is_running(s: &State, id: &str) -> bool {
    s.agents.live.get(id).is_some_and(|l| matches!(l.state, SessionState::Running | SessionState::WaitingApproval | SessionState::WaitingInput))
}

fn stop_button(id: &str, scope: &str, k: &Kit) -> El {
    let id_ = id.to_owned();
    button("Stop").on_press(move |s: &mut State| s.stop_agent(id_.clone())).build(k).key(format!("stop-{scope}-{id}"))
}

/// Status dot and label, then the model; or why there's no status.
fn status_line(s: &State, id: &str, k: &Kit) -> El {
    let c = &k.c;
    let live = &s.agents.live;
    match (live.get(id), &live.online) {
        (Some(l), _) => {
            let label = row().gap(6.0).center_y().child(state_dot(l.state, k)).child(text(l.state.label()).font(k.ty.small).color(session_color(l.state, k)));
            let mut line = row().w_full().center_y().gap(8.0).child(label);
            if let Some(m) = &l.model {
                line = line.child(text(m.clone()).font(k.ty.small).color(c.text_faint).truncate().grow(1.0).shrink().w(0.0));
            }
            line
        }
        (None, Some(Err(e))) => row().child(text(format!("OpenCode isn't connected: {e}")).font(k.ty.small).color(red(k)).wrap()),
        (None, _) => row().child(text("Connecting to OpenCode").font(k.ty.small).color(c.text_faint)),
    }
}

/// The chat pane: the session's ticket and status, what it waits on, its transcript filling
/// the height, and the reply box at the bottom.
pub fn chat_pane(s: &State, k: &Kit) -> El {
    let c = &k.c;
    let live = &s.agents.live;
    let pane = col().key("agent-chat").w_full().h_full().padding(16.0).gap(12.0);
    let Some(a) = live.chat.as_deref().and_then(|id| s.agents.sessions.iter().find(|x| x.id == id)) else {
        return pane;
    };
    let close = IconButton::new(&glyphs::CLOSE)
        .variant(IconButtonVariant::GhostMuted)
        .label("Close chat")
        .on_press(|s: &mut State| s.close_chat())
        .build(k)
        .key("close-chat");
    let head = row()
        .w_full()
        .center_y()
        .gap(8.0)
        .child(text(format!("{} · OpenCode", a.ticket_key)).font(k.ty.ui_medium).color(c.text_muted))
        .child(el().grow(1.0))
        .child(close);
    let title = a.title.split_once(": ").map(|(_, t)| t).unwrap_or(&a.title).to_owned();
    let mut top = col()
        .w_full()
        .gap(6.0)
        .child(head)
        .child(text(title).font(k.ty.body_medium).color(c.text_base).wrap().max_lines(2))
        .child(status_line(s, &a.id, k));
    if let Some(l) = live.get(&a.id) {
        for p in &l.pending {
            top = top.child(pending(s, p, "chat", k));
        }
    }
    if let Some(e) = live.error(&a.id) {
        top = top.child(text(e.to_owned()).font(k.ty.small).color(red(k)).wrap());
    }
    let running = is_running(s, &a.id);
    pane.child(top).child(transcript(live.transcript.as_ref(), k)).child(followup(s, running.then(|| stop_button(&a.id, "chat", k)), k))
}

fn pending(s: &State, p: &Pending, scope: &str, k: &Kit) -> El {
    let c = &k.c;
    let card = col().w_full().gap(6.0).padding(8.0).radius(k.radius.sm).border(1.0, amber(k));
    match p {
        Pending::Permission { id, session, action, resources, message, input } => {
            let mut card = card.key(format!("permission-{scope}-{id}")).child(text(format!("Wants to {action}")).font(k.ty.ui_medium).color(c.text_base));
            for r in resources.iter().take(4) {
                card = card.child(text(r.clone()).font(k.ty.mono).color(c.text_muted).truncate());
            }
            if resources.len() > 4 {
                card = card.child(text(format!("and {} more", resources.len() - 4)).font(k.ty.small).color(c.text_faint));
            }
            if !message.is_empty() {
                card = card.child(text(message.clone()).font(k.ty.small).color(c.text_muted).wrap());
            }
            for line in input.iter().take(6) {
                card = card.child(text(line.clone()).font(k.ty.mono).color(c.text_faint).truncate());
            }
            let answer = |label: &str, decision: &'static str| {
                let (session, request) = (session.clone(), id.clone());
                button(label).on_press(move |s: &mut State| s.reply_permission(session.clone(), request.clone(), decision)).build(k).key(format!("{decision}-{scope}-{id}"))
            };
            card.child(row().gap(8.0).flex_wrap().child(answer("Allow once", "once")).child(answer("Always allow", "always")).child(answer("Reject", "reject")))
        }
        Pending::Form { id, session, title, fields } => {
            let mut card = card.key(format!("form-{scope}-{id}")).child(text(if title.is_empty() { "A question".to_owned() } else { title.clone() }).font(k.ty.ui_medium).color(c.text_base));
            for f in fields {
                card = card.child(form_field(s, id, f, scope, k));
            }
            let (form, form_id, sess) = (p.clone(), id.clone(), session.clone());
            let submit = button("Answer").disabled(!form_ready(&s.agents.live, id, fields)).on_press(move |s: &mut State| s.answer_form(&form)).build(k).key(format!("answer-{scope}-{id}"));
            let dismiss = button("Dismiss").on_press(move |s: &mut State| s.cancel_form(sess.clone(), form_id.clone())).build(k).key(format!("dismiss-{scope}-{id}"));
            card.child(row().gap(8.0).child(submit).child(dismiss))
        }
    }
}

fn form_field(s: &State, form: &str, f: &Field, scope: &str, k: &Kit) -> El {
    let c = &k.c;
    let key = field_key(form, &f.key);
    let mut col_ = col().w_full().gap(4.0);
    if !f.title.is_empty() {
        col_ = col_.child(text(f.title.clone()).font(k.ty.small_medium).color(c.text_base).wrap());
    }
    if !f.description.is_empty() {
        col_ = col_.child(text(f.description.clone()).font(k.ty.small).color(c.text_muted).wrap());
    }
    if f.kind == FieldKind::Boolean {
        let on = s.agents.live.flags.get(&key).copied().unwrap_or(false);
        let k2 = key.clone();
        return col_.child(
            Switch::new(on)
                .label(if f.title.is_empty() { f.key.clone() } else { f.title.clone() })
                .on_toggle(move |s: &mut State| {
                    let v = s.agents.live.flags.entry(k2.clone()).or_insert(false);
                    *v = !*v;
                })
                .build(k)
                .key(format!("flag-{scope}-{key}")),
        );
    }
    let multi = f.kind == FieldKind::Multi;
    if !f.options.is_empty() {
        let picked = s.agents.live.picks.get(&key).cloned().unwrap_or_default();
        let mut options = row().w_full().gap(6.0).flex_wrap();
        for o in &f.options {
            let chosen = picked.contains(&o.value);
            let label = if chosen { format!("✓ {}", o.label) } else { o.label.clone() };
            let (k2, value) = (key.clone(), o.value.clone());
            let mut b = button(label).on_press(move |s: &mut State| s.pick(&k2, &value, multi));
            if !o.description.is_empty() {
                b = b.help(o.description.clone());
            }
            options = options.child(b.build(k).key(format!("option-{scope}-{key}-{}", o.value)));
        }
        col_ = col_.child(options);
        if !f.custom {
            return col_;
        }
    }
    let empty = TextEdit::new("");
    let edit = s.agents.live.texts.get(&key).unwrap_or(&empty);
    let k2 = key.clone();
    col_.child(
        TextInput::new(edit)
            .label(if f.title.is_empty() { f.key.clone() } else { f.title.clone() })
            .placeholder(if f.options.is_empty() { "Answer" } else { "Or your own answer" })
            .width(None)
            .on_edit(move |s: &mut State| s.agents.live.texts.entry(k2.clone()).or_insert_with(|| TextEdit::new("")))
            .build(k)
            .key(format!("text-{scope}-{key}")),
    )
}

fn tool_color(status: &ToolStatus, k: &Kit) -> rune::Color {
    match status {
        ToolStatus::Pending | ToolStatus::Running => blue(k),
        ToolStatus::Completed => green(k),
        ToolStatus::Error => red(k),
    }
}

/// The newest messages: what I said, what it said, and one line per tool call.
fn transcript(t: Option<&Transcript>, k: &Kit) -> El {
    let c = &k.c;
    let frame = col().key("agent-transcript").w_full().grow(1.0).shrink().min_h(0.0).padding(12.0).gap(10.0).radius(k.radius.sm).fill(k.c.layer_02);
    let Some(t) = t else {
        return frame.child(text("Loading the transcript").font(k.ty.small).color(c.text_faint));
    };
    if t.messages.is_empty() {
        return frame.child(text("Nothing yet").font(k.ty.small).color(c.text_faint));
    }
    let mut list = col().w_full().gap(10.0);
    for m in &t.messages[t.messages.len().saturating_sub(SHOWN_MESSAGES)..] {
        match m {
            Message::User { text: said, .. } => {
                list = list.child(col().w_full().gap(2.0).child(text("You").font(k.ty.small_medium).color(c.text_faint)).child(text(said.clone()).font(k.ty.ui).color(c.text_base).wrap().max_lines(6)));
            }
            Message::Assistant(a) => {
                for part in &a.parts {
                    match part {
                        Part::Text { text: said } if !said.trim().is_empty() => list = list.child(Markdown::new(said.as_str()).wrap_anywhere(true).build(k)),
                        Part::Tool { name, status, title, .. } => {
                            let line = row()
                                .w_full()
                                .center_y()
                                .gap(6.0)
                                .child(el().size(6.0, 6.0).radius(3.0).fill(tool_color(status, k)))
                                .child(text(name.clone()).font(k.ty.small_medium).color(c.text_muted))
                                .child(text(title.clone()).font(k.ty.small).color(c.text_faint).truncate().grow(1.0).shrink().w(0.0));
                            list = list.child(line);
                        }
                        _ => {}
                    }
                }
                if let Some(e) = &a.error {
                    list = list.child(text(e.clone()).font(k.ty.small).color(red(k)).wrap());
                }
            }
            Message::Note { text: cmd, failed, .. } => {
                list = list.child(text(cmd.clone()).font(k.ty.mono).color(if *failed { red(k) } else { c.text_muted }).truncate());
            }
            _ => {}
        }
    }
    frame.scroll(ScrollSpec { stick_bottom: true }).child(list)
}

/// The reply box, with Stop beside Send while a run goes.
fn followup(s: &State, stop: Option<El>, k: &Kit) -> El {
    let ready = !s.agents.live.followup.text.trim().is_empty();
    let input = TextArea::new(&s.agents.live.followup)
        .label("Reply to the agent")
        .placeholder("Reply, or steer it while it works")
        .auto_grow(2, 6)
        .width(None)
        .on_edit(|s: &mut State| &mut s.agents.live.followup)
        .build(k)
        .key("agent-followup");
    let send = button("Send").disabled(!ready).on_press(|s: &mut State| s.send_followup()).build(k).key("agent-send");
    let mut buttons = row().w_full().justify_end().gap(8.0);
    if let Some(stop) = stop {
        buttons = buttons.child(stop);
    }
    col().w_full().gap(6.0).child(input).child(buttons.child(send))
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencode_kit::model::FieldOption;

    fn field(key: &str, kind: FieldKind, options: &[&str], required: bool) -> Field {
        Field {
            key: key.into(),
            title: key.into(),
            description: String::new(),
            kind,
            options: options.iter().map(|o| FieldOption { value: (*o).into(), label: (*o).into(), description: String::new() }).collect(),
            custom: false,
            required,
        }
    }

    #[test]
    fn form_answers_by_field_kind() {
        let mut live = AgentLive::default();
        let fields = vec![
            field("pick", FieldKind::Text, &["a", "b"], true),
            field("many", FieldKind::Multi, &["x", "y"], false),
            field("n", FieldKind::Number, &[], false),
            field("ok", FieldKind::Boolean, &[], false),
            field("why", FieldKind::Text, &[], false),
        ];
        assert!(!form_ready(&live, "frm", &fields), "pick is required");
        live.picks.insert("frm/pick".into(), vec!["b".into()]);
        live.picks.insert("frm/many".into(), vec!["x".into(), "y".into()]);
        live.texts.insert("frm/n".into(), TextEdit::new(" 3 "));
        live.flags.insert("frm/ok".into(), true);
        assert!(form_ready(&live, "frm", &fields));
        assert_eq!(form_answer(&live, "frm", &fields), json!({"pick": "b", "many": ["x", "y"], "n": 3.0, "ok": true}), "the empty one's left out");
    }

    #[test]
    fn focus_is_the_open_chats_session() {
        let mut s = crate::init();
        crate::scene_agents(&mut s);
        s.sync_agent_focus();
        assert_eq!(s.agents.live.focused, None, "the ticket's detail alone doesn't open a chat");
        s.open_chat("ses_2");
        assert_eq!(s.agents.live.focused.as_deref(), Some("ses_2"));
        s.open_chat("ses_1");
        assert_eq!(s.agents.live.focused.as_deref(), Some("ses_1"));
        s.close_chat();
        assert_eq!(s.agents.live.focused, None);
        assert_eq!(s.agents.live.chat.as_deref(), Some("ses_1"), "reopens where it was");
    }

    #[test]
    fn selecting_another_ticket_closes_the_chat() {
        let mut s = crate::init();
        crate::scene_agents(&mut s);
        s.open_chat("ses_2");
        s.select("ENROLY-6268");
        assert!(s.agents.live.pane.is_open(), "the same ticket keeps it");
        s.select("ENROLY-6268");
        s.select("ENROLY-6268");
        assert!(s.agents.live.pane.is_open(), "closing and reopening its detail keeps it");
        s.select("ENROLY-6890");
        assert!(!s.agents.live.pane.is_open());
        assert_eq!(s.agents.live.focused, None);
    }

    #[test]
    fn a_finished_run_in_the_chat_is_marked_seen_once() {
        let mut s = crate::init();
        crate::scene_agents(&mut s);
        let finished = LiveSession { id: "ses_2".into(), state: SessionState::Finished, pending: vec![], model: None, updated: 0, idle: Some(5) };
        s.got_live(LiveEvent::Sessions(vec![finished.clone()]));
        assert_eq!(s.agents.live.viewed.get("ses_2"), None, "not until it's shown");
        s.open_chat("ses_2");
        assert_eq!(s.agents.live.viewed.get("ses_2"), Some(&5));
        let board: Vec<Session> = s.board_sessions().into_iter().filter(|x| x.provider == OPENCODE).collect();
        assert_eq!(board.len(), 1);
        assert_eq!(board[0].state, SessionState::Finished);
        assert_eq!(board[0].ticket_key.as_deref(), Some("ENROLY-6268"));
    }
}
