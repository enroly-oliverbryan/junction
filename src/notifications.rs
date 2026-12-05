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
    // The master runs on every digest: only what it asks of me posts, not its runs ending.
    if ty.starts_with("session.execution.") && s.is_master(root) {
        return;
    }
    notifications::notify_event(s, ty, data, session, running_child, &mut |want| want);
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

    /// A sink that records what would be posted, standing in for Notification Center.
    struct Record(std::rc::Rc<std::cell::RefCell<Vec<String>>>);
    impl notifications::Sink for Record {
        fn focused(&self) -> bool {
            false
        }
        fn post(&mut self, note: &notifications::Note, _server: &str) {
            self.0.borrow_mut().push(format!("{} {} | {}", note.id, note.title, note.body));
        }
        fn remove(&mut self, id: &str) {
            self.0.borrow_mut().retain(|n| !n.starts_with(&format!("{id} ")));
        }
    }

    fn state() -> (State, std::rc::Rc<std::cell::RefCell<Vec<String>>>) {
        let mut s = crate::tests::agent_state();
        let posted = std::rc::Rc::default();
        s.agents.live.notices.notifier.set_sink(Some(Box::new(Record(std::rc::Rc::clone(&posted)))));
        (s, posted)
    }

    #[test]
    fn a_subagents_permission_posts_for_its_root_and_goes_when_answered() {
        let (mut s, posted) = state();
        let root = s.agents.sessions[0].id.clone();
        let data = serde_json::json!({"id": "per_1", "sessionID": "ses_child", "permission": "bash", "patterns": ["ls"]});
        event(&mut s, "permission.asked", &data, "ses_child", &root, false);
        assert_eq!(posted.borrow().len(), 1, "{:?}", posted.borrow());
        assert!(posted.borrow()[0].starts_with("req-per_1 "));
        settled(&mut s, "per_1");
        assert!(posted.borrow().is_empty());
    }

    #[test]
    fn a_finished_run_posts_only_when_switched_on_and_goes_once_seen() {
        let (mut s, posted) = state();
        let root = s.agents.sessions[0].id.clone();
        let done = serde_json::json!({"sessionID": root});
        s.settings.notify.agent = false;
        event(&mut s, "session.execution.succeeded", &done, &root, &root, false);
        assert!(posted.borrow().is_empty(), "switched off");
        s.settings.notify.agent = true;
        event(&mut s, "session.execution.succeeded", &done, &root, &root, true);
        assert!(posted.borrow().is_empty(), "a subagent still runs");
        event(&mut s, "session.execution.succeeded", &done, &root, &root, false);
        assert_eq!(posted.borrow().len(), 1);
        seen(&mut s, &root);
        assert!(posted.borrow().is_empty());
    }

    #[test]
    fn the_masters_runs_ending_post_nothing_but_its_requests_do() {
        let (mut s, posted) = state();
        let master = crate::model::AgentSession { id: "ses_m".into(), title: "Master".into(), role: crate::model::Role::Master, sent: true, ..Default::default() };
        s.agents.sessions.push(master);
        event(&mut s, "session.execution.succeeded", &serde_json::json!({"sessionID": "ses_m"}), "ses_m", "ses_m", false);
        event(&mut s, "session.execution.failed", &serde_json::json!({"sessionID": "ses_m"}), "ses_m", "ses_m", false);
        assert!(posted.borrow().is_empty(), "it runs on every digest");
        let data = serde_json::json!({"id": "per_m", "sessionID": "ses_m", "permission": "bash", "patterns": ["ls"]});
        event(&mut s, "permission.asked", &data, "ses_m", "ses_m", false);
        assert_eq!(posted.borrow().len(), 1);
    }

    #[test]
    fn sessions_junction_didnt_start_post_nothing() {
        let (mut s, posted) = state();
        let data = serde_json::json!({"id": "per_2", "sessionID": "ses_other"});
        event(&mut s, "permission.asked", &data, "ses_other", "ses_other", false);
        assert!(posted.borrow().is_empty());
    }
}
