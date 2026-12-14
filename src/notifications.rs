//! System notifications for Junction's OpenCode sessions, from opencode-rune's
//! `opencode-feature-notifications` (OpenCode Desktop's), with `State` as its host: a permission
//! asked, a question waiting or a run finished (on by default), a run failed (off), each a switch
//! in Settings. Only while Junction isn't the focused app; a click opens the session's chat, and a
//! permission's or question's buttons answer it from the notification.
//!
//! The live thread passes the events on (`LiveEvent::Notice`, `LiveEvent::Settled`), only for the
//! families of the sessions Junction started, so every one of them has a "tab": its chat.

use std::collections::HashMap;

use opencode_feature_notifications::{self as notifications, Kinds, NotificationReply, NotificationsHost, Notifier};
use opencode_kit::model::Pending;
use rune::Tx;
use serde_json::Value;
use session_view::dock::DockHost;

use crate::State;
use crate::sources::opencode_live::LiveCommand;

/// The notifier, and the root each session that asked something belongs to.
#[derive(Default)]
pub struct Notices {
    pub notifier: Notifier,
    roots: HashMap<String, String>,
}

impl Notices {
    /// The recorded session a subagent that asked something belongs to.
    pub fn root_of(&self, session: &str) -> Option<&str> {
        self.roots.get(session).map(String::as_str)
    }

    /// Forgets subagents whose root isn't in `recorded`.
    pub fn forget_others(&mut self, recorded: &[String]) {
        self.roots.retain(|_, root| recorded.contains(root));
    }
}

/// A stream event a notification may be posted for (`LiveEvent::Notice`).
pub fn event(s: &mut State, ty: &str, data: &Value, session: &str, root: &str, running_child: bool) {
    if session != root {
        s.agents.live.notices.roots.insert(session.to_owned(), root.to_owned());
    }
    if quiet(s, ty, root) {
        return;
    }
    notifications::notify_event(s, ty, data, session, running_child, &mut |want| want);
}

/// The master runs on every digest: only what it asks of me posts, not its runs ending.
fn quiet(s: &State, ty: &str, root: &str) -> bool {
    ty.starts_with("session.execution.") && s.is_master(root)
}

/// A request was answered or cancelled, here or elsewhere: its notification goes.
pub fn settled(s: &mut State, request: &str) {
    notifications::answered(s, request);
}

/// The chat shows `session`: its run's notification goes.
pub fn seen(s: &mut State, session: &str) {
    notifications::seen(s, session);
}

/// Connects the system's notifications the first time, and takes their clicks.
pub fn poll(s: &mut State, tx: &mut Tx) -> bool {
    notifications::poll(s, tx)
}

impl NotificationsHost for State {
    fn notifier(&self) -> &Notifier {
        &self.agents.live.notices.notifier
    }
    fn notifier_mut(&mut self) -> &mut Notifier {
        &mut self.agents.live.notices.notifier
    }
    fn notification_prefs(&self) -> Kinds {
        self.settings.notify
    }
    fn session_title(&self, session_id: &str) -> Option<String> {
        self.agents.sessions.iter().find(|a| a.id == session_id).map(|a| a.title.clone())
    }
    fn root_session_id<'a>(&'a self, session_id: &'a str) -> &'a str {
        self.agents.live.notices.roots.get(session_id).map_or(session_id, String::as_str)
    }
    /// Junction's sessions are the ones with a chat.
    fn is_tab_open(&self, session_id: &str) -> bool {
        self.settings.opencode && self.agents.sessions.iter().any(|a| a.id == session_id)
    }
    fn has_pending_request(&self, request_id: &str) -> bool {
        self.agents.live.request(request_id).is_some()
    }
    fn open_session_from_notification(&mut self, _server: &opencode_kit::servers::ServerKey, session_id: &str, _tx: &mut Tx) {
        if !self.is_tab_open(session_id) {
            return;
        }
        if self.settings_open {
            self.close_settings();
        }
        self.open_chat(session_id);
    }
    fn reply_permission_or_question(&mut self, request_id: &str, reply: NotificationReply<'_>) {
        match reply {
            NotificationReply::Permission(decision) => self.dock_reply_permission(request_id, decision),
            NotificationReply::Question(answer) => {
                let Some(Pending::Form { session, .. }) = self.agents.live.request(request_id).cloned() else { return };
                self.agents.live.answered.insert(request_id.to_owned());
                self.clear_agent_error(&session);
                self.live(LiveCommand::Answer { session, form: request_id.to_owned(), answer });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // What posts and when it goes is opencode-feature-notifications' (it takes no stand-in
    // sink); these are Junction's own rules around it.

    #[test]
    fn a_subagent_belongs_to_its_root() {
        let mut s = crate::tests::agent_state();
        let root = s.agents.sessions[0].id.clone();
        let data = serde_json::json!({"id": "per_1", "sessionID": "ses_child", "permission": "bash", "patterns": ["ls"]});
        event(&mut s, "permission.asked", &data, "ses_child", &root, false);
        assert_eq!(s.root_session_id("ses_child"), root);
        assert!(s.is_tab_open(&root));
    }

    #[test]
    fn the_masters_runs_ending_are_quiet_but_its_requests_arent() {
        let mut s = crate::tests::agent_state();
        let master = crate::model::AgentSession { id: "ses_m".into(), title: "Master".into(), role: crate::model::Role::Master, sent: true, ..Default::default() };
        s.agents.sessions.push(master);
        assert!(quiet(&s, "session.execution.succeeded", "ses_m"), "it runs on every digest");
        assert!(quiet(&s, "session.execution.failed", "ses_m"));
        assert!(!quiet(&s, "permission.asked", "ses_m"));
        let root = s.agents.sessions[0].id.clone();
        assert!(!quiet(&s, "session.execution.succeeded", &root));
    }

    #[test]
    fn sessions_junction_didnt_start_have_no_tab() {
        let s = crate::tests::agent_state();
        assert!(!s.is_tab_open("ses_other"));
    }
}
