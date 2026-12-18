//! A session's history in the chat, from OpenCode Desktop's `opencode-feature-history` with `State`
//! as its host, as OpenCode Desktop has it:
//! - each prompt's hover footer, after Copy: Fork from here, and Undo (the newest prompt) or
//!   Revert to here; a right-click on a message opens its menu with Copy too. A revert is
//!   staged: the prompt and what followed leave the timeline and the prompt goes back in the
//!   composer. Sending commits the revert; the bar over the composer undoes it (`rewind`).
//! - Fork from here makes a new session of the conversation before that prompt, recorded under the
//!   same ticket and opened in the chat with the prompt in its composer (`fork`).
//! - ⌥⌘[ and ⌥⌘] step through the prompts, ⌥⌘G jumps to one (`message_nav`).
//!
//! The live thread makes the writes (`LiveCommand::Write`) and reports them settled
//! (`LiveEvent::Written`), with each watched session's revert events (`LiveEvent::Reverted`).

use std::collections::HashMap;
use std::rc::Rc;

use opencode_feature_history::fork::{self, ForkHost, ForkState};
use opencode_feature_history::message_nav::{self, MessageNav, MessageNavHost, jump, jump::JumpState};
use opencode_feature_history::rewind::{self, RewindHost, RewindState, SavedDraft, UndoRewind};
use opencode_kit::client::{Ticket, TicketKind, Write};
use opencode_kit::model::{Inbox, SessionInfo, Transcript};
use opencode_kit::wire_error::WireError;
use opencode_ui::keymap::Bind;
use opencode_ui::popup::{self, Menu, Popup, PopupHost};
use opencode_ui::prompt_history::Entry;
use rune::{Cx, El, KeyEvent, Tx, row, text};
use rune_kit::Kit;
use serde_json::Value;
use session_view::palette::Pal;
use session_view::timeline::Projection;

use crate::State;
use crate::sources::opencode_live::{LiveCommand, LiveSession, Tracked};

/// History's state in the chat.
#[derive(Default)]
pub struct History {
    rewind: RewindState,
    fork: ForkState,
    nav: MessageNav,
    jump: JumpState,
    popup: Popup<State>,
    /// Each watched session's revert, as Rewind keeps it (from the live thread, then its own).
    infos: HashMap<String, SessionInfo>,
    /// Drafts for sessions not in the chat yet (a fork's prompt), put in when it opens.
    drafts: HashMap<String, SavedDraft>,
    /// The last rewind, which the bar's Undo takes back, by its toast id.
    rewound: Option<(u64, UndoRewind)>,
    toasts: u64,
    /// The session a fork from the message menu was made from, whose ticket the fork goes under.
    fork_parent: Option<String>,
}

impl History {
    /// Forgets what it kept for sessions not in `recorded`.
    pub fn forget_others(&mut self, recorded: &[String]) {
        self.infos.retain(|id, _| recorded.contains(id));
        self.drafts.retain(|id, _| recorded.contains(id));
    }
}

/// The live thread's sessions: a revert reported while no rewind is on its way.
pub fn sessions(s: &mut State, sessions: &[LiveSession]) {
    for l in sessions {
        if s.agents.live.history.rewind.busy(&l.id) {
            continue;
        }
        let info = s.agents.live.history.infos.entry(l.id.clone()).or_insert_with(|| SessionInfo { id: l.id.as_str().into(), ..SessionInfo::default() });
        info.set_revert(l.revert.clone());
    }
}

/// A `session.revert.*` event: Rewind's machine takes its own echo, else it says the boundary.
pub fn reverted(s: &mut State, session: &str, ty: &str, data: &Value) {
    let boundary = rewind::landed(s, ty, data, session).or_else(|| rewind::reported(ty, data));
    if let Some(revert) = boundary {
        RewindHost::set_session_revert(s, session, revert);
    }
}

/// A write's outcome.
pub fn written(s: &mut State, ticket: Ticket, result: Result<Option<SessionInfo>, WireError>) {
    match ticket.kind {
        TicketKind::Revert => rewind::revert_settled(s, &ticket.session, ticket.attempt, result.map(|_| ())),
        TicketKind::Fork => fork::settled(s, ticket.attempt, result, &mut Tx::default()),
        TicketKind::Inbox => crate::queue::settled(s, &ticket.session, ticket.attempt, result.map(|_| ())),
        _ => {}
    }
}

/// Before a send: a staged revert is committed by it. True when there was one.
pub fn commit_revert(s: &mut State, session: &str) -> bool {
    let staged = rewind::commit_staged_revert(s, session);
    if staged {
        s.agents.live.history.rewound = None;
    }
    staged
}

/// The chat is leaving `session`: its unsent draft is parked, to come back when it's focused
/// again (`focused`). Call before the composer is cleared.
pub fn leaving(s: &mut State, session: &str) {
    let live = &s.agents.live;
    if live.composer.text.trim().is_empty() && live.files.is_empty() && live.paths.is_empty() {
        s.agents.live.history.drafts.remove(session);
        return;
    }
    let draft = capture(s, session);
    s.agents.live.history.drafts.insert(session.to_owned(), draft);
}

/// The chat moved to `session`: a draft parked for it goes in its composer.
pub fn focused(s: &mut State, session: &str) {
    if let Some(draft) = s.agents.live.history.drafts.remove(session) {
        put_draft(s, draft);
    }
}

/// Each frame: Rewind's and Fork's 30 s bounds, message navigation's and the menus' work.
pub fn poll(s: &mut State, tx: &mut Tx) -> bool {
    let mut changed = rewind::revert_timeouts(s, tx);
    changed |= fork::poll(s, tx);
    if s.agents.live.focused.is_some() {
        changed |= message_nav::poll(s, tx);
        changed |= jump::poll(s, tx);
    }
    changed
}

/// The Jump to message dialog's keys while open, ⌥⌘[ and ⌥⌘] between prompts, ⌥⌘G to jump.
pub fn key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if s.agents.live.focused.is_none() {
        return false;
    }
    if s.agents.live.history.popup.is_open() && popup::key(s, ev, tx) {
        return true;
    }
    if s.agents.live.history.jump.open() {
        return jump::key(s, ev, tx);
    }
    if Bind::MessagePrev.matches(ev) {
        message_nav::navigate(s, -1, tx);
    } else if Bind::MessageNext.matches(ev) {
        message_nav::navigate(s, 1, tx);
    } else if Bind::JumpToMessage.matches(ev) {
        jump::open(s, tx);
    } else {
        return false;
    }
    true
}

/// The drawn menus and the Jump to message dialog.
pub fn overlays(s: &State, p: &Pal, cx: &Cx<State>) -> Vec<El> {
    let mut layer = popup::view(s, p);
    if s.agents.live.history.jump.open() {
        layer.extend(jump::view(s, p, cx));
    }
    layer
}

/// Over the composer while the chat's session has a staged revert: the messages from its prompt
/// on are hidden until a send commits it, and Undo puts them back.
pub fn revert_bar(s: &State, k: &Kit, id: &str) -> Option<El> {
    session_revert(s, id)?;
    let busy = s.agents.live.history.rewind.busy(id);
    let undo = crate::view::button("Undo").disabled(busy).on_press(|s: &mut State, tx: &mut Tx| undo(s, tx)).build(k).key("revert-undo");
    Some(
        row()
            .key("revert-bar")
            .w_full()
            .px(16.0)
            .pb(8.0)
            .gap(8.0)
            .center_y()
            .child(text("Reverted. Sending keeps it.").font(k.ty.small).color(k.c.text_muted).wrap().shrink().min_w(0.0))
            .child(rune::el().grow(1.0))
            .child(undo),
    )
}

/// The bar's Undo: takes back the last rewind, else restores every reverted message.
fn undo(s: &mut State, tx: &mut Tx) {
    let id = s.agents.live.focused.clone();
    match s.agents.live.history.rewound.clone() {
        Some((_, u)) if Some(&u.session) == id.as_ref() => rewind::undo_rewind(s, u, tx),
        _ => {
            rewind::redo_revert(s, tx);
        }
    }
}

/// The session's staged revert boundary.
pub fn session_revert<'a>(s: &'a State, session: &str) -> Option<&'a str> {
    s.agents.live.history.infos.get(session).and_then(|i| i.revert())
}

/// A prompt's hover footer actions after Copy: Fork from here, then Undo or Revert to here.
pub fn user_actions(s: &State, p: &Pal, session: &str, id: &str) -> Option<El> {
    rewind::user_actions(s, p, session, id)
}

pub fn user_actions_version(s: &State, session: &str, id: &str) -> u64 {
    rewind::user_actions_version(s, session, id)
}

pub fn user_menu_open_on(s: &State, id: &str) -> bool {
    s.agents.live.history.rewind.menu_open_on(id)
}

/// A right-click on message `message` in `session`: its menu (when it was sent, Copy, Fork from
/// here, Undo or Revert to here) at the pointer. False when it has none.
pub fn message_menu(s: &mut State, session: &str, message: &str, press: rune::PointerPress, tx: &mut Tx) -> bool {
    let menu = Menu::new("Message actions").min_width(160.0);
    let Some(menu) = rewind::message_items(s, session, message, menu) else { return false };
    s.agents.live.history.rewind.menu = Some((session.to_owned(), message.to_owned()));
    let (sid, mid) = (session.to_owned(), message.to_owned());
    tx.instant();
    popup::open(s, menu, press, tx, move |s: &mut State, picked: Option<&str>, tx: &mut Tx| {
        if picked == Some("copy") {
            s.sound(crate::sounds::Sound::Copy);
        }
        rewind::on_message_menu_picked(s, &sid, &mid, picked, tx);
    });
    true
}

fn capture(s: &State, session: &str) -> SavedDraft {
    let live = &s.agents.live;
    if live.focused.as_deref() == Some(session) {
        return SavedDraft { entry: Entry::of(&live.composer), caret: live.composer.range().1.min(live.composer.text.len()), files: live.files.clone(), paths: live.paths.clone(), ..SavedDraft::default() };
    }
    live.history.drafts.get(session).cloned().unwrap_or_default()
}

fn apply(s: &mut State, session: &str, draft: SavedDraft) {
    if s.agents.live.focused.as_deref() == Some(session) {
        put_draft(s, draft);
    } else {
        s.agents.live.history.drafts.insert(session.to_owned(), draft);
    }
}

fn put_draft(s: &mut State, draft: SavedDraft) {
    let live = &mut s.agents.live;
    let focused = live.composer.focused;
    draft.entry.put(&mut live.composer, draft.caret.min(draft.entry.text.len()));
    live.composer.focused = focused;
    live.files = draft.files;
    live.paths = draft.paths;
}

fn send(s: &mut State, write: Write) -> bool {
    if s.link.is_none() {
        return false;
    }
    s.live(LiveCommand::Write(Box::new(Tracked(write))));
    true
}

impl PopupHost for State {
    fn popup(&self) -> &Popup<Self> {
        &self.agents.live.history.popup
    }
    fn popup_mut(&mut self) -> &mut Popup<Self> {
        &mut self.agents.live.history.popup
    }
    fn knobs(&self) -> &rune_knobs::Knobs {
        &self.agents.live.knobs
    }
    fn clock(&self) -> f64 {
        self.agents.live.clock
    }
    fn on_focus_taken(&mut self) {
        self.agents.live.composer.focused = false;
    }
}

impl opencode_kernel::AppOverlays for State {}

impl RewindHost for State {
    fn rewind(&self) -> &RewindState {
        &self.agents.live.history.rewind
    }
    fn rewind_mut(&mut self) -> &mut RewindState {
        &mut self.agents.live.history.rewind
    }
    fn session(&self, session: &str) -> Option<&SessionInfo> {
        self.agents.live.history.infos.get(session)
    }
    fn set_session_revert(&mut self, session: &str, revert: Option<String>) {
        let info = self.agents.live.history.infos.entry(session.to_owned()).or_insert_with(|| SessionInfo { id: session.into(), ..SessionInfo::default() });
        info.set_revert(revert);
        self.agents.live.transcript_version += 1;
    }
    fn transcript(&self, session: &str) -> Option<&Transcript> {
        self.agents.live.transcript_of(session)
    }
    fn transcript_mut(&mut self, session: &str) -> Option<&mut Transcript> {
        self.agents.live.transcript_version += 1;
        self.agents.live.transcript_mut().filter(|t| t.session == session)
    }
    /// The queue strip's copy of the session's inbox (`queue.rs`).
    fn inbox(&self, session: &str) -> Option<&Inbox> {
        self.agents.live.queue.inboxes.get(session)
    }
    fn inbox_mut(&mut self, session: &str) -> Option<&mut Inbox> {
        self.agents.live.queue.inboxes.get_mut(session)
    }
    fn capture_draft(&self, session: &str) -> SavedDraft {
        capture(self, session)
    }
    fn apply_draft(&mut self, session: &str, draft: SavedDraft) {
        apply(self, session, draft);
    }
    /// One OpenCode service: no server to tell rewinds apart by.
    fn rewind_server(&self) -> &str {
        ""
    }
    /// Junction doesn't take a stopped prompt back into the composer (Desktop's `take_back`):
    /// with no revision a Stop never arms one, so `remember_prompt` isn't reached either.
    fn clear_draft_revision(&self, _session: &str) -> Option<u64> {
        None
    }
    fn remember_prompt(&mut self, _session: &str, _draft: SavedDraft) {}
    /// Headless runs and tests have no live thread: their writes act as if the server agreed.
    fn is_simulated(&self) -> bool {
        self.link.is_none()
    }
    fn send_write(&mut self, write: Write) -> bool {
        send(self, write)
    }
    fn status_text(&self) -> &str {
        "OpenCode isn't connected"
    }
    fn toast_rewound(&mut self, undo: UndoRewind) -> u64 {
        let h = &mut self.agents.live.history;
        h.toasts += 1;
        h.rewound = Some((h.toasts, undo));
        h.toasts
    }
    fn toast_dismiss_id(&mut self, id: u64) {
        if self.agents.live.history.rewound.as_ref().is_some_and(|(t, _)| *t == id) {
            self.agents.live.history.rewound = None;
        }
    }
    fn dismiss_rewound_toast(&mut self, session: &str) {
        if self.agents.live.history.rewound.as_ref().is_some_and(|(_, u)| u.session == session) {
            self.agents.live.history.rewound = None;
        }
    }
    fn popup_open_at(&self, anchor: &str) -> bool {
        self.agents.live.history.popup.open_at(anchor)
    }
    fn dismiss_popup(&mut self, tx: &mut Tx) {
        popup::dismiss(self, tx);
    }
    fn open_message_popup(&mut self, menu: Menu, anchor: String, session: String, message_id: String, tx: &mut Tx) {
        popup::open(self, menu, anchor, tx, move |s: &mut State, picked: Option<&str>, tx: &mut Tx| {
            if picked == Some("copy") {
                s.sound(crate::sounds::Sound::Copy);
            }
            rewind::on_message_menu_picked(s, &session, &message_id, picked, tx);
        });
    }
    fn fork_from_message(&mut self, session: &str, message_id: &str, tx: &mut Tx) {
        self.agents.live.history.fork_parent = Some(session.to_owned());
        fork::fork_from(self, session, message_id, tx);
    }
}

impl ForkHost for State {
    fn fork(&self) -> &ForkState {
        &self.agents.live.history.fork
    }
    fn fork_mut(&mut self) -> &mut ForkState {
        &mut self.agents.live.history.fork
    }
    fn is_session_open(&self, session: &str) -> bool {
        self.agents.live.focused.as_deref() == Some(session)
    }
    fn session(&self, session: &str) -> Option<&SessionInfo> {
        self.agents.live.history.infos.get(session)
    }
    /// The fork goes under the ticket of the session it was made from, recorded as sent.
    fn upsert_session_front(&mut self, session: SessionInfo) {
        if self.agents.sessions.iter().any(|a| a.id == session.id) {
            return;
        }
        let parent = self.agents.live.history.fork_parent.take().or_else(|| self.agents.live.focused.clone());
        let Some(parent) = parent.and_then(|p| self.agents.sessions.iter().find(|a| a.id == p).cloned()) else { return };
        let title = if session.title.is_empty() { fork::fork_title(&parent.title) } else { session.title.to_string() };
        let forked = crate::model::AgentSession { id: session.id.to_string(), title, created_at: chrono::Utc::now().timestamp(), sent: true, error: None, owner: crate::model::Owner::User, ..parent };
        self.agents.sessions.insert(0, forked.clone());
        self.agents.live.history.infos.insert(session.id.to_string(), session);
        self.send(crate::sync::Command::RecordFork(forked));
        self.watch_agents();
    }
    fn transcript(&self, session: &str) -> Option<&Transcript> {
        self.agents.live.transcript_of(session)
    }
    /// The live thread reads the fork's transcript once the chat shows it.
    fn insert_transcript(&mut self, _session: String, _transcript: Transcript) {}
    fn open_session(&mut self, session: &str, _tx: &mut Tx) {
        if self.agents.sessions.iter().any(|a| a.id == session) {
            self.open_chat(session);
        }
    }
    fn apply_draft(&mut self, session: &str, draft: SavedDraft) {
        apply(self, session, draft);
    }
    fn is_simulated(&self) -> bool {
        self.link.is_none()
    }
    fn send_write(&mut self, write: Write) -> bool {
        send(self, write)
    }
    fn status_text(&self) -> &str {
        "OpenCode isn't connected"
    }
}

impl MessageNavHost for State {
    fn message_nav(&self) -> &MessageNav {
        &self.agents.live.history.nav
    }
    fn message_nav_mut(&mut self) -> &mut MessageNav {
        &mut self.agents.live.history.nav
    }
    fn jump(&self) -> &JumpState {
        &self.agents.live.history.jump
    }
    fn jump_mut(&mut self) -> &mut JumpState {
        &mut self.agents.live.history.jump
    }
    fn displayed_session_id(&self) -> Option<&str> {
        self.agents.live.focused.as_deref()
    }
    fn is_session_open(&self, session: &str) -> bool {
        self.agents.live.focused.as_deref() == Some(session)
    }
    fn transcript(&self, session: &str) -> Option<&Transcript> {
        self.agents.live.transcript_of(session)
    }
    fn timeline_rows(&self, session: &str) -> Option<Rc<Projection>> {
        MessageNavHost::transcript(self, session).map(|t| session_view::timeline::rows(self, t))
    }
    fn session_revert(&self, session: &str) -> Option<&str> {
        session_revert(self, session)
    }
    fn timeline_at_end(&self, session: &str) -> bool {
        self.agents.live.view.ends.at_end(session)
    }
    fn before_jump_open(&mut self) -> bool {
        rewind::close_message_menu(self);
        std::mem::replace(&mut self.agents.live.composer.focused, false)
    }
    fn restore_composer_focus(&mut self, focused: bool) {
        self.agents.live.composer.focused = focused;
    }
}
