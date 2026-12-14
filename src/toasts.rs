//! Toasts: OpenCode Desktop's notices at the window's bottom right (`opencode_ui::toast`, with
//! `State` as its `ToastHost`), stacked as Sonner stacks them, newest in front, kept clear of the
//! chat's composer. A plain one leaves after 5 s; a failure stays until closed. ⌥T focuses the
//! stack, Escape there closes the front one.
//!
//! OpenCode Rune's features report through `AppFeedback` (`toast_say`, `toast_succeed`,
//! `toast_fail`), which lands here; Junction's own notices call `State::toast_*`. A toast's button
//! is a `ToastAction`: Undo for a session deleted from its menu (`agent_live::delete_session`),
//! Reveal in Finder for an export.

use std::path::Path;

use opencode_ui::toast::{self, ActionMeta, ComposerClearance, Entry, StatusToast, ToastAction, ToastHost};
use rune::{El, KeyEvent, Tx};
use rune_kit::Kit;

use crate::State;

/// How long a session deleted from its menu can be taken back before it's deleted: Desktop's 8 s.
pub const UNDO_FOR: f64 = 8.0;

/// What a toast's button does.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Puts back the session deleted from its menu, before its delete is sent.
    UndoDelete(String),
    /// Opens a link (a pull request just opened) in the browser.
    View(String),
    /// Opens a file (the installer's log) in the editor from Settings.
    OpenFile(String, std::path::PathBuf),
}

impl ToastHost for State {
    type CustomAction = Action;

    fn toast(&self) -> &StatusToast<Action> {
        &self.toasts
    }
    fn toast_mut(&mut self) -> &mut StatusToast<Action> {
        &mut self.toasts
    }
    fn clock(&self) -> f64 {
        self.agents.live.clock
    }
    /// The chat's composer sits at the side pane's bottom right, where the stack would.
    fn composer_clearance(&self) -> ComposerClearance {
        if self.agents.live.focused.is_some() { ComposerClearance::Session } else { ComposerClearance::None }
    }
    fn custom_action_meta(&self, action: &Action) -> ActionMeta {
        match action {
            Action::UndoDelete(id) => ActionMeta { key: "toast-undo", label: "Undo".into(), dedup: format!("undo:{id}") },
            Action::View(url) => ActionMeta { key: "toast-view", label: "View".into(), dedup: format!("view:{url}") },
            Action::OpenFile(label, path) => ActionMeta { key: "toast-open-file", label: label.clone(), dedup: format!("open:{}", path.display()) },
        }
    }
    fn on_custom_action(&mut self, id: u64, action: Action, tx: &mut Tx) {
        match action {
            Action::UndoDelete(session) => self.undo_delete(&session),
            Action::View(url) => {
                let _ = tx.open_url(&url);
            }
            Action::OpenFile(_, path) => self.open_update_log(path),
        }
        toast::dismiss_id(self, id);
        tx.instant();
    }
    /// A deleted session's toast going (timed out or closed) sends its delete.
    fn on_closed(&mut self, id: u64) {
        self.toast_closed(id);
    }
    fn reveal_path(&mut self, path: &Path) {
        let _ = std::process::Command::new("open").arg("-R").arg(path).spawn();
    }
}

/// OpenCode Rune's features' feedback (a rewind or fork refused, auto-accept switched, ...).
impl opencode_kernel::AppFeedback for State {
    fn toast_say(&mut self, title: String, description: String) {
        toast::say(self, title, description);
    }
    fn toast_succeed(&mut self, title: String, description: String) {
        toast::succeed(self, title, description);
    }
    fn toast_fail(&mut self, title: String, description: String) {
        toast::fail(self, title, description);
    }
}

impl State {
    /// A success, with a tick, that leaves after 5 s.
    pub(crate) fn toast_succeed(&mut self, title: impl Into<String>, description: impl Into<String>) {
        toast::succeed(self, title, description);
    }

    /// A failure, staying until closed.
    pub(crate) fn toast_fail(&mut self, title: impl Into<String>, description: impl Into<String>) {
        toast::fail(self, title, description);
    }

    /// A success with Reveal in Finder for `path`.
    pub(crate) fn toast_saved(&mut self, title: impl Into<String>, path: &Path) {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let entry = Entry {
            icon: Some(&rune_theme_opencode::icons::CIRCLE_CHECK),
            action: Some(ToastAction::Reveal("Show in Finder".into(), path.to_path_buf())),
            ..Entry::new(title, Some(name), false)
        };
        toast::show(self, entry, Some(toast::DURATION));
    }

    /// A success with View, opening `url`; one with a `note` (what didn't go as asked) stays
    /// until closed.
    pub(crate) fn toast_view(&mut self, title: impl Into<String>, description: impl Into<String>, url: &str, note: Option<String>) {
        let description = description.into();
        let persistent = note.is_some();
        let entry = Entry {
            icon: Some(&rune_theme_opencode::icons::CIRCLE_CHECK),
            next: note,
            action: Some(ToastAction::Custom(Action::View(url.to_owned()))),
            ..Entry::new(title, Some(description).filter(|d| !d.is_empty()), persistent)
        };
        toast::show(self, entry, (!persistent).then_some(toast::DURATION));
    }

    /// A failure staying until closed, with a button opening `path` in the editor.
    pub(crate) fn toast_file(&mut self, title: impl Into<String>, description: impl Into<String>, button: &str, path: std::path::PathBuf) {
        let entry = Entry { action: Some(ToastAction::Custom(Action::OpenFile(button.to_owned(), path))), ..Entry::new(title, Some(description.into()), true) };
        toast::show(self, entry, None);
    }

    /// A failure about a recorded session: what went wrong, the session it was in under it.
    pub(crate) fn session_error(&mut self, session: &str, error: impl Into<String>) {
        let about = self.agents.sessions.iter().find(|a| a.id == session).map(|a| a.short_title().to_owned()).unwrap_or_default();
        toast::fail(self, error, about);
    }

    /// A toast with Undo for `UNDO_FOR`; its stack id.
    pub(crate) fn toast_undo(&mut self, title: impl Into<String>, description: impl Into<String>, action: Action) -> u64 {
        let description = description.into();
        let entry = Entry { action: Some(ToastAction::Custom(action)), ..Entry::new(title, Some(description).filter(|d| !d.is_empty()), false) };
        toast::show(self, entry, Some(UNDO_FOR))
    }
}

/// The stack, over everything else in the window. It clears the chat's composer by measuring
/// the window as OpenCode Desktop's `window`-keyed root, laid in beside it.
pub fn view(s: &State, k: &Kit) -> Vec<El> {
    let Some(stack) = toast::view(s, &crate::chat::palette(k)) else { return Vec::new() };
    vec![rune::el().key("window").absolute(0.0, 0.0).w_full().h_full(), stack]
}

/// Timers and the front toast's pulse.
pub fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    toast::poll(s, now, tx)
}

/// ⌥T focuses the stack; Escape there closes the front toast.
pub fn key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if toast::key(s, ev, tx) {
        return true;
    }
    let before = s.toasts.stack.stack().expanded();
    toast::hotkey(s, ev, tx);
    before != s.toasts.stack.stack().expanded()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_stays_and_a_notice_goes() {
        let mut s = crate::init();
        s.toast_fail("Push failed", "rejected");
        toast::say(&mut s, "Auto-accept on", "");
        assert_eq!(s.toasts.stack.entries().len(), 2);
        let mut tx = Tx::default();
        s.agents.live.clock = 10.0;
        poll(&mut s, 10.0, &mut tx);
        assert_eq!(s.toasts.stack.entries().len(), 1, "the notice timed out");
        assert_eq!(s.toasts.current().map(|e| e.title.as_str()), Some("Push failed"));
    }

    #[test]
    fn a_deleted_session_waits_on_its_undo_then_goes() {
        let mut s = crate::init();
        crate::scene_agent_chat(&mut s);
        let id = s.agents.live.focused.clone().unwrap();
        s.ask_delete(&id);
        assert_eq!(s.agents.confirm_delete.as_deref(), Some(id.as_str()), "it asks first");
        s.delete_session(&id);
        assert!(s.agents.confirm_delete.is_none());
        assert!(!s.agents.sessions.iter().any(|a| a.id == id), "off the lists at once");
        // A list from the worker meanwhile still has it: it stays off.
        let mut listed = s.agents.sessions.clone();
        listed.push(s.agents.deleting[0].1.clone());
        s.got_agent_sessions(s.agents.sessions_seq + 1, listed);
        assert!(!s.agents.sessions.iter().any(|a| a.id == id));

        // Undo: back, nothing sent.
        let toast = s.toasts.current().map(|t| t.id).unwrap();
        s.on_custom_action(toast, Action::UndoDelete(id.clone()), &mut Tx::default());
        assert!(s.agents.sessions.iter().any(|a| a.id == id), "back");
        assert!(s.agents.deleting.is_empty());

        // Again, and let the toast time out: the delete goes.
        s.delete_session(&id);
        let mut tx = Tx::default();
        s.agents.live.clock = UNDO_FOR + 1.0;
        poll(&mut s, UNDO_FOR + 1.0, &mut tx);
        assert!(s.agents.deleting.is_empty(), "sent once its toast went");
        assert!(!s.agents.sessions.iter().any(|a| a.id == id));
    }

    #[test]
    fn the_master_cant_be_deleted() {
        let mut s = crate::init();
        crate::scene_master_chat(&mut s);
        let master = s.agents.sessions.iter().find(|a| a.is_master()).unwrap().id.clone();
        s.ask_delete(&master);
        assert!(s.agents.confirm_delete.is_none());
    }
}
