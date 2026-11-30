//! The chat pane: OpenCode Desktop's own session view (opencode-rune's `session-view`), hosted
//! by Junction's `State`. Its timeline draws the focused session's transcript, its composer
//! sends replies, and its dock stands in for the composer while the session waits on an
//! approval or a question. The live thread supplies the transcript and the requests
//! (`agent_live`); the replies go back to it.

use opencode_kit::model::{Message, Pending, Transcript};
use rune::{Cx, El, Key, KeyEvent, TextEdit, Tx, col, el, row, text};
use rune_kit::{IconButton, IconButtonVariant, Kit, glyphs};
use session_view::composer::ComposerHost;
use session_view::dock::{Dock, DockHost};
use session_view::palette::{Pal, pal};
use session_view::TimelineHost;

use crate::State;
use crate::sources::opencode_live::LiveCommand;
use crate::view::red;

/// The session view's palette for Junction's light or dark kit.
pub fn palette(k: &Kit) -> &'static Pal {
    pal(k.dark)
}

impl TimelineHost for State {
    fn knobs(&self) -> &rune_knobs::Knobs {
        &self.agents.live.knobs
    }
    fn clock(&self) -> f64 {
        self.agents.live.clock
    }
    fn now_ms(&self) -> i64 {
        self.agents.live.now_ms
    }
    fn active_session_id(&self) -> Option<&str> {
        self.agents.live.focused.as_deref()
    }
    fn transcript(&self, session: &str) -> Option<&Transcript> {
        self.agents.live.transcript.as_ref().filter(|t| t.session == session)
    }
    fn session_directory(&self, session: &str) -> Option<&str> {
        self.agents.sessions.iter().find(|a| a.id == session).map(|a| a.directory.as_str())
    }
    fn session_title(&self, session: &str) -> Option<String> {
        self.agents.sessions.iter().find(|a| a.id == session).map(|a| a.title.clone())
    }
    fn is_session_live(&self, session: &str) -> bool {
        self.agent_running(session)
    }

    // `session_view::delegate_view_state!`, which takes a field of `self` and not a path.
    fn expanded(&self) -> &session_view::disclosure::Disclosures {
        &self.agents.live.view.expanded
    }
    fn expanded_mut(&mut self) -> &mut session_view::disclosure::Disclosures {
        &mut self.agents.live.view.expanded
    }
    fn copied_state(&self) -> &session_view::copied::Copied {
        &self.agents.live.view.copied
    }
    fn copied_state_mut(&mut self) -> &mut session_view::copied::Copied {
        &mut self.agents.live.view.copied
    }
    fn working_state(&self) -> &session_view::working::Working {
        &self.agents.live.view.working
    }
    fn working_state_mut(&mut self) -> &mut session_view::working::Working {
        &mut self.agents.live.view.working
    }
    fn diagrams(&self) -> &session_view::diagram::Diagrams {
        &self.agents.live.view.diagram
    }
    fn diagrams_mut(&mut self) -> &mut session_view::diagram::Diagrams {
        &mut self.agents.live.view.diagram
    }
    fn media_store(&self) -> &session_view::images::MediaStore {
        &self.agents.live.view.media
    }
    fn media_store_mut(&mut self) -> &mut session_view::images::MediaStore {
        &mut self.agents.live.view.media
    }
    fn line_hold(&self) -> &session_view::line_reveal::Hold {
        &self.agents.live.view.line_hold
    }
    fn line_hold_mut(&mut self) -> &mut session_view::line_reveal::Hold {
        &mut self.agents.live.view.line_hold
    }
    fn ends(&self) -> &session_view::jump::Ends {
        &self.agents.live.view.ends
    }
    fn ends_mut(&mut self) -> &mut session_view::jump::Ends {
        &mut self.agents.live.view.ends
    }
    fn math_client(&self) -> Option<&rune_kit::math::Client> {
        Some(&self.agents.live.view.math)
    }
}

impl ComposerHost for State {
    fn composer_edit(&self) -> &TextEdit {
        &self.agents.live.composer
    }
    fn composer_edit_mut(&mut self) -> &mut TextEdit {
        &mut self.agents.live.composer
    }
    fn composer_busy(&self) -> bool {
        self.agents.live.focused.as_deref().is_some_and(|id| self.agent_running(id))
    }
    /// A reply goes to the session now: while it runs, the server steers the run with it.
    fn composer_send(&mut self, tx: &mut Tx) {
        let text = self.agents.live.composer.text.trim().to_owned();
        let Some(session) = self.agents.live.focused.clone() else { return };
        if text.is_empty() {
            return;
        }
        // Its bubble shows now, under the id the server's copy will carry (the live thread
        // echoes it into its own copy too, so its next snapshot keeps it).
        let id = opencode_kit::client::message_id();
        if let Some(t) = self.agents.live.transcript.as_mut().filter(|t| t.session == session) {
            t.messages.push(Message::User { id: id.clone(), text: text.clone() });
        }
        let focused = self.agents.live.composer.focused;
        self.agents.live.composer = TextEdit::new("");
        self.agents.live.composer.focused = focused;
        self.clear_agent_error(&session);
        session_view::composer::land(self, &session, &id, "prompt", tx);
        self.live(LiveCommand::Send { session, text, id });
        tx.instant();
    }
    fn composer_stop(&mut self, tx: &mut Tx) {
        if let Some(session) = self.agents.live.focused.clone() {
            self.stop_agent(session);
        }
        tx.instant();
    }
    fn composer_placeholder(&self) -> String {
        "Reply, or steer it while it works".into()
    }
    fn composer_face(&self, p: &Pal) -> Option<Vec<El>> {
        session_view::dock::face(self, p)
    }
    fn composer_face_bare(&self) -> bool {
        session_view::dock::bare(self)
    }
}

impl DockHost for State {
    fn dock(&self) -> &Dock {
        &self.agents.live.dock
    }
    fn dock_mut(&mut self) -> &mut Dock {
        &mut self.agents.live.dock
    }
    /// The live thread already gathers a session's subagents' requests onto it.
    fn dock_pending(&self, id: &str) -> Vec<Pending> {
        self.agents.live.get(id).map(|l| l.pending.clone()).unwrap_or_default()
    }
    fn dock_parent(&self, _id: &str) -> Option<String> {
        None
    }
    fn dock_reply_permission(&mut self, id: &str, decision: &str) {
        let Some(session) = self.agents.live.request(id).map(|p| p.session().to_owned()) else { return };
        self.agents.live.answered.insert(id.to_owned());
        self.clear_agent_error(&session);
        self.live(LiveCommand::Reply { session, request: id.to_owned(), decision: decision.to_owned() });
    }
    fn dock_submit_form(&mut self, id: &str) {
        let Some(Pending::Form { session, fields, .. }) = self.agents.live.request(id).cloned() else { return };
        let Some(answer) = self.agents.live.dock.answer(id, &fields) else { return };
        self.agents.live.answered.insert(id.to_owned());
        self.clear_agent_error(&session);
        self.live(LiveCommand::Answer { session, form: id.to_owned(), answer });
    }
    fn dock_dismiss_form(&mut self, id: &str) {
        let Some(session) = self.agents.live.request(id).map(|p| p.session().to_owned()) else { return };
        self.agents.live.answered.insert(id.to_owned());
        self.live(LiveCommand::CancelForm { session, form: id.to_owned() });
    }
    fn dock_waiting(&self, id: &str) -> bool {
        self.agents.live.request(id).is_some()
    }
    fn dock_busy(&self, id: &str) -> bool {
        self.agents.live.answered.contains(id)
    }
    fn dock_pane_h(&self) -> Option<f32> {
        rune::memo::layout_with("agent-chat", |r| r[3])
    }
}

/// One frame of the session view's animations and timers, and the dock opening or closing as
/// requests come and go.
pub fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    s.agents.live.clock = now;
    s.agents.live.now_ms = chrono::Utc::now().timestamp_millis();
    let shown = session_view::dock::shown(s);
    let mut changed = false;
    if shown != s.agents.live.dock_shown {
        s.agents.live.dock_shown = shown;
        session_view::dock::morph(s, tx);
        changed = true;
    }
    if s.agents.live.focused.is_some() {
        changed |= session_view::poll(s, now, tx);
    }
    changed
}

/// Escape closes an open diagram or image first, as in OpenCode.
pub fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.key == Key::Escape && s.agents.live.view.diagram.is_open() {
        session_view::diagram::close(s, tx);
        return true;
    }
    false
}

/// The session view's overlays (full-size images, diagrams, a tool's details).
pub fn overlays(s: &State, k: &Kit, cx: &mut Cx<State>) -> Vec<El> {
    if s.agents.live.focused.is_none() {
        return Vec::new();
    }
    session_view::overlays(s, palette(k), cx)
}

/// The chat pane: which session it is and its status, then the timeline and the composer (or
/// the dock, while the session waits on me).
pub fn chat_pane(s: &State, k: &Kit) -> El {
    let c = &k.c;
    let live = &s.agents.live;
    let pane = col().key("agent-chat").w_full().h_full();
    let Some(a) = live.chat.as_deref().and_then(|id| s.agents.sessions.iter().find(|x| x.id == id)) else {
        return pane;
    };
    let close = IconButton::new(&glyphs::CLOSE)
        .variant(IconButtonVariant::GhostMuted)
        .label("Close chat")
        .on_press(|s: &mut State| s.close_chat())
        .build(k)
        .key("close-chat");
    let title = a.title.split_once(": ").map(|(_, t)| t).unwrap_or(&a.title).to_owned();
    let mut head = col()
        .w_full()
        .gap(6.0)
        .padding(16.0)
        .pb(8.0)
        .child(row().w_full().center_y().gap(8.0).child(text(format!("{} · OpenCode", a.ticket_key)).font(k.ty.ui_medium).color(c.text_muted)).child(el().grow(1.0)).child(close))
        .child(text(title).font(k.ty.body_medium).color(c.text_base).wrap().max_lines(2))
        .child(crate::agent_live::status_line(s, &a.id, k));
    if let Some(e) = live.error(&a.id) {
        head = head.child(text(e.to_owned()).font(k.ty.small).color(red(k)).wrap());
    }
    let p = palette(k);
    let Some(id) = live.focused.as_deref() else { return pane.child(head) };
    let timeline = session_view::timeline_area(s, p, id, live.transcript.as_ref(), Vec::new(), None);
    pane.child(head).child(el().w_full().grow(1.0).shrink().min_h(0.0).child(timeline)).child(session_view::composer::dock(s, p))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> State {
        let mut s = crate::init();
        crate::scene_agent_live(&mut s);
        s
    }

    #[test]
    fn the_dock_shows_the_focused_sessions_request_and_answers_it_once() {
        let mut s = state();
        assert_eq!(session_view::dock::shown(&s).as_deref(), Some("per_1"));
        assert!(s.dock_waiting("per_1"));
        s.dock_reply_permission("per_1", "once");
        assert!(s.dock_busy("per_1"), "its buttons are off until the stream confirms");
        // The stream confirms: the request is gone, and so is the busy mark.
        let mut l = s.agents.live.sessions[0].clone();
        l.pending.clear();
        s.got_live(crate::sources::opencode_live::LiveEvent::Sessions(vec![l]));
        assert!(!s.dock_busy("per_1"));
        assert_eq!(session_view::dock::shown(&s), None);
    }

    #[test]
    fn a_form_answer_comes_from_the_docks_picks() {
        let mut s = crate::init();
        crate::scene_agent_question(&mut s);
        assert_eq!(session_view::dock::shown(&s).as_deref(), Some("frm_1"));
        s.dock_submit_form("frm_1");
        assert!(s.dock_busy("frm_1"));
    }

    #[test]
    fn the_composer_is_busy_while_the_focused_session_runs_and_sends_nothing_empty() {
        let mut s = crate::init();
        crate::scene_agent_chat(&mut s);
        assert!(s.composer_busy());
        s.agents.live.composer = TextEdit::new("   ");
        let mut tx = Tx::default();
        s.composer_send(&mut tx);
        assert_eq!(s.agents.live.composer.text, "   ", "blank text isn't sent");
        let before = s.agents.live.transcript.as_ref().unwrap().messages.len();
        s.agents.live.composer = TextEdit::new("Add a test");
        s.composer_send(&mut tx);
        assert_eq!(s.agents.live.composer.text, "", "sent, and the box clears");
        let t = s.agents.live.transcript.as_ref().unwrap();
        assert_eq!(t.messages.len(), before + 1, "its bubble shows at once");
        assert!(matches!(t.messages.last(), Some(Message::User { text, .. }) if text == "Add a test"));
    }
}
