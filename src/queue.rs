//! Prompts sent while a session runs, from OpenCode Desktop's `opencode-feature-inbox` (its
//! `queue`) with `State` as its `QueueHost`. Enter steers, as before: the prompt goes into the
//! run at its next step. ⌘Enter queues: the prompt waits in a strip over the composer until the
//! run ends, where it can be edited in the composer (a press on its words, or ⌘↑ for the first),
//! dragged to another place, steered into the run, or removed.
//!
//! The strip is the server's inbox for the shown session: the live thread passes on its
//! `session.inbox.*` events (`LiveEvent::Inbox`) and reads it whole when the chat moves to the
//! session or the stream reopens (`LiveCommand::ReadInbox`, `LiveEvent::InboxListed`). Steers,
//! moves back to the queue and removals are tracked writes on the live thread (`Write::Deliver`,
//! `Write::Cancel`, settled through `LiveEvent::Written`); edits, reorders and an Undo's restore
//! are jobs it runs on threads of their own (`LiveCommand::Queue`, `LiveEvent::Queue`).
//!
//! Only the user's prompts show (`parse_inbox_item` takes `user` items alone; synthetic messages
//! wait as notices). A steered prompt shows as its bubble at the end of the timeline: Junction's
//! own is echoed as it's sent, another app's is Pending until delivered (`TimelineHost::inbox_for`).

use std::collections::HashMap;

use opencode_feature_inbox::queue::{
    self, ConfirmedEdit, EditWire, Offered, QueueHost, QueueJob, QueueReply, RowReveals, drag, machine, run, transfer,
};
use opencode_kit::client::{PathAttachment, Write};
use opencode_kit::model::{Attachment, Delivery, Inbox, InboxItem, PromptComment, Transcript};
use opencode_kit::wire_error::WireError;
use rune::{El, KeyEvent, TextEdit, Tx};
use session_view::palette::Pal;

use crate::State;
use crate::sources::opencode_live::{LiveCommand, QueueJob as Job, Tracked};

/// The queue's state in the chat.
#[derive(Default)]
pub struct Queue {
    /// The shown session's inbox, as the server has it (one session at most).
    pub inboxes: HashMap<String, Inbox>,
    ops: HashMap<String, machine::Queue>,
    drag: drag::Drag,
    runs: run::Runs,
    reveals: RowReveals,
    card: transfer::CardHandoff,
    /// Replies applied on the next poll (a change given up before it was sent).
    deferred: Vec<QueueReply>,
}

/// Junction's one window, as the inbox's reads know their owners.
const OWNER: u64 = 1;

/// Reads the shown session's inbox whole (on the live thread), to put the strip right.
pub fn read_inbox(s: &mut State) {
    let Some(id) = s.agents.live.shown().map(str::to_owned) else { return };
    if s.link.is_none() {
        return;
    }
    let since = s.agents.live.queue.inboxes.entry(id.clone()).or_default().begin_list_read(OWNER);
    s.live(LiveCommand::ReadInbox { session: id, since });
}

/// The chat shows another session: what was kept of the last one's queue goes, and the new
/// one's inbox is read.
pub fn shown_changed(s: &mut State) {
    let shown = s.agents.live.shown().map(str::to_owned);
    let q = &mut s.agents.live.queue;
    let gone: Vec<String> = q.inboxes.keys().chain(q.ops.keys()).filter(|id| Some(id.as_str()) != shown.as_deref()).cloned().collect();
    for id in &gone {
        q.runs.abort_session(id);
        q.ops.remove(id);
        q.inboxes.remove(id);
        q.reveals.forget_session(id);
    }
    q.drag = drag::Drag::default();
    read_inbox(s);
}

/// A `session.inbox.*` event of the shown session.
pub fn event(s: &mut State, session: &str, ty: &str, data: &serde_json::Value) {
    if s.agents.live.shown() != Some(session) {
        return;
    }
    let changed = queue::apply_inbox(s, ty, data, session);
    let landed = queue::inbox_landed(s, ty, data, session);
    if changed || landed {
        s.agents.live.transcript_version += 1;
    }
}

/// A `LiveCommand::ReadInbox`'s answer: merged when it's still current.
pub fn listed(s: &mut State, session: &str, since: u64, rows: Option<&[serde_json::Value]>) {
    let Some(inbox) = s.agents.live.queue.inboxes.get(session) else { return };
    let accepted = inbox.accepts_list_read(OWNER, since);
    if accepted && let Some(rows) = rows {
        queue::inbox_listed(s, session, rows, since);
        s.agents.live.transcript_version += 1;
    }
    if let Some(inbox) = s.agents.live.queue.inboxes.get_mut(session) {
        inbox.end_list_read(OWNER, since);
    }
}

/// A new transcript from the live thread: prompts it has were delivered, whether or not their
/// event was heard.
pub fn transcript_landed(s: &mut State) {
    let Some(t) = s.agents.live.transcript() else { return };
    let session = t.session.clone();
    let Some(inbox) = s.agents.live.queue.inboxes.get(&session) else { return };
    let delivered: Vec<String> = inbox.items.iter().map(|i| i.id.clone()).chain(inbox.waiting_notices().map(|n| n.id.clone())).filter(|id| t.contains_id(id)).collect();
    if !delivered.is_empty() {
        queue::settle_inbox(s, &session, &delivered);
    }
}

/// A queue job's progress or outcome.
pub fn reply(s: &mut State, reply: QueueReply) {
    queue::apply_reply(s, reply, &mut Tx::default());
    s.agents.live.transcript_version += 1;
}

/// A steer, move back to the queue or removal settled (`LiveEvent::Written`).
pub fn settled(s: &mut State, session: &str, attempt: u32, result: Result<(), WireError>) {
    queue::queue_settled(s, session, attempt, result.map_err(Some), None);
    s.agents.live.transcript_version += 1;
}

/// Each frame: the queue machines' timers, and replies put off to now.
pub fn poll(s: &mut State, tx: &mut Tx) -> bool {
    let deferred = std::mem::take(&mut s.agents.live.queue.deferred);
    let mut changed = !deferred.is_empty();
    for r in deferred {
        queue::apply_reply(s, r, tx);
    }
    changed |= queue::poll_timers(s, tx);
    changed
}

/// The composer's keys: Escape leaves an edit, ⌘↑ edits the first queued prompt, and ⌘Enter
/// sends the other way (queues while the session runs, steers an edit).
pub fn key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if opencode_ui::keymap::Bind::SubmitAlternate.matches(ev) && (queue::editing(s).is_some() || s.composer_busy_now()) {
        QueueHost::submit_alternate(s, tx);
        return true;
    }
    queue::key(s, ev, tx)
}

/// The strip over the composer, tucked under its top edge as in Desktop: no height while the
/// session has nothing queued (the panel keeps itself mounted so its last row can leave).
pub fn strip(s: &State, p: &Pal, session: &str) -> El {
    let busy = s.composer_busy_now();
    rune::col().key("queue-room").w_full().px(16.0).items_center().child(queue::panel(s, p, session, busy))
}

/// "Queue ⌘⏎" (or "Steer ⌘⏎" for an edit) beside the composer's send while it runs.
pub fn hint(s: &State, p: &Pal) -> Option<El> {
    let session = s.agents.live.shown()?;
    let editing = queue::editing(s).is_some();
    let has_queue = !queue::rows(s, session).is_empty();
    if !(editing || s.composer_busy_now()) || s.agents.live.composer.text.trim().is_empty() && !editing {
        return None;
    }
    queue::alternate_hint_for_room::<State>(p, "room", true, editing, has_queue)
}

impl State {
    /// The shown session runs (the composer's Stop shows).
    pub(crate) fn composer_busy_now(&self) -> bool {
        self.agents.live.focused.as_deref().is_some_and(|id| self.agent_running(id))
    }

    /// Return while a queued prompt is open in the composer: it goes back as edited, queued,
    /// or steered with `alternate`. True when there was one.
    pub(crate) fn confirm_queue_edit(&mut self, alternate: bool, tx: &mut Tx) -> bool {
        if queue::editing(self).is_none() {
            return false;
        }
        if let ConfirmedEdit::Steered { .. } | ConfirmedEdit::Queued { .. } = queue::confirm_edit(self, alternate) {
            self.sound(crate::sounds::Sound::Sent);
        }
        tx.instant();
        true
    }
}

impl QueueHost for State {
    fn inboxes(&self) -> &HashMap<String, Inbox> {
        &self.agents.live.queue.inboxes
    }
    fn inboxes_mut(&mut self) -> &mut HashMap<String, Inbox> {
        &mut self.agents.live.queue.inboxes
    }
    fn transcripts(&self) -> &HashMap<String, Transcript> {
        self.agents.live.transcripts()
    }
    fn transcripts_mut(&mut self) -> &mut HashMap<String, Transcript> {
        self.agents.live.transcript_version += 1;
        self.agents.live.transcripts_mut()
    }
    fn queue_ops(&self) -> &HashMap<String, machine::Queue> {
        &self.agents.live.queue.ops
    }
    fn queue_ops_mut(&mut self) -> &mut HashMap<String, machine::Queue> {
        &mut self.agents.live.queue.ops
    }
    fn queue_drag(&self) -> &drag::Drag {
        &self.agents.live.queue.drag
    }
    fn queue_drag_mut(&mut self) -> &mut drag::Drag {
        &mut self.agents.live.queue.drag
    }
    fn queue_runs(&self) -> &run::Runs {
        &self.agents.live.queue.runs
    }
    fn queue_runs_mut(&mut self) -> &mut run::Runs {
        &mut self.agents.live.queue.runs
    }
    fn queue_reveals(&self) -> RowReveals {
        self.agents.live.queue.reveals.clone()
    }
    fn queue_card(&self) -> &transfer::CardHandoff {
        &self.agents.live.queue.card
    }
    fn queue_card_mut(&mut self) -> &mut transfer::CardHandoff {
        &mut self.agents.live.queue.card
    }
    /// Headless runs and tests have no live thread: changes act as if the server agreed.
    fn is_fixture(&self) -> bool {
        self.link.is_none()
    }
    fn can_write(&self) -> bool {
        self.link.is_some() && matches!(self.agents.live.online, Some(Ok(())))
    }
    /// No flights from the strip to the timeline: a steered row leaves the strip and its bubble
    /// comes with the transcript.
    fn launch_delivery(&self, _from: &str, _target: &str, _id: &str, _opens_turn: bool, _tx: &mut Tx) {}
    fn write(&mut self, write: Write) -> bool {
        if self.link.is_none() {
            return false;
        }
        self.live(LiveCommand::Write(Box::new(Tracked(write))));
        true
    }
    fn write_quiet(&mut self, write: Write) -> Offered {
        if self.write(write) { Offered::Sent } else { Offered::NoWriter }
    }
    fn composer(&self) -> &TextEdit {
        &self.agents.live.composer
    }
    fn composer_mut(&mut self) -> &mut TextEdit {
        &mut self.agents.live.composer
    }
    fn composer_files(&self) -> &[Attachment] {
        &self.agents.live.files
    }
    fn take_composer_files(&mut self) -> Vec<Attachment> {
        std::mem::take(&mut self.agents.live.files)
    }
    fn composer_paths(&self) -> &[PathAttachment] {
        &self.agents.live.paths
    }
    fn extend_composer_paths(&mut self, paths: Vec<PathAttachment>) {
        self.agents.live.paths.extend(paths);
    }
    fn extend_composer_attachments(&mut self, files: Vec<Attachment>, paths: Vec<PathAttachment>) {
        self.agents.live.files.extend(files);
        self.agents.live.paths.extend(paths);
    }
    fn set_composer_attachments(&mut self, files: Vec<Attachment>, paths: Vec<PathAttachment>) {
        self.agents.live.files = files;
        self.agents.live.paths = paths;
    }
    fn composer_quotes(&self) -> Vec<PromptComment> {
        self.agents.live.quotes.quotes()
    }
    fn set_composer_quotes(&mut self, quotes: Vec<PromptComment>) {
        let q = &mut self.agents.live.quotes;
        let _ = q.take();
        for c in quotes {
            q.push(c);
        }
    }
    fn take_composer_comments(&mut self) -> Vec<PromptComment> {
        self.agents.live.quotes.take()
    }
    fn edit_wire(&self) -> EditWire {
        let (wire, _) = self.menus_wire();
        EditWire { text: wire.text, display: wire.display, agents: wire.agents, skills: wire.skills, files: wire.files, attachment_mentions: wire.attachment_mentions }
    }
    fn has_staged_revert(&self, session: &str) -> bool {
        crate::history::session_revert(self, session).is_some()
    }
    fn dock_shown(&self) -> bool {
        self.agents.live.dock_shown.is_some()
    }
    fn on_inbox_changed(&mut self, session: &str) {
        opencode_feature_history::rewind::inbox_changed(self, session);
        self.agents.live.transcript_version += 1;
    }
    fn queue_can_wait(&self, session: &str) -> bool {
        self.agent_running(session)
    }
    fn toast_failed_wire(&mut self, title: &str, error: &WireError) {
        self.toast_fail(title.to_owned(), error.to_string());
    }
    fn spawn_queue_job(&mut self, job: QueueJob) {
        match job {
            QueueJob::DeferFailed { session, attempt, now } => self.agents.live.queue.deferred.push(QueueReply::DeferredFailed { session, attempt, now }),
            job => self.live(LiveCommand::Queue(Job(job))),
        }
    }
    /// The hint's press and ⌘Enter: an open edit goes back steered, else the draft is queued.
    fn submit_alternate(&mut self, tx: &mut Tx) {
        if !self.confirm_queue_edit(true, tx) {
            self.send_prompt(Some(Delivery::Queue), tx);
        }
    }
}

/// A queued prompt `id` of `session`, as the strip shows it until the server's copy lands.
pub fn queued(s: &mut State, session: &str, id: &str, text: &str, files: Vec<Attachment>) {
    let item = InboxItem { id: id.to_owned(), text: text.to_owned(), delivery: Delivery::Queue, files };
    s.agents.live.queue.inboxes.entry(session.to_owned()).or_default().upsert(item);
    s.agents.live.transcript_version += 1;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The agent running, its chat open on nothing typed.
    fn state() -> State {
        let mut s = crate::init();
        crate::scenes::scene_agent_chat(&mut s);
        s.agents.live.composer = TextEdit::new("Then run the catalog tests");
        s.agents.live.paths.clear();
        s
    }

    fn rows(s: &State) -> Vec<String> {
        queue::rows(s, "ses_2").into_iter().map(|r| r.text).collect()
    }

    fn bubbles(s: &State) -> usize {
        s.agents.live.transcript().unwrap().messages.iter().filter(|m| matches!(m, opencode_kit::model::Message::User { .. })).count()
    }

    #[test]
    fn command_enter_queues_into_the_strip_and_the_bubble_comes_with_its_delivery() {
        let mut s = state();
        let before = bubbles(&s);
        let ev = KeyEvent { key: rune::Key::Enter, mods: rune::Mods { cmd: true, ..Default::default() } };
        assert!(key(&mut s, &ev, &mut Tx::default()), "⌘Enter queues while it runs");
        assert_eq!(rows(&s), ["Then run the catalog tests"]);
        assert_eq!(bubbles(&s), before, "no bubble while it waits");
        assert!(s.agents.live.composer.text.is_empty());
        let id = s.agents.live.queue.inboxes["ses_2"].items[0].id.clone();
        event(&mut s, "ses_2", "session.inbox.delivered", &json!({"sessionID": "ses_2", "inboxID": id}));
        assert!(rows(&s).is_empty(), "delivered, it leaves the strip");
        assert_eq!(bubbles(&s), before + 1, "and shows as its bubble");
    }

    #[test]
    fn another_apps_queued_prompt_shows_and_its_removal_takes_it_out() {
        let mut s = state();
        let enqueued = json!({"sessionID": "ses_2", "inboxID": "msg_x", "item": {"type": "user", "delivery": "queue", "payload": {"text": "From the TUI"}}});
        event(&mut s, "ses_2", "session.inbox.enqueued", &enqueued);
        // A synthetic message waits as a notice, not a row.
        let synthetic = json!({"sessionID": "ses_2", "inboxID": "msg_y", "item": {"type": "synthetic", "delivery": "queue", "payload": {"text": "PR feedback"}}});
        event(&mut s, "ses_2", "session.inbox.enqueued", &synthetic);
        assert_eq!(rows(&s), ["From the TUI"]);
        queue::withdraw(&mut s, "ses_2", "msg_x", &mut Tx::default());
        assert!(rows(&s).is_empty(), "removed (headless runs act as if the server agreed)");
    }

    #[test]
    fn an_edit_opens_in_the_composer_and_return_puts_it_back_changed() {
        let mut s = state();
        s.agents.live.composer = TextEdit::new("");
        queued(&mut s, "ses_2", "msg_e", "Open a pull request", Vec::new());
        assert!(queue::edit_queued(&mut s, "ses_2", "msg_e"));
        assert_eq!(s.agents.live.composer.text, "Open a pull request");
        s.agents.live.composer = TextEdit::new("Open a draft pull request");
        assert!(s.confirm_queue_edit(false, &mut Tx::default()));
        assert_eq!(rows(&s), ["Open a draft pull request"]);
        assert!(s.agents.live.composer.text.is_empty(), "the draft it held comes back: none");
    }
}
