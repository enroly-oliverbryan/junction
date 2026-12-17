//! Auto-accept permissions, as OpenCode Desktop has it (`opencode-feature-timeline-extras`'
//! `auto_accept`, with `State` as its host): while it's on for a session, each permission it asks
//! for is answered "once" the moment Junction hears of it, waiting ones included, with no card,
//! sound, notification or digest entry. Questions, and permissions the server marks required,
//! still wait for me. On or off by default (Settings › Chat), and per checkout: ⇧⌘A, or the
//! composer's Auto-accept pill, sets it for the focused session's checkout (Desktop's project).
//! The pill shows while the focused session auto-accepts.

use std::borrow::Cow;

use opencode_feature_timeline_extras::auto_accept::{self as aa, AutoAcceptHost};
use opencode_kit::model::Pending;
use rune::{El, KeyEvent, Tx, icon, row, text};
use session_view::palette::Pal;

use crate::State;
use crate::sources::opencode_live::LiveCommand;

/// A shield with a tick: the composer's Auto-accept pill.
static SHIELD: rune::Icon = rune::Icon {
    name: "junction-auto-accept",
    view: 16.0,
    body: r#"<path d="M8 1.8L13 3.6V7.6C13 10.6 10.9 13.1 8 14.2C5.1 13.1 3 10.6 3 7.6V3.6L8 1.8Z" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round" fill="none"/><path d="M5.8 8L7.3 9.5L10.3 6.5" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

impl AutoAcceptHost for State {
    fn auto_accept_default(&self) -> bool {
        self.settings.auto_accept
    }
    fn project_auto_accept(&self, _scope: &str, checkout: &str) -> Option<bool> {
        self.settings.auto_accept_checkouts.get(checkout).copied()
    }
    fn set_auto_accept_default(&mut self, on: bool) {
        self.update_settings(|s| s.auto_accept = on);
    }
    fn set_project_auto_accept_override(&mut self, _scope: &str, checkout: &str, on: Option<bool>) {
        self.update_settings(|s| match on {
            Some(on) => {
                s.auto_accept_checkouts.insert(checkout.to_owned(), on);
            }
            None => {
                s.auto_accept_checkouts.remove(checkout);
            }
        });
    }
    /// One OpenCode service.
    fn session_scope(&self, _session: &str) -> Cow<'_, str> {
        Cow::Borrowed("local")
    }
    fn active_scope(&self) -> Cow<'_, str> {
        Cow::Borrowed("local")
    }
    /// The checkout the session (or the recorded session a subagent's belongs to) was started
    /// in; none for a session without one, which follows the default.
    fn project_id_for_session(&self, session: &str) -> Option<&str> {
        let live = &self.agents.live;
        let root = self.agents.sessions.iter().any(|a| a.id == session).then_some(session).or_else(|| live.notices.root_of(session)).or_else(|| {
            live.sessions.iter().find(|l| l.pending.iter().any(|p| p.session() == session)).map(|l| l.id.as_str())
        })?;
        self.agents.sessions.iter().find(|a| a.id == root).map(|a| a.checkout.as_str()).filter(|c| !c.is_empty())
    }
    fn pending(&self) -> &[Pending] {
        &self.agents.live.pending
    }
    fn reply_permission(&mut self, id: &str, decision: &str) {
        let live = &mut self.agents.live;
        let Some(session) = live.request(id).map(|p| p.session().to_owned()) else { return };
        if !live.answered.insert(id.to_owned()) {
            return;
        }
        self.live(LiveCommand::Reply { session, request: id.to_owned(), decision: decision.to_owned() });
    }
}

impl State {
    /// Whether `session`'s permissions are approved without asking.
    pub(crate) fn auto_accepts(&self, session: &str) -> bool {
        aa::auto_accepts(self, session)
    }

    /// The sessions' requests changed: every one waiting is listed for the feature, and those
    /// auto-accept covers are answered.
    pub(crate) fn auto_accept_pending(&mut self) {
        let live = &mut self.agents.live;
        live.pending = live.sessions.iter().flat_map(|l| l.pending.iter().cloned()).collect();
        let live = &self.agents.live;
        let covered: Vec<String> = live
            .pending
            .iter()
            .filter(|p| matches!(p, Pending::Permission { required: false, .. }) && !live.answered.contains(p.id()))
            .map(|p| (p.id().to_owned(), p.session().to_owned()))
            .filter(|(_, session)| self.auto_accepts(session))
            .map(|(id, _)| id)
            .collect();
        for id in covered {
            self.reply_permission(&id, "once");
        }
    }

    /// Whether a `permission.asked` notice under recorded session `root` is one auto-accept
    /// answers, so it stays quiet.
    pub(crate) fn auto_accepted_notice(&self, ty: &str, data: &serde_json::Value, root: &str) -> bool {
        ty == "permission.asked" && data["metadata"]["required"].as_bool() != Some(true) && self.auto_accepts(root)
    }
}

/// ⇧⌘A, from anywhere the chat shows: on or off for the focused session's checkout (the default
/// when it has none).
pub fn key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if !opencode_ui::keymap::Bind::AutoAccept.matches(ev) || s.agents.live.focused.is_none() {
        return false;
    }
    toggle(s, tx);
    true
}

/// Desktop's toggle (`auto_accept::toggle_auto_accept`), saying "checkout" where it says
/// "project": the focused session's checkout takes its own choice, back to the default when they
/// match; with no checkout, the default changes. A toast says what it did.
pub fn toggle(s: &mut State, tx: &mut Tx) {
    tx.instant();
    let on = !aa::auto_accepting(s);
    let checkout = s.agents.live.focused.as_deref().and_then(|id| s.project_id_for_session(id)).map(str::to_owned);
    let default = s.settings.auto_accept;
    match &checkout {
        Some(c) => aa::set_project_auto_accept(s, c, (on != default).then_some(on)),
        None => aa::set_auto_accept(s, on),
    }
    let (title, description) = match (on, &checkout) {
        (false, Some(c)) => ("Auto-accept off".to_owned(), format!("Permissions in {c} wait for you again")),
        (false, None) => ("Auto-accept off".to_owned(), "Permissions wait for you again".to_owned()),
        (true, Some(c)) => (format!("Auto-accepting permissions in {c}"), "Its sessions' permission requests are approved without asking".to_owned()),
        (true, None) => ("Auto-accepting permissions".to_owned(), "Permission requests are approved without asking".to_owned()),
    };
    opencode_ui::toast::say(s, title, description);
}

/// The composer's Auto-accept pill, while the focused session auto-accepts: a press turns it off.
pub fn pill(s: &State, p: &Pal) -> Option<El> {
    if !aa::auto_accepting(s) || s.agents.live.focused.is_none() {
        return None;
    }
    Some(
        row()
            .key("auto-accept")
            .role("button")
            .label("Auto-accept permissions: on")
            .help("Permissions are approved without asking. Press to turn off")
            .help_keys(opencode_ui::keymap::Bind::AutoAccept.keycaps())
            .h(24.0)
            .px(8.0)
            .gap(5.0)
            .center_y()
            .radius(6.0)
            .hover(p.hover)
            .press(p.pressed)
            .child(icon(&SHIELD, 14.0).color(p.text))
            .child(text("Auto-accept").font(session_view::style::UI).color(p.text))
            .on_press(|s: &mut State, tx: &mut Tx| toggle(s, tx)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn permission(id: &str, session: &str, required: bool) -> Pending {
        Pending::Permission { id: id.into(), session: session.into(), action: "bash".into(), resources: vec!["ls".into()], message: String::new(), input: vec![], can_save: false, required, automation: None }
    }

    #[test]
    fn auto_accept_answers_what_it_covers_and_follows_the_checkout() {
        let mut s = crate::init();
        crate::scene_agent_chat(&mut s);
        let id = s.agents.live.focused.clone().unwrap();
        let checkout = s.agents.sessions.iter().find(|a| a.id == id).unwrap().checkout.clone();
        assert!(!checkout.is_empty());
        s.agents.live.sessions.iter_mut().find(|l| l.id == id).unwrap().pending = vec![permission("per_a", &id, false), permission("per_r", &id, true)];
        s.agents.live.answered.clear();
        s.auto_accept_pending();
        assert!(s.agents.live.answered.is_empty(), "off by default");

        let mut tx = Tx::default();
        toggle(&mut s, &mut tx);
        assert_eq!(s.settings.auto_accept_checkouts.get(&checkout), Some(&true), "set for the session's checkout");
        assert_eq!(s.toasts.current().map(|t| t.title.clone()), Some(format!("Auto-accepting permissions in {checkout}")));
        assert!(s.agents.live.answered.contains("per_a"), "the waiting one is answered");
        assert!(!s.agents.live.answered.contains("per_r"), "a required one still waits");
        assert!(pill(&s, &crate::chat::palette(&crate::theme::kit(&s.settings.look()))).is_some());

        toggle(&mut s, &mut tx);
        assert_eq!(s.settings.auto_accept_checkouts.get(&checkout), None, "back to the default, which is off");
        assert!(!s.auto_accepts(&id));
    }
}
