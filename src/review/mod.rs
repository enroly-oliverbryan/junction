//! The review pane: the chat's session's changes beside the chat, as OpenCode Desktop's Review
//! tab shows them (`plugins/review`, its panel ported in `view.rs`), with line comments that go
//! to the chat's composer as cards and to the agent with the next prompt.
//!
//! The changes come from OpenCode Desktop's changes engine (`opencode-feature-review`), with
//! `State` as its `ReviewHost`: the session folder's uncommitted changes, the branch's against
//! the default branch, or the last turn's, read from the service and parsed off the UI thread,
//! read again as the live thread hears files change (`LiveEvent::FilesEvent`). The diff is
//! opencode-code-view's `DiffViewer`; its lines take comments through
//! `opencode-feature-annotations`' `line_comments`, with `State` as its `LineCommentsHost`:
//! select lines (or press a line's `+`) and write a comment under them. Each comment waits in
//! the composer as a card, as a quote does (`quotes.rs`), and goes with the next prompt as the
//! file's lines and the comment (`opencode_kit::quote::model_text`); ⌘Return in its box sends it
//! on its own.
//!
//! The pane opens from the chat's header or ⌃⌘R and widens the side pane by its own width
//! (`Settings::review_width`); the divider between the chat and the review moves that width.

pub mod rail;
pub mod view;

use std::rc::Rc;
use std::sync::mpsc;

use opencode_code_view::ExpandMode;
use opencode_feature_annotations::line_comments::{self, CommentMenuPick, Discarded, LineComments, LineCommentsHost, Range, Spot, Surface, host};
use opencode_feature_review::{self as engine, ChangeMode, ReviewHost, ReviewJob, ReviewPane, ReviewReply};
use opencode_kit::client::Server;
use opencode_kit::model::CommentOrigin;
use opencode_kit::servers::ServerKey;
use opencode_ui::popup::Menu;
use rune::{El, KeyEvent, TextEdit, Tx};
use rune_kit::diff::DiffMode;
use serde_json::Value;

use crate::State;

/// The live thread's events that may change what a session changed (`LiveEvent::FilesEvent`).
pub const FILES_EVENTS: [&str; 5] =
    ["filesystem.changed", "session.step.ended", "session.execution.succeeded", "session.revert.committed", "vcs.branch.updated"];

/// The review's width until dragged: room for the file list and a split diff.
pub const DEFAULT_W: f32 = 960.0;
/// What the board keeps when the review opens beside the side pane.
const BOARD_KEEPS: f32 = 320.0;
/// The least the review and the chat beside it keep.
pub const MIN_W: f32 = 420.0;
pub const CHAT_MIN_W: f32 = 380.0;
/// The side pane's range while the review is beside the chat, and while it isn't.
const WIDE_RANGE: (f32, f32) = (CHAT_MIN_W + MIN_W, 3200.0);
pub const NARROW_RANGE: (f32, f32) = (440.0, 1100.0);

pub struct Review {
    /// The changes engine's state: each session's changes and how their read went.
    pub pane: ReviewPane,
    /// Every session's line comments, and the comment boxes open on the diff.
    pub comments: LineComments,
    /// The sessions whose chats have the review open beside them (⌃⌘R, the chat header's
    /// button), by id: each session keeps its own, for the run.
    pub open: std::collections::HashSet<String>,
    /// The width the side pane was widened by for it (open, with a chat on show), else 0.
    added: f32,
    /// The file list's filter.
    pub filter: TextEdit,
    /// The suggested commit the review shows alone (`State::review_commit`), by id: the
    /// uncommitted changes of its files only. Ignored once it's no longer pending for the
    /// review's session (`State::review_scope`).
    pub scope: Option<i64>,
    /// The session the review last read for.
    shown: Option<String>,
    /// The split between the chat and the review as last laid out, for turning the divider's
    /// ratio into the review's width.
    pub split_w: f32,
    /// The review's body (file list and diff) as last laid out, for turning the file list's
    /// divider's ratio into its width.
    pub body_w: f32,
    /// The diff's overview rail's height as last laid out (`rail.rs`).
    pub rail_h: f32,
    /// The diff's visible rows the rail last drew its box over (`rail::follow`).
    pub rail_rows: Option<std::ops::Range<usize>>,
    /// Untracked folders' listings read on their threads (`ReviewJob`), for `poll`.
    replies: (mpsc::Sender<ReviewReply>, mpsc::Receiver<ReviewReply>),
    /// Headless scenes' changes, as the engine reads a fixture (`load_fixture_diffs`).
    pub fixture: Value,
}

impl Default for Review {
    fn default() -> Self {
        let mut pane = ReviewPane::default();
        pane.diff_mode = DiffMode::Split;
        Review {
            pane,
            comments: LineComments::default(),
            open: std::collections::HashSet::new(),
            added: 0.0,
            filter: TextEdit::new(""),
            scope: None,
            shown: None,
            split_w: 0.0,
            body_w: 0.0,
            rail_h: 0.0,
            rail_rows: None,
            replies: mpsc::channel(),
            fixture: Value::Null,
        }
    }
}

impl Review {
    pub fn set_waker(&mut self, waker: rune::Waker) {
        self.pane.set_waker(waker.clone());
        self.comments.set_waker(waker.clone());
        opencode_code_view::register_syntax_waker(waker);
    }
}

impl State {
    /// The session the review shows: the chat's, while the pane is open beside it.
    pub(crate) fn review_session(&self) -> Option<&str> {
        let live = &self.agents.live;
        live.focused.as_deref().filter(|_| self.review_open() && self.inspector.is_open())
    }

    /// The side pane's chat has its review on show beside it (the pane open on its Review tab,
    /// not a terminal's: `terminal.rs`).
    pub(crate) fn review_open(&self) -> bool {
        self.panel_session().is_some_and(|sid| self.panel_open() && self.panel_tab(sid) == Some(crate::terminal::Tab::Review))
    }

    /// Opens or closes the review beside the chat (⌃⌘R, the chat header's button), for its
    /// session alone: with a terminal on show, the pane moves to the review.
    pub fn toggle_review(&mut self) {
        let Some(sid) = self.panel_session().map(str::to_owned) else { return };
        if self.review_open() {
            self.close_panel();
        } else {
            self.show_panel_tab(&sid, crate::terminal::Tab::Review);
        }
        sync_layout(self);
    }

    /// The suggested commit the review shows alone, while it's pending for the review's session.
    pub(crate) fn review_scope(&self) -> Option<&crate::model::CommitSuggestion> {
        let (id, sid) = (self.review.scope?, self.review_session()?);
        self.commits_for(sid).find(|c| c.id == id)
    }

    /// The review's files, as the scope has them: its suggested commit's files, else all.
    pub(crate) fn review_files(&self) -> Option<std::collections::HashSet<String>> {
        self.review_scope().map(|c| c.files.iter().map(|f| f.trim_start_matches("./").to_owned()).collect())
    }

    /// Reviews suggested commit `id` alone (its tray row's Open diff, or its pill over the
    /// review): the review opens on the uncommitted changes, showing only the commit's files.
    /// `None` goes back to all the changes.
    pub(crate) fn review_commit(&mut self, id: Option<i64>, tx: &mut Tx) {
        tx.instant();
        self.review.scope = id;
        if id.is_none() {
            return;
        }
        if !self.review_open() {
            self.toggle_review();
        }
        sync_layout(self);
        let Some(sid) = self.review_session().map(str::to_owned) else { return };
        if self.review.pane.sessions.get(&sid).is_some_and(|sr| sr.mode != ChangeMode::Git) {
            engine::set_session_mode(self, &sid, ChangeMode::Git);
        }
        keep_in_scope(self, tx);
    }

    /// Opens the review on `path`, near `line` when given (a comment card's press).
    pub(crate) fn open_review_at(&mut self, sid: &str, path: &str, line: Option<u32>, tx: &mut Tx) {
        if !self.review_open() {
            self.toggle_review();
        }
        engine::open_for_session(self, sid, None, None, Some(path), line, tx);
    }

    /// The review's width: as last dragged, else the default, leaving the board `BOARD_KEEPS`
    /// (as last laid out) when it opens.
    pub(crate) fn review_width(&self) -> f32 {
        if self.review.added > 0.0 {
            return self.review.added;
        }
        let w = self.settings.review_width.unwrap_or(DEFAULT_W);
        let room = if self.board_w > 0.0 { self.board_w - BOARD_KEEPS } else { w };
        w.min(room).max(MIN_W)
    }

    /// The side pane's width as saved: the chat's alone, the review's taken off while it's
    /// beside it.
    pub(crate) fn chat_pane_width(&self) -> f32 {
        let w = self.inspector.width();
        if self.review.added > 0.0 { (w - self.review.added).max(NARROW_RANGE.0) } else { w }
    }

    /// The divider between the chat and the review moved to `ratio` of the split.
    pub(crate) fn set_review_ratio(&mut self, ratio: f32) {
        let total = if self.review.split_w > 0.0 { self.review.split_w } else { self.inspector.width() };
        // The side pane keeps its width: the chat takes what the review leaves.
        let review = (total * (1.0 - ratio)).round().max(MIN_W);
        self.review.added = review;
        if self.settings.review_width != Some(review) {
            self.update_settings(|st| st.review_width = Some(review));
        }
    }

    /// The split's ratio: the chat's share of it.
    pub(crate) fn review_ratio(&self) -> f32 {
        let total = if self.review.split_w > 0.0 { self.review.split_w } else { self.inspector.width() };
        if total <= 0.0 {
            return 0.5;
        }
        ((total - self.review_width()) / total).clamp(0.05, 0.95)
    }

    pub(crate) fn review_dir(&self, sid: &str) -> Option<&str> {
        let recorded = self.agents.sessions.iter().find(|a| a.id == sid).map(|a| a.directory.as_str());
        recorded.or_else(|| self.agents.live.info(sid).map(|i| i.directory.as_str())).filter(|d| !d.is_empty())
    }
}

/// Widens the side pane by the review's width while the review shows beside a chat, and gives
/// it back when it doesn't: the chat keeps its width either way. Reads the shown session's
/// changes when it changes.
pub fn sync_layout(s: &mut State) {
    // The pane is as wide on a terminal's tab as on the review's.
    let want = s.panel_open() && s.panel_session().is_some_and(|sid| s.panel_tab(sid).is_some());
    if want != (s.review.added > 0.0) {
        let chat = s.chat_pane_width();
        let review = s.review_width();
        let (range, width) = if want { (WIDE_RANGE, chat + review) } else { (NARROW_RANGE, chat) };
        s.inspector = s.inspector.range(range.0, range.1);
        s.inspector.set_width(width);
        s.review.added = if want { review } else { 0.0 };
    }
    let shown = s.review_session().map(str::to_owned);
    if shown != s.review.shown {
        s.review.shown = shown.clone();
        s.review.filter = TextEdit::new("");
        if let Some(sid) = shown {
            engine::refresh_on_open(s, &sid);
        }
    }
    sync_wrap(s);
}

/// Each session's diff wraps long lines or not as Settings has it (`Settings::review_wrap`); a
/// read's fresh diff comes in with the engine's own choice, so this runs after it lands.
fn sync_wrap(s: &mut State) -> bool {
    let wrap = s.settings.review_wrap;
    let pane = &mut s.review.pane;
    let mut changed = false;
    if pane.empty_diffs.wrap() != wrap {
        pane.empty_diffs.set_wrap(wrap);
    }
    for sr in pane.sessions.values_mut().filter(|sr| sr.diffs.wrap() != wrap) {
        sr.diffs.set_wrap(wrap);
        sr.stamp += 1;
        changed = true;
    }
    changed
}

/// Wraps long lines in the review's diffs, or lets them scroll sideways.
pub(crate) fn set_wrap(s: &mut State, wrap: bool) {
    if s.settings.review_wrap != wrap {
        s.update_settings(|st| st.review_wrap = wrap);
    }
    sync_wrap(s);
}

/// While the review shows one suggested commit, the diff shows one of its files: the first
/// in the tree's order when it's on another (as it is on scoping, or after a read). True when
/// it moved.
fn keep_in_scope(s: &mut State, tx: &mut Tx) -> bool {
    let (Some(files), Some(sid)) = (s.review_files(), s.review_session().map(str::to_owned)) else { return false };
    let Some(sr) = s.review.pane.sessions.get(&sid) else { return false };
    if sr.active_path.as_ref().is_some_and(|a| files.contains(a)) {
        return false;
    }
    let Some(first) = view::order(sr, Some(&files)).into_iter().next() else { return false };
    view::show_file(s, &sid, &first, tx);
    true
}

/// A live event that may change what a session changed.
pub fn event(s: &mut State, ty: &str, data: &Value) {
    if ty == "vcs.branch.updated" {
        if let Some(dir) = data["eventLocation"]["directory"].as_str().or_else(|| data["directory"].as_str()) {
            let branch = data["branch"].as_str().map(str::to_owned);
            engine::note_branch_updated(s, dir, branch);
        }
        return;
    }
    engine::note_event(s, ty, data);
}

/// Lands reads, reads again after file events, and steps the comment boxes.
pub fn poll(s: &mut State, tx: &mut Tx) -> bool {
    sync_layout(s);
    let mut changed = engine::poll(s, tx);
    changed |= sync_wrap(s);
    changed |= rail::follow(s);
    changed |= keep_in_scope(s, tx);
    let replies: Vec<ReviewReply> = s.review.replies.1.try_iter().collect();
    for reply in replies {
        engine::apply_reply(s, reply, tx);
        changed = true;
    }
    if let Some(sid) = s.review_session().map(str::to_owned) {
        changed |= engine::rehydrate_if_reclaimed(s, &sid, tx);
    }
    changed | line_comments::poll(s, tx)
}

/// Escape lets go of a selection's Comment button.
pub fn escape(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    use line_comments::selection::{Event, State as Sel, dispatch};
    if ev.key != rune::Key::Escape || !matches!(s.review.comments.selection, Sel::Settling { .. } | Sel::Shown(_)) {
        return false;
    }
    dispatch(s, Event::Clear, tx);
    true
}

/// ⌃⌘R opens or closes the review, as OpenCode Desktop's Open review.
pub fn key(s: &mut State, ev: &KeyEvent, tx: &Tx) -> bool {
    static TOGGLE: std::sync::LazyLock<rune::Keybind> = std::sync::LazyLock::new(|| rune::Keybind::new("ctrl+mod+r"));
    if TOGGLE.matches_tx(ev, tx) && s.pane_chat().is_some() {
        s.toggle_review();
        return true;
    }
    false
}

/// A sent prompt took these comment cards with it: their comments leave the diff.
pub fn sent(s: &mut State, session: &str, comments: &[opencode_kit::model::PromptComment]) {
    for id in comments.iter().filter_map(|c| c.file()).filter_map(|f| f.id.clone()) {
        line_comments::remove_line_comment(s, &ServerKey::sidecar(), session, &id);
    }
}

impl ReviewHost for State {
    fn review(&self) -> &ReviewPane {
        &self.review.pane
    }
    fn review_mut(&mut self) -> &mut ReviewPane {
        &mut self.review.pane
    }
    fn session_directory(&self, sid: &str) -> Option<&str> {
        self.review_dir(sid)
    }
    fn live_server(&self) -> Option<&Server> {
        self.menus_server_ref()
    }
    fn fixture_root(&self) -> Option<&Value> {
        Some(&self.review.fixture)
    }
    fn review_shown(&self) -> bool {
        self.review_session().is_some()
    }
    fn show_review_tab(&mut self, _sid: &str, _focus_panel: bool, _tx: &mut Tx) {
        if !self.review_open() {
            self.toggle_review();
        }
    }
    fn open_file_in_files_panel(&mut self, sid: &str, path: &str, _tx: &mut Tx) {
        view::open_in_editor(self, sid, path);
    }
    /// An untracked folder's listing, read on a thread of its own.
    fn spawn_job(&mut self, job: ReviewJob) {
        let Some(server) = ReviewHost::live_server(self).cloned() else { return };
        let (send, wake) = (self.review.replies.0.clone(), self.agents.live.waker.clone());
        std::thread::spawn(move || {
            let _ = send.send(engine::execute_job(&server, job));
            if let Some(w) = wake {
                w();
            }
        });
    }
}

impl LineCommentsHost for State {
    fn line_comments(&self) -> &LineComments {
        &self.review.comments
    }
    fn line_comments_mut(&mut self) -> &mut LineComments {
        &mut self.review.comments
    }
    fn view_selection(&self, spot: &Spot) -> Option<Range> {
        host::diff_doc_selection(&self.review.pane.sessions.get(&spot.session)?.diffs)
    }
    fn set_view_selection(&mut self, spot: &Spot, range: Option<Range>) {
        if let Some(sr) = self.review.pane.sessions.get_mut(&spot.session) {
            host::set_diff_doc_selection(&mut sr.diffs, &spot.path, range);
        }
    }
    fn line_preview(&self, spot: &Spot, range: Range) -> Option<String> {
        host::diff_doc_preview(&self.review.pane.sessions.get(&spot.session)?.diffs, &spot.path, range)
    }
    fn showing_surface(&self, _server: &ServerKey, sid: &str, path: &str) -> Option<Surface> {
        let sr = self.review.pane.sessions.get(sid)?;
        (self.review_session() == Some(sid) && sr.active_path.as_deref() == Some(path)).then_some(Surface::Review)
    }
    fn scroll_to_lines(&mut self, spot: &Spot, range: Range, tx: &mut Tx) {
        if let Some(sr) = self.review.pane.sessions.get_mut(&spot.session) {
            host::scroll_diff_doc(&mut sr.diffs, &spot.path, range, tx);
        }
    }
    /// A comment card's press opens the review on its file.
    fn open_comment_source(&mut self, _server: &ServerKey, sid: &str, path: &str, _origin: Option<CommentOrigin>, tx: &mut Tx) {
        self.open_review_at(sid, path, None, tx);
    }
    fn offer_discarded_comment(&mut self, _title: &'static str, _discarded: Discarded) {}
    fn wrap_comment_menu_button(&self, trigger: El, anchor: String, menu: Menu, on_pick: CommentMenuPick) -> El {
        line_comments::view::popup_menu_button::<State>(trigger, anchor, menu, on_pick)
    }
}

/// The review's share of the comment cards' host (`QuoteHost`), which `quotes.rs` implements.
impl State {
    pub(crate) fn review_card_pressed(&mut self, key: u64, tx: &mut Tx) {
        line_comments::open_line_comment_card(self, key, tx);
    }
    pub(crate) fn review_card_removed(&mut self, key: u64) {
        line_comments::remove_line_comment_card(self, key);
    }
}

/// Sets the review's diff layout, kept in Settings.
pub(crate) fn set_style(s: &mut State, mode: DiffMode) {
    engine::set_diff_mode(s, mode);
    let split = mode == DiffMode::Split;
    if s.settings.review_split != split {
        s.update_settings(|st| st.review_split = split);
    }
}

pub(crate) fn set_expand(s: &mut State, mode: ExpandMode) {
    engine::set_expand_mode(s, mode);
}

pub(crate) fn set_source(s: &mut State, sid: &str, mode: ChangeMode) {
    // A suggested commit is uncommitted changes: another source shows all of its own.
    if mode != ChangeMode::Git {
        s.review.scope = None;
    }
    engine::set_session_mode(s, sid, mode);
}

/// The notes the diff's lines take: the session's comments.
pub(crate) fn notes(sid: &str) -> Rc<dyn opencode_code_view::LineNotes<State>> {
    host::Notes::new(ServerKey::sidecar(), sid, Surface::Review)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_review_widens_the_side_pane_by_its_width_and_gives_it_back() {
        let mut s = crate::init();
        crate::scene_review(&mut s);
        s.toggle_review();
        let chat = s.inspector.width();
        s.toggle_review();
        assert_eq!(s.inspector.width(), chat + s.review_width());
        assert_eq!(s.chat_pane_width(), chat, "the chat keeps its width");
        s.toggle_review();
        assert_eq!(s.inspector.width(), chat);
    }

    #[test]
    fn each_session_keeps_its_own_review_open_or_shut() {
        let mut s = crate::init();
        crate::scene_review(&mut s);
        let first = s.pane_chat().expect("the scene's chat").clone();
        let mut other = first.clone();
        other.id = "ses_other".into();
        s.agents.sessions.push(other);
        s.agents.live.chat = Some("ses_other".into());
        assert_eq!(s.pane_chat().map(|a| a.id.as_str()), Some("ses_other"));
        assert!(!s.review_open(), "another session's chat opens without the review");
        sync_layout(&mut s);
        assert_eq!(s.review.added, 0.0);
        s.agents.live.chat = Some(first.id.clone());
        assert!(s.review_open(), "the first session's review is still open");
    }

    #[test]
    fn the_scene_reads_its_changes_and_shows_the_first_file() {
        let mut s = crate::init();
        crate::scene_review(&mut s);
        let sid = s.review_session().expect("the review shows the chat's session").to_owned();
        let sr = &s.review.pane.sessions[&sid];
        assert!(sr.load.ready());
        assert_eq!(sr.meta.len(), 4);
        assert!(sr.active_path.is_some());
    }

    #[test]
    fn diffs_follow_the_wrap_setting_and_dont_wrap_by_default() {
        let mut s = crate::init();
        crate::scene_review(&mut s);
        let sid = s.review_session().unwrap().to_owned();
        assert!(!s.review.pane.sessions[&sid].diffs.wrap(), "the overview rail lines up only without wrapping");
        set_wrap(&mut s, true);
        assert!(s.review.pane.sessions[&sid].diffs.wrap());
        // A fresh read's diff takes the setting at the next poll.
        s.review.pane.sessions.get_mut(&sid).unwrap().diffs.set_wrap(false);
        poll(&mut s, &mut Tx::default());
        assert!(s.review.pane.sessions[&sid].diffs.wrap());
    }

    #[test]
    fn a_suggested_commit_shows_its_files_alone_until_all_changes_is_picked() {
        let mut s = crate::init();
        crate::scene_review_commit(&mut s);
        let sid = s.review_session().unwrap().to_owned();
        let files = s.review_files().expect("the review shows one commit");
        let shown = view::order(&s.review.pane.sessions[&sid], Some(&files));
        assert_eq!(shown, ["packages/tags/src/bulk-apply-menu.ts", "packages/tags/src/tag-service.ts"]);
        let active = s.review.pane.sessions[&sid].active_path.clone().unwrap();
        assert!(files.contains(&active), "the diff shows one of its files");
        // The other commit: its one file, which the diff moves to.
        let other = s.agents.commits.list[1].id;
        let mut tx = Tx::default();
        s.review_commit(Some(other), &mut tx);
        assert_eq!(s.review.pane.sessions[&sid].active_path.as_deref(), Some("packages/tags/test/tag-service.test.ts"));
        // Another source shows all of its own changes.
        set_source(&mut s, &sid, ChangeMode::Turn);
        assert!(s.review_files().is_none());
    }

    #[test]
    fn open_diff_opens_the_review_on_its_commit() {
        let mut s = crate::init();
        crate::scene_review_commit(&mut s);
        let id = s.agents.commits.list[1].id;
        s.toggle_review();
        assert!(s.review_session().is_none());
        s.review_commit(Some(id), &mut Tx::default());
        assert!(s.review_session().is_some(), "the review opens");
        assert_eq!(s.review_scope().map(|c| c.id), Some(id));
    }

    #[test]
    fn a_sent_comment_leaves_the_diff() {
        use opencode_kit::model::{FileComment, PromptComment};
        let mut s = crate::init();
        crate::scene_review(&mut s);
        let sid = s.review_session().unwrap().to_owned();
        let path = s.review.pane.sessions[&sid].active_path.clone().unwrap();
        let mut tx = Tx::default();
        line_comments::add_comment_with_id(&mut s, &ServerKey::sidecar(), &sid, "lc-1".into(), path.clone(), Range::line(3, None), "Rename this".into(), Some(CommentOrigin::Review), &mut tx);
        assert_eq!(s.review.comments.session(&ServerKey::sidecar(), &sid).map(|c| c.list.len()), Some(1));
        assert_eq!(s.agents.live.quotes.quotes().len(), 1, "it waits in the composer as a card");
        let comment = PromptComment::File(FileComment { path, lines: Some((3, 3)), comment: "Rename this".into(), preview: None, origin: None, id: Some("lc-1".into()), side: None, end_side: None });
        sent(&mut s, &sid, &[comment]);
        assert_eq!(s.review.comments.session(&ServerKey::sidecar(), &sid).map(|c| c.list.len()), Some(0));
    }
}
