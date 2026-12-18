//! The live side of a ticket's OpenCode sessions in Junction: their status on the board and on
//! the ticket's detail, and the chat in the side pane. The live thread
//! (`sources::opencode_live`) does the IO; this keeps what it reports and sends it what the user
//! does. The chat itself is OpenCode Desktop's session view (`chat`).
//!
//! The side pane shows a ticket with one of its sessions' chat under it, or a standalone
//! session's chat alone. That session is the one in focus (the live thread keeps its
//! transcript); none while the pane is closed. A finished run shown there counts as seen.

use std::collections::{HashMap, HashSet};

use opencode_kit::model::{Pending, Transcript};
use rune::{El, TextEdit, row, text};
use rune_kit::Kit;

use crate::State;
use crate::model::{AgentSession, OPENCODE, Owner, Session, SessionState};
use crate::sources::opencode_live::{LiveCommand, LiveEvent, LiveSession};
use crate::sync::Command;
use crate::view::{red, session_color, state_dot};

/// A reply's inline code paths and the files they name (`chat`'s `code_links`).
pub type CodeLinks = std::rc::Rc<HashMap<String, Option<String>>>;

/// The store's `settings` key the sessions marked unread are kept under, as a JSON list of ids.
const MARKED_UNREAD: &str = "marked_unread";

/// The sessions marked unread, as saved.
pub fn marked_unread(db: &crate::store::Store) -> HashSet<String> {
    db.setting(MARKED_UNREAD).ok().flatten().and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default()
}

/// A right-click on a session: Mark as Unread while it rests, Mark as Read while it shows a run
/// unseen (nothing while it runs or waits on me); rename and title, copy and export; then
/// Disconnect… and Delete…, each asking first. Master's own session keeps its name and can't be
/// disconnected or deleted from here.
pub fn session_menu(s: &mut State, id: &str, at: rune::PointerPress, tx: &mut rune::Tx) {
    use opencode_ui::popup::{self, Item, Menu};
    if !s.agents.sessions.iter().any(|a| a.id == id) {
        return;
    }
    let mut menu = Menu::new("Session");
    let read = match s.session_state(id) {
        Some(SessionState::Idle) => Some(Item::new("unread", "Mark as Unread")),
        Some(SessionState::Finished | SessionState::Failed) => Some(Item::new("read", "Mark as Read")),
        _ => None,
    };
    if let Some(item) = read {
        menu = menu.item(item).separator();
    }
    // Whose it is: Master's sessions can be taken over, the user's own handed to Master.
    let owner = s.agents.sessions.iter().find(|a| a.id == id).map(|a| a.owner);
    let hand = match owner {
        Some(Owner::ByMaster) => Some(Item::new("take-over", "Take Over")),
        Some(Owner::User) if s.master_session().is_some() => Some(Item::new("hand", "Hand to Master")),
        _ => None,
    };
    if let Some(item) = hand {
        menu = menu.item(item).separator();
    }
    let generating = s.agents.live.generating.contains(id);
    let master = owner == Some(Owner::Master);
    if !master {
        menu = menu
            .item(Item::new("rename", "Rename"))
            .item(Item::new("generate", if generating { "Generating Title…" } else { "Regenerate Title" }).enabled(!generating))
            .separator();
    }
    menu = menu.item(Item::new("copy-id", "Copy Session ID")).item(Item::new("copy-title", "Copy Title")).item(Item::new("export", "Export…"));
    if !master {
        menu = menu.separator().item(Item::new("disconnect", "Disconnect…")).item(Item::new("delete", "Delete…"));
    }
    let id = id.to_owned();
    popup::open(s, menu, at, tx, move |s: &mut State, picked: Option<&str>, tx: &mut rune::Tx| match picked {
        Some("unread") => s.set_marked_unread(&id, true),
        Some("read") => s.mark_read(&id),
        Some("take-over") => s.take_over(&id),
        Some("hand") => s.hand_to_master(&id),
        Some("rename") => {
            s.open_chat(&id);
            s.start_rename(&id);
        }
        Some("generate") => s.generate_title(&id),
        Some("copy-id") => s.copy_session(&id, false, tx),
        Some("copy-title") => s.copy_session(&id, true, tx),
        Some("export") => s.export_session(&id, tx),
        Some("disconnect") => s.ask_disconnect(&id, crate::agent::DisconnectFrom::Menu),
        Some("delete") => s.ask_delete(&id),
        _ => {}
    });
}

pub struct AgentLive {
    /// The session the side pane's chat shows (`State::pane_chat`).
    pub chat: Option<String>,
    /// Each ticket's session last shown, so its detail opens on it again.
    pub last_chat: HashMap<String, String>,
    /// Each watched session's status and requests, as last reported.
    pub sessions: Vec<LiveSession>,
    /// Whether the event stream is open; None before the live thread said.
    pub online: Option<Result<(), String>>,
    /// The shown session's transcript, by its id: one at most. A map, as the queue strip reads
    /// transcripts (`QueueHost::transcripts`); `transcript()` is the one.
    transcripts: HashMap<String, Transcript>,
    /// The queue strip's state over the composer (`queue.rs`).
    pub queue: crate::queue::Queue,
    /// Goes up whenever `transcript` changes, for what caches on it (the todos' plan).
    pub transcript_version: u64,
    /// The transcript's session while the server has older messages than it holds
    /// (`LiveEvent::MoreAbove`), the session whose older page was asked for and not yet read,
    /// and the session whose timeline is scrolled near its top: what reads older pages
    /// (`State::load_older`).
    pub more_above: Option<String>,
    pub loading_older: Option<String>,
    pub near_top: Option<String>,
    /// The todos pill's list is open, and its finishing ticks (`chat_features.rs`).
    pub todo_open: bool,
    pub todo_ticks: opencode_feature_timeline_extras::todos::Ticks,
    /// Find in the transcript (⌘F).
    pub find: opencode_feature_find::Find,
    /// System notifications (`notifications.rs`).
    pub notices: crate::notifications::Notices,
    /// Message navigation, Rewind and Fork (`history.rs`).
    pub history: crate::history::History,
    /// The window's waker, for what wakes it from other threads (notification clicks).
    pub waker: Option<rune::Waker>,
    /// The recorded session the chat is about (the side pane's, `wanted_focus`).
    pub focused: Option<String>,
    /// The subagent of `focused`'s family the chat shows in its place, opened from its row in the
    /// timeline or the running list (`subagents.rs`); none for `focused`'s own chat.
    pub child: Option<String>,
    /// The session the live thread was last told to keep a transcript of: `shown()`.
    sent_focus: Option<String>,
    /// The watched families' sessions and who in them runs (`LiveEvent::Family`).
    pub family: Vec<opencode_kit::model::SessionInfo>,
    pub running: HashSet<String>,
    /// The running list over the composer: background shells, jobs and the list's own state.
    pub shells: opencode_feature_subagents::Shells,
    /// The running list's elapsed-time clock, whole seconds.
    pub activity_clock: i64,
    /// The sessions the live thread was last told to follow, and their folders it serves the
    /// `junction` MCP on.
    watched: Vec<String>,
    folders: Vec<String>,
    /// The chat's composer text, and the files attached to it: inline (images, PDFs) and by path.
    pub composer: TextEdit,
    pub files: Vec<opencode_kit::model::Attachment>,
    pub paths: Vec<opencode_kit::client::PathAttachment>,
    /// The session whose title the chat header is renaming (a press on it), and the name typed.
    pub rename: Option<String>,
    pub rename_edit: TextEdit,
    /// Requests answered here whose answer the stream hasn't confirmed yet.
    pub answered: HashSet<String>,
    /// The idle time each session was last marked seen at, so it's sent once.
    pub(crate) viewed: HashMap<String, i64>,
    /// Sessions marked unread from their right-click menu: shown Finished while OpenCode has
    /// them read, until their chat next opens (`State::session_state`). OpenCode can't take a
    /// view back, so it's Junction's own, kept in the store's `settings` table (`MARKED_UNREAD`).
    pub marked_unread: HashSet<String>,
    /// The session view's own state: its disclosures, media, scroll ends and composer.
    pub view: session_view::ViewState,
    /// `session_view::poll` is running: its copy-tick upkeep isn't a copy (`chat.rs`'s
    /// `copied_state_mut`).
    pub view_polling: bool,
    /// The question dock's picks and typed answers.
    pub dock: session_view::dock::Dock,
    /// The session view's tuning values, at their defaults.
    pub knobs: rune_knobs::Knobs,
    /// Seconds since launch and Unix ms, as `poll` last saw them (the view's animations).
    pub clock: f64,
    pub now_ms: i64,
    /// The request the dock showed last frame, to animate it opening and closing.
    pub dock_shown: Option<String>,
    /// Each session's suggested next prompt, for the run that went idle at the time beside it
    /// (Unix ms), and the ones Escape dismissed.
    pub suggestions: HashMap<String, (i64, String)>,
    /// The composer's `@` and `/` menus (`composer.rs`).
    pub menus: crate::composer::Menus,
    pub dismissed: HashSet<(String, i64)>,
    /// Inline code naming files, per reply (`chat`'s `code_links`), so the disk is read once.
    pub code_links: std::cell::RefCell<HashMap<u64, CodeLinks>>,
    /// Whether a video or audio file a reply names is there, by absolute path (`chat`'s
    /// `reply_media_sources`), so each is looked up once while Junction runs.
    pub media_files: std::cell::RefCell<HashMap<String, bool>>,
    /// A chat clip on show full screen (`fullscreen.rs`).
    pub fullscreen: crate::fullscreen::Fullscreen,
    /// Code blocks whose wrap button was pressed, against `Settings::wrap_code`, by
    /// session-view's `"{row}:{block}"` key. Kept while Junction runs.
    pub code_wrap: HashMap<String, bool>,
    /// The last prompt sent, as drafted, until the next send: put back if it doesn't send.
    pub unsent: Option<Unsent>,
    /// The composer's model and effort pickers, and their picks by session (`pickers.rs`).
    pub pickers: session_view::pickers::Pickers,
    /// Whether OpenCode's own model prefs were read into `pickers` (once).
    pub prefs_loaded: bool,
    /// Transcript quotes waiting in the composer, the Quote button and the comment editor
    /// (`quotes.rs`).
    pub quotes: opencode_feature_annotations::Quotes,
    /// The quotes other sessions' composers held when the chat left them.
    pub parked_quotes: HashMap<String, Vec<opencode_kit::model::PromptComment>>,
    /// Every session's waiting requests in one list, for auto-accept (`auto_accept.rs`).
    pub pending: Vec<Pending>,
    /// The drop overlay over the chat while files are dragged onto it (`dropzone.rs`).
    pub drop: opencode_feature_composer_input::dropzone::Dropzone,
    /// Sessions whose title OpenCode is generating (the session menu's Regenerate Title).
    pub generating: HashSet<String>,
}

/// A sent prompt's draft, under the message id it went as.
pub struct Unsent {
    pub id: String,
    pub text: String,
    pub files: Vec<opencode_kit::model::Attachment>,
    pub paths: Vec<opencode_kit::client::PathAttachment>,
    pub comments: Vec<opencode_kit::model::PromptComment>,
}

impl Default for AgentLive {
    fn default() -> Self {
        AgentLive {
            chat: None,
            last_chat: HashMap::new(),
            sessions: Vec::new(),
            online: None,
            transcripts: HashMap::new(),
            queue: Default::default(),
            transcript_version: 0,
            more_above: None,
            loading_older: None,
            near_top: None,
            todo_open: false,
            todo_ticks: Default::default(),
            find: Default::default(),
            notices: Default::default(),
            history: Default::default(),
            waker: None,
            focused: None,
            child: None,
            sent_focus: None,
            family: Vec::new(),
            running: HashSet::new(),
            shells: Default::default(),
            activity_clock: 0,
            watched: Vec::new(),
            folders: Vec::new(),
            composer: TextEdit::new(""),
            files: Vec::new(),
            paths: Vec::new(),
            rename: None,
            rename_edit: TextEdit::new(""),
            answered: HashSet::new(),
            viewed: HashMap::new(),
            marked_unread: HashSet::new(),
            view: session_view::ViewState::default(),
            view_polling: false,
            dock: session_view::dock::Dock::default(),
            knobs: rune_knobs::Knobs::default(),
            clock: 0.0,
            now_ms: 0,
            dock_shown: None,
            code_links: Default::default(),
            media_files: Default::default(),
            fullscreen: Default::default(),
            suggestions: HashMap::new(),
            menus: Default::default(),
            dismissed: HashSet::new(),
            code_wrap: HashMap::new(),
            unsent: None,
            pickers: Default::default(),
            prefs_loaded: false,
            quotes: Default::default(),
            parked_quotes: HashMap::new(),
            pending: Vec::new(),
            drop: Default::default(),
            generating: HashSet::new(),
        }
    }
}

impl AgentLive {
    /// The session the chat's timeline shows: a subagent opened in it, else the focused one.
    pub fn shown(&self) -> Option<&str> {
        self.child.as_deref().or(self.focused.as_deref())
    }

    /// What's known of family member `id` (`LiveEvent::Family`).
    pub fn info(&self, id: &str) -> Option<&opencode_kit::model::SessionInfo> {
        self.family.iter().find(|i| i.id == id)
    }

    /// The transcript the live thread keeps, when it's `session`'s.
    pub fn transcript_of(&self, session: &str) -> Option<&Transcript> {
        self.transcripts.get(session)
    }

    /// The transcript the live thread keeps.
    pub fn transcript(&self) -> Option<&Transcript> {
        self.transcripts.values().next()
    }

    pub fn transcript_mut(&mut self) -> Option<&mut Transcript> {
        self.transcripts.values_mut().next()
    }

    /// Puts `t` in place of the transcript kept, or none.
    pub fn set_transcript(&mut self, t: Option<Transcript>) {
        self.transcripts.clear();
        if let Some(t) = t {
            self.transcripts.insert(t.session.clone(), t);
        }
    }

    pub fn transcripts(&self) -> &HashMap<String, Transcript> {
        &self.transcripts
    }

    pub fn transcripts_mut(&mut self) -> &mut HashMap<String, Transcript> {
        &mut self.transcripts
    }

    pub fn get(&self, id: &str) -> Option<&LiveSession> {
        self.sessions.iter().find(|s| s.id == id)
    }

    /// The pending request `id`, in any watched session.
    pub fn request(&self, id: &str) -> Option<&Pending> {
        self.sessions.iter().flat_map(|s| &s.pending).find(|p| p.id() == id)
    }
}

impl State {
    /// The session menu's Regenerate Title: OpenCode titles the session from its conversation
    /// (on the worker, `Command::GenerateTitle`).
    pub(crate) fn generate_title(&mut self, id: &str) {
        if self.agents.live.generating.insert(id.to_owned()) {
            self.send(Command::GenerateTitle { session: id.to_owned() });
        }
    }

    /// The session menu's Copy Session ID and Copy Title.
    pub(crate) fn copy_session(&mut self, id: &str, title: bool, tx: &mut rune::Tx) {
        let text = match title {
            false => id.to_owned(),
            true => match self.agents.sessions.iter().find(|a| a.id == id) {
                Some(a) => a.title.clone(),
                None => return,
            },
        };
        tx.copy(text);
        self.sound(crate::sounds::Sound::Copy);
    }

    /// The session menu's Export…: where to save it, then OpenCode's JSON of it written there
    /// (on the worker, `Command::ExportSession`).
    pub(crate) fn export_session(&mut self, id: &str, tx: &mut rune::Tx) {
        let Some(a) = self.agents.sessions.iter().find(|a| a.id == id) else { return };
        let name: String = a.short_title().chars().map(|c| if c.is_alphanumeric() || c == ' ' || c == '-' { c } else { '-' }).collect();
        let options = rune::FileDialogOptions { title: "Export session".into(), file_name: Some(format!("{}.json", name.trim())), ..Default::default() };
        let id = id.to_owned();
        tx.save_file(options, move |s: &mut State, picked, _| match picked {
            Ok(Some(path)) => {
                s.send(Command::ExportSession { session: id, path });
            }
            Ok(None) => {}
            Err(e) => s.chat_error(e.0),
        });
    }

    pub(crate) fn live(&mut self, cmd: LiveCommand) {
        self.send(Command::Live(cmd));
    }

    /// Asks for the shown transcript's next page of older messages while its timeline is near
    /// its top, the server has more and no page is on its way.
    pub(crate) fn load_older(&mut self) {
        let live = &self.agents.live;
        let Some(id) = live.shown().map(str::to_owned) else { return };
        let wanted = live.near_top.as_deref() == Some(id.as_str()) && live.more_above.as_deref() == Some(id.as_str()) && live.loading_older.is_none();
        if wanted {
            self.agents.live.loading_older = Some(id.clone());
            self.live(LiveCommand::LoadOlder(id));
        }
    }

    /// Tells the live thread which sessions to follow, when that changed, and what to focus.
    pub fn watch_agents(&mut self) {
        if !self.settings.opencode {
            return;
        }
        let ids: Vec<String> = self.agents.sessions.iter().map(|s| s.id.clone()).collect();
        if ids != self.agents.live.watched {
            self.agents.live.watched = ids.clone();
            // What was kept per session goes with the sessions no longer recorded.
            let live = &mut self.agents.live;
            live.viewed.retain(|id, _| ids.contains(id));
            let marks = live.marked_unread.len();
            live.marked_unread.retain(|id| ids.contains(id));
            if live.marked_unread.len() != marks {
                self.save_marks();
            }
            let live = &mut self.agents.live;
            live.suggestions.retain(|id, _| ids.contains(id));
            live.dismissed.retain(|(id, _)| ids.contains(id));
            live.history.forget_others(&ids);
            live.notices.forget_others(&ids);
            self.live(LiveCommand::Watch(ids));
        }
        let mut folders: Vec<String> = self.agents.sessions.iter().map(|s| s.directory.clone()).collect();
        folders.sort();
        folders.dedup();
        if folders != self.agents.live.folders {
            self.agents.live.folders = folders.clone();
            self.live(LiveCommand::Folders(folders));
        }
        self.sync_agent_focus();
    }

    /// OpenCode was turned on or off: start over, so the (new) live thread hears everything.
    pub fn reset_agent_live(&mut self) {
        let mut fresh = AgentLive::default();
        // The view's wakers were set up once, at launch.
        std::mem::swap(&mut fresh.view, &mut self.agents.live.view);
        std::mem::swap(&mut fresh.menus, &mut self.agents.live.menus);
        std::mem::swap(&mut fresh.find, &mut self.agents.live.find);
        std::mem::swap(&mut fresh.notices, &mut self.agents.live.notices);
        std::mem::swap(&mut fresh.marked_unread, &mut self.agents.live.marked_unread);
        fresh.waker = self.agents.live.waker.take();
        self.agents.live = fresh;
        self.watch_agents();
    }

    /// The session whose chat the side pane shows, open or sliding shut: under the selected
    /// ticket, the one picked there (else `ticket_chat`'s); with no ticket, a standalone one's.
    pub fn pane_chat(&self) -> Option<&AgentSession> {
        if !self.settings.opencode {
            return None;
        }
        let find = |id: &str| self.agents.sessions.iter().find(|a| a.id == id);
        let picked = self.agents.live.chat.as_deref().and_then(find);
        match self.selection() {
            Some(t) => match picked.filter(|a| a.ticket() == Some(t.key.as_str())) {
                Some(a) => Some(a),
                None => self.ticket_chat(&t.key).and_then(|id| find(&id)),
            },
            None => picked,
        }
    }

    /// The session whose transcript the side pane shows, if it's open.
    fn wanted_focus(&self) -> Option<String> {
        if !self.inspector.is_open() {
            return None;
        }
        self.pane_chat().map(|a| a.id.clone())
    }

    /// The session `key`'s detail shows: the one last shown there, else its newest.
    pub(crate) fn ticket_chat(&self, key: &str) -> Option<String> {
        let mine = || self.agents.sessions.iter().filter(|a| a.ticket() == Some(key));
        let last = self.agents.live.last_chat.get(key).filter(|id| mine().any(|a| a.id == **id));
        last.cloned().or_else(|| mine().max_by_key(|a| a.created_at).map(|a| a.id.clone()))
    }

    /// Opens the side pane on `session`: under its ticket's detail when the ticket is on the
    /// board, else alone, with its composer focused for typing.
    pub fn open_chat(&mut self, session: &str) {
        let Some(a) = self.agents.sessions.iter().find(|a| a.id == session) else { return };
        let ticket = a.ticket().filter(|k| self.tickets.iter().any(|t| t.key == *k)).map(str::to_owned);
        if let Some(key) = &ticket {
            self.agents.live.last_chat.insert(key.clone(), session.to_owned());
        }
        self.selected = ticket;
        self.agents.live.chat = Some(session.to_owned());
        self.set_marked_unread(session, false);
        self.inspector.set_open(true);
        self.sync_agent_focus();
        self.focus_composer();
        // The composer's model picker lists the service's models.
        if self.agents.live.pickers.catalog.models.is_empty() {
            self.send(crate::sync::Command::ListModels);
        }
    }

    /// The focused session's suggested next prompt, while the box is empty and the run it was
    /// made after is still the session's latest (idle since, not dismissed).
    pub fn prompt_suggestion(&self) -> Option<&str> {
        let live = &self.agents.live;
        if !self.settings.prompt_suggestions || !live.composer.text.is_empty() {
            return None;
        }
        let id = live.focused.as_deref()?;
        let (idle, text) = live.suggestions.get(id)?;
        let l = live.get(id)?;
        let resting = matches!(l.state, SessionState::Idle | SessionState::Finished) && l.idle == Some(*idle);
        (resting && !live.dismissed.contains(&(id.to_owned(), *idle))).then_some(text.as_str())
    }

    /// Tab or → puts the suggestion in the empty box; Escape dismisses it. False when there's
    /// none on show, so the keys do what they otherwise would.
    pub fn suggestion_key(&mut self, ev: &rune::KeyEvent) -> bool {
        use rune::Key;
        let plain = !(ev.mods.shift || ev.mods.cmd || ev.mods.alt || ev.mods.ctrl);
        if !plain {
            return false;
        }
        let Some(text) = self.prompt_suggestion().map(str::to_owned) else { return false };
        let live = &mut self.agents.live;
        let Some(id) = live.focused.clone() else { return false };
        match ev.key {
            Key::Tab | Key::Right => {
                let focused = live.composer.focused;
                live.composer = rune::TextEdit::new(text);
                live.composer.focused = focused;
                true
            }
            Key::Escape => {
                if let Some((idle, _)) = live.suggestions.get(&id) {
                    live.dismissed.insert((id, *idle));
                }
                true
            }
            _ => false,
        }
    }

    /// Focuses the chat's composer, when the side pane shows a chat, so typing goes to it.
    pub fn focus_composer(&mut self) {
        if self.agents.live.focused.is_some() {
            self.agents.live.composer.focused = true;
        }
    }

    /// Closes the side pane, its chat with it.
    pub fn close_chat(&mut self) {
        self.inspector.set_open(false);
        // The plan limits' popover hangs off the chat's composer.
        self.usage.open = false;
        self.sync_agent_focus();
    }

    /// Moves focus to `wanted_focus` when it changed (cheap to call often).
    pub fn sync_agent_focus(&mut self) {
        let want = self.wanted_focus();
        if want != self.agents.live.focused {
            if let Some(old) = self.agents.live.focused.clone() {
                // A queued prompt open for an edit stays as it was; the draft it held comes back.
                opencode_feature_inbox::queue::leave_edit(self, &old);
                crate::history::leaving(self, &old);
                self.park_quotes(&old);
            }
            let live = &mut self.agents.live;
            live.focused = want.clone();
            live.child = None;
            live.composer = TextEdit::new("");
            live.files.clear();
            live.paths.clear();
            live.rename = None;
            live.dock = session_view::dock::Dock::default();
            if let Some(id) = want {
                self.set_marked_unread(&id, false);
                crate::notifications::seen(self, &id);
                crate::history::focused(self, &id);
                self.unpark_quotes(&id);
                self.check_commits(&id);
            }
        }
        self.sync_shown();
        self.mark_viewed();
    }

    /// Tells the live thread to keep the shown session's transcript (`AgentLive::shown`) when
    /// that changed: the focused session, or a subagent opened in its place.
    pub(crate) fn sync_shown(&mut self) {
        let live = &mut self.agents.live;
        let shown = live.shown().map(str::to_owned);
        if shown == live.sent_focus {
            return;
        }
        live.sent_focus = shown.clone();
        live.set_transcript(None);
        live.view.expanded.clear();
        self.live(LiveCommand::Focus(shown));
        crate::queue::shown_changed(self);
        crate::subagents::shown_changed(self);
    }

    /// A finished or failed run in focus has been seen.
    fn mark_viewed(&mut self) {
        let Some(id) = self.agents.live.focused.clone() else { return };
        self.view_run(id);
    }

    /// Tells OpenCode session `id`'s finished or failed run has been seen, once per run.
    fn view_run(&mut self, id: String) {
        let Some((state, Some(idle))) = self.agents.live.get(&id).map(|l| (l.state, l.idle)) else { return };
        if matches!(state, SessionState::Finished | SessionState::Failed) && self.agents.live.viewed.get(&id) != Some(&idle) {
            self.agents.live.viewed.insert(id.clone(), idle);
            self.live(LiveCommand::Viewed { session: id, idle });
        }
    }

    /// Session `id`'s state as shown: a resting one marked unread shows Finished.
    pub(crate) fn session_state(&self, id: &str) -> Option<SessionState> {
        let live = &self.agents.live;
        let state = live.get(id)?.state;
        Some(if state == SessionState::Idle && live.marked_unread.contains(id) { SessionState::Finished } else { state })
    }

    /// Marks session `id` unread, or takes the mark off, saving the change.
    pub(crate) fn set_marked_unread(&mut self, id: &str, on: bool) {
        let marks = &mut self.agents.live.marked_unread;
        let changed = if on { marks.insert(id.to_owned()) } else { marks.remove(id) };
        if changed {
            self.save_marks();
        }
    }

    /// Mark as Read: takes off the mark, and tells OpenCode its unseen run has been seen.
    pub(crate) fn mark_read(&mut self, id: &str) {
        self.set_marked_unread(id, false);
        self.view_run(id.to_owned());
    }

    fn save_marks(&self) {
        let mut ids: Vec<&String> = self.agents.live.marked_unread.iter().collect();
        ids.sort();
        let json = serde_json::to_string(&ids).unwrap_or_default();
        self.persist(|db| db.set_setting(MARKED_UNREAD, &json));
    }

    pub fn got_live(&mut self, e: LiveEvent) {
        let live = &mut self.agents.live;
        match e {
            LiveEvent::Sessions(v) => {
                // An answer the stream confirmed (its request gone) is no longer in flight.
                live.answered.retain(|id| v.iter().any(|s| s.pending.iter().any(|p| p.id() == id)));
                crate::history::sessions(self, &v);
                self.retitle(&v);
                let moved = self.relocate(&v);
                self.agents.live.sessions = v;
                if moved {
                    self.watch_agents();
                }
                self.auto_accept_pending();
                crate::pickers::settle(self);
                self.mark_viewed();
            }
            LiveEvent::Online(r) => {
                let back = r.is_ok();
                live.online = Some(r);
                if back {
                    crate::subagents::reconnected(self);
                    // Prompts queued or taken out while the stream was down.
                    crate::queue::read_inbox(self);
                }
            }
            LiveEvent::Family(f) => crate::subagents::family(self, f),
            LiveEvent::BackgroundEvent { ty, data } => crate::subagents::event(self, &ty, &data),
            LiveEvent::FilesEvent { ty, data } => crate::review::event(self, &ty, &data),
            LiveEvent::PtyEvent { ty, data } => crate::terminal::event(self, &ty, &data),
            LiveEvent::Background(reply) => opencode_feature_subagents::apply_reply(self, *reply),
            LiveEvent::Transcript(t) => {
                if t.as_ref().is_none_or(|t| Some(t.session.as_str()) == live.shown()) {
                    live.set_transcript(t);
                    live.transcript_version += 1;
                    crate::queue::transcript_landed(self);
                }
            }
            LiveEvent::MoreAbove(more) => {
                live.more_above = more;
                live.loading_older = None;
                // Still near the top (a page shorter than the view): the next one.
                self.load_older();
            }
            LiveEvent::Suggestion { session, idle, text } => {
                live.suggestions.insert(session, (idle, text));
            }
            LiveEvent::Notice { ty, data, session, root, running_child } => {
                // A finished run may have changed its suggestions' files.
                if ty.starts_with("session.execution.") {
                    self.check_commits(&root);
                }
                // A subagent's request waits on me too; only the root's run ending counts.
                // A permission auto-accept answers asks nothing of me.
                if self.auto_accepted_notice(&ty, &data, &root) {
                    return;
                }
                // An automation's runs: a finish is quiet, its outcome counted by the worker.
                if let Some(quiet) = self.automation_notice(&ty, &session, &root) {
                    if quiet {
                        return;
                    }
                } else if self.master_notice(&ty, &data, &session, &root, running_child) {
                    return;
                }
                let sound = match ty.as_str() {
                    "permission.asked" | "form.created" => Some(crate::sounds::Sound::Waiting),
                    "session.execution.succeeded" if session == root && !running_child => Some(crate::sounds::Sound::Finished),
                    "session.execution.failed" if session == root => Some(crate::sounds::Sound::Failed),
                    _ => None,
                };
                if let Some(sound) = sound {
                    self.sound(sound);
                }
                crate::notifications::event(self, &ty, &data, &session, &root, running_child);
            }
            LiveEvent::CommitSuggested(c) => self.got_commit(c),
            LiveEvent::PrSuggested(p) => self.got_pr(p),
            LiveEvent::Retracted { commits, pr } => {
                for id in commits {
                    self.retracted_commit(id);
                }
                if let Some(id) = pr {
                    self.retracted_pr(id);
                }
            }
            LiveEvent::SyntheticSent { id, result } => self.told(&id, &result),
            LiveEvent::Reacted { message, emoji } => self.agents.reactions.set(message, emoji),
            LiveEvent::Context { session, key, result } => self.got_context(session, key, result),
            LiveEvent::BuildRequested { session, directory } => self.start_build(crate::update::Origin::Session { session, directory }),
            LiveEvent::Settled(id) => crate::notifications::settled(self, &id),
            LiveEvent::Reverted { session, ty, data } => crate::history::reverted(self, &session, &ty, &data),
            LiveEvent::Written { ticket, result } => crate::history::written(self, ticket, *result),
            LiveEvent::Inbox { session, ty, data } => crate::queue::event(self, &session, &ty, &data),
            LiveEvent::InboxListed { session, since, rows } => crate::queue::listed(self, &session, since, rows.as_deref()),
            LiveEvent::Queue(reply) => crate::queue::reply(self, reply.0),
            LiveEvent::Sync(e) => self.apply(*e),
            LiveEvent::MasterPrompted(session) => self.master_prompted(&session, crate::master::wake::Prompter::Master),
            LiveEvent::MasterNotify { title, message } => crate::notifications::master(self, &title, &message),
            LiveEvent::AutomationRun(_) => self.send(crate::sync::Command::Automation(crate::sources::automations::Job::Refresh)),
            LiveEvent::Failed { session, error } => {
                // Answers to this session's requests (its own, or its subagents' when it's a
                // root) are no longer in flight; others' still are.
                let family: Vec<&str> = live.sessions.iter().filter(|ls| ls.id == session).flat_map(|ls| ls.pending.iter().map(|p| p.id())).collect();
                let own: Vec<&str> = live.sessions.iter().flat_map(|ls| ls.pending.iter()).filter(|p| p.session() == session).map(|p| p.id()).collect();
                let failed: Vec<String> = family.into_iter().chain(own).map(str::to_owned).collect();
                live.answered.retain(|id| !failed.contains(id));
                self.session_error(&session, error);
            }
            LiveEvent::Unsent { session, id, error } => {
                // A queued one leaves the strip.
                if let Some(inbox) = live.queue.inboxes.get_mut(&session) {
                    inbox.remove(&id);
                }
                if let Some(t) = live.transcript_mut().filter(|t| t.session == session) {
                    let before = t.messages.len();
                    t.messages.retain(|m| m.id() != id);
                    if t.messages.len() != before {
                        live.transcript_version += 1;
                    }
                }
                // The draft comes back unless another one was started since.
                if let Some(u) = live.unsent.take_if(|u| u.id == id)
                    && live.focused.as_deref() == Some(session.as_str())
                    && live.composer.text.is_empty()
                    && live.files.is_empty()
                    && live.paths.is_empty()
                    && !live.quotes.any()
                {
                    let focused = live.composer.focused;
                    live.composer = TextEdit::new(&u.text);
                    live.composer.focused = focused;
                    live.files = u.files;
                    live.paths = u.paths;
                    for c in u.comments {
                        live.quotes.push(c);
                    }
                }
                self.toast_fail("Your message didn't send", error);
            }
        }
    }

    /// Records take the titles OpenCode gave their sessions: a standalone one's, named from its
    /// first prompt as it ran, or a rename made elsewhere. Only a title that changed since the
    /// last report (or the first report of it) counts, so a rename made here, recorded at once,
    /// isn't undone by a report from before OpenCode took it.
    fn retitle(&mut self, fresh: &[LiveSession]) {
        let mut changed = Vec::new();
        for l in fresh.iter().filter(|l| !l.title.is_empty()) {
            let before = self.agents.live.sessions.iter().find(|o| o.id == l.id).map(|o| o.title.as_str());
            if before == Some(l.title.as_str()) {
                continue;
            }
            if let Some(a) = self.agents.sessions.iter_mut().find(|a| a.id == l.id && a.title != l.title) {
                a.title = l.title.clone();
                changed.push((a.id.clone(), a.title.clone()));
            }
        }
        for (session, title) in changed {
            self.send(crate::sync::Command::RetitleAgent { session, title });
        }
    }

    /// Records follow their sessions to the folders OpenCode moved them to (`session.moved`, or a
    /// move made while Junction was closed): the folder, and the checkout it belongs to, so a
    /// session started with No checkout and moved into a repository commits, pushes and gets the
    /// `junction` MCP there (`watch_agents` serves the new folder). As with titles, only a folder
    /// that changed since the last report counts.
    fn relocate(&mut self, fresh: &[LiveSession]) -> bool {
        let mut moved = Vec::new();
        for l in fresh.iter().filter(|l| !l.directory.is_empty()) {
            let before = self.agents.live.sessions.iter().find(|o| o.id == l.id).map(|o| o.directory.as_str());
            if before == Some(l.directory.as_str()) {
                continue;
            }
            let checkouts = &self.settings.checkouts;
            if let Some(a) = self.agents.sessions.iter_mut().find(|a| a.id == l.id && std::path::Path::new(&a.directory) != std::path::Path::new(&l.directory)) {
                let (checkout, worktree) = placed(&l.directory, checkouts);
                a.directory = l.directory.clone();
                a.checkout = checkout;
                a.worktree = worktree;
                moved.push((a.id.clone(), a.directory.clone(), a.checkout.clone(), a.worktree));
            }
        }
        let any = !moved.is_empty();
        for (session, directory, checkout, worktree) in moved {
            self.send(crate::sync::Command::MoveAgent { session, directory, checkout, worktree });
        }
        any
    }
}

/// The checkout a session in `dir` is recorded under, and whether `dir` is a worktree: No checkout
/// for a session folder of Junction's own, else the checkout it's in (`opencode::checkout_of`).
fn placed(dir: &str, checkouts: &[crate::settings::Checkout]) -> (String, bool) {
    if crate::sources::session_folders::owns(dir) {
        return (crate::sources::session_folders::NAME.to_owned(), false);
    }
    crate::sources::opencode::checkout_of(dir, checkouts)
}

impl State {
    /// Junction's OpenCode sessions with their live state, as the board takes them. Master
    /// itself isn't one: it has its own button.
    pub fn board_sessions(&self) -> Vec<Session> {
        let mut all = Vec::new();
        if !self.settings.opencode {
            return all;
        }
        for a in self.agents.sessions.iter().filter(|a| !a.is_master()) {
            let Some(l) = self.agents.live.get(&a.id) else { continue };
            let at = if l.updated > 0 { l.updated / 1000 } else { a.created_at };
            all.push(Session {
                id: a.id.clone(),
                title: a.title.clone(),
                provider: OPENCODE.into(),
                project: a.checkout.clone(),
                worktree: a.worktree_name(),
                state: self.session_state(&a.id).unwrap_or(l.state),
                ticket_key: a.ticket().map(str::to_owned),
                last_activity: chrono::DateTime::from_timestamp(at, 0).map(|t| t.to_rfc3339()).unwrap_or_default(),
                run_secs: self.run_secs(&a.id),
                ports: self.serving(&a.id).to_vec(),
                by_master: a.by_master(),
                automation: a.owner == crate::model::Owner::Automation,
            });
        }
        all
    }

    pub(crate) fn stop_agent(&mut self, session: String) {
        self.live(LiveCommand::Stop(session));
    }

    /// Whether the session has a run going (or one waiting on me).
    pub(crate) fn agent_running(&self, id: &str) -> bool {
        self.agents.live.get(id).is_some_and(|l| matches!(l.state, SessionState::Running | SessionState::WaitingApproval | SessionState::WaitingInput))
    }

    /// Seconds the session's run has gone, while it runs (the chat header's "Running for 11m").
    pub(crate) fn run_secs(&self, id: &str) -> Option<i64> {
        let l = self.agents.live.get(id).filter(|l| l.state == SessionState::Running)?;
        Some((self.now - l.busy? / 1000).max(0))
    }

    /// Each running session's run time as shown, and how long until the first of them
    /// next moves: `poll` redraws then, not on the wall clock's minute.
    pub(crate) fn run_times(&self) -> (Vec<String>, Option<std::time::Duration>) {
        let secs: Vec<i64> = self.agents.live.sessions.iter().filter_map(|l| self.run_secs(&l.id)).collect();
        // Seconds tick under a minute; after that the minute turns.
        let next = secs.iter().map(|&t| std::time::Duration::from_secs(if t < 60 { 1 } else { (60 - t % 60) as u64 })).min();
        (secs.into_iter().map(crate::model::run_time).collect(), next)
    }
}

/// Status dot and label, then the model; or why there's no status.
pub(crate) fn status_line(s: &State, id: &str, k: &Kit) -> El {
    let c = &k.c;
    let live = &s.agents.live;
    match (live.get(id), &live.online) {
        (Some(l), _) => {
            let shown = s.session_state(id).unwrap_or(l.state);
            let state = crate::model::state_label(shown, s.run_secs(id));
            let label = row().gap(6.0).center_y().child(state_dot(shown, k)).child(text(state).font(k.ty.small.features("\"tnum\"")).color(session_color(shown, k)));
            let mut line = row().w_full().center_y().gap(8.0).child(label);
            if let Some(m) = &l.model {
                line = line.child(text(format!("{}/{}", m.provider, m.id)).font(k.ty.small).color(c.text_faint).truncate().grow(1.0).shrink().w(0.0));
            }
            line
        }
        (None, Some(Err(e))) => row().child(text(format!("OpenCode isn't connected: {e}")).font(k.ty.small).color(red(k)).wrap()),
        (None, _) => row().child(text("Connecting to OpenCode").font(k.ty.small).color(c.text_faint)),
    }
}

#[cfg(test)]
mod tests {

    fn key(k: rune::Key) -> rune::KeyEvent {
        rune::KeyEvent { key: k, mods: rune::Mods::default() }
    }

    #[test]
    fn a_run_time_reads_in_seconds_then_minutes_then_hours() {
        use crate::model::run_time;
        assert_eq!(run_time(0), "0s");
        assert_eq!(run_time(59), "59s", "seconds under a minute");
        assert_eq!(run_time(11 * 60 + 30), "11m");
        assert_eq!(run_time(3600 + 5 * 60), "1h 05m");
        use crate::model::{state_label, SessionState};
        assert_eq!(state_label(SessionState::Running, Some(4 * 60)), "Running for 4m");
        assert_eq!(state_label(SessionState::Running, None), "Running");
    }

    #[test]
    fn a_suggestion_shows_in_the_empty_box_for_its_own_run_only() {
        let mut s = crate::init();
        crate::scene_agent_suggestion(&mut s);
        let text = "Add a test that archived tags stay out of the bulk-apply menu, and one that restoring a tag brings it back";
        assert_eq!(s.prompt_suggestion(), Some(text));

        s.agents.live.composer = TextEdit::new("I");
        assert_eq!(s.prompt_suggestion(), None, "not over what I type");
        s.agents.live.composer = TextEdit::new("");

        s.agents.live.sessions[0].state = SessionState::Running;
        assert_eq!(s.prompt_suggestion(), None, "not while a run goes");
        s.agents.live.sessions[0].state = SessionState::Idle;
        s.agents.live.sessions[0].idle = Some(1);
        assert_eq!(s.prompt_suggestion(), None, "not for a later run");
        crate::scene_agent_suggestion(&mut s);

        s.settings.prompt_suggestions = false;
        assert_eq!(s.prompt_suggestion(), None, "not with the setting off");
    }

    #[test]
    fn tab_or_right_takes_the_suggestion_and_escape_dismisses_it() {
        let text = "Add a test that archived tags stay out of the bulk-apply menu, and one that restoring a tag brings it back";
        for k in [rune::Key::Tab, rune::Key::Right] {
            let mut s = crate::init();
            crate::scene_agent_suggestion(&mut s);
            assert!(s.suggestion_key(&key(k)));
            assert_eq!(s.agents.live.composer.text, text);
            assert_eq!(s.prompt_suggestion(), None);
            assert!(!s.suggestion_key(&key(rune::Key::Tab)), "with text in the box, Tab is Tab");
        }
        let mut s = crate::init();
        crate::scene_agent_suggestion(&mut s);
        let shift_tab = rune::KeyEvent { key: rune::Key::Tab, mods: rune::Mods { shift: true, ..Default::default() } };
        assert!(!s.suggestion_key(&shift_tab), "a chord is the editor's");
        assert!(s.suggestion_key(&key(rune::Key::Escape)));
        assert_eq!(s.prompt_suggestion(), None, "dismissed");
        assert!(s.agents.live.composer.text.is_empty());
        assert!(!s.suggestion_key(&key(rune::Key::Escape)), "nothing left to dismiss: Escape goes on");
    }

    use super::*;

    #[test]
    fn focus_is_the_open_chats_session() {
        let mut s = crate::init();
        crate::scene_agents(&mut s);
        s.sync_agent_focus();
        assert!(s.agents.live.focused.is_some(), "the ticket's detail opens on one of its sessions");
        s.open_chat("ses_2");
        assert_eq!(s.agents.live.focused.as_deref(), Some("ses_2"));
        s.open_chat("ses_1");
        assert_eq!(s.agents.live.focused.as_deref(), Some("ses_1"));
        s.close_chat();
        assert_eq!(s.agents.live.focused, None);
        assert_eq!(s.agents.live.chat.as_deref(), Some("ses_1"), "reopens where it was");
    }

    #[test]
    fn an_unsent_prompt_stays_with_its_session_across_switches() {
        let mut s = crate::init();
        crate::scene_agents(&mut s);
        s.open_chat("ses_2");
        s.agents.live.composer = TextEdit::new("Half a thought");
        s.open_chat("ses_1");
        assert_eq!(s.agents.live.composer.text, "", "the other session's box is its own");
        s.agents.live.composer = TextEdit::new("Another");
        s.open_chat("ses_2");
        assert_eq!(s.agents.live.composer.text, "Half a thought");
        s.close_chat();
        s.open_chat("ses_1");
        assert_eq!(s.agents.live.composer.text, "Another", "closing the chat keeps it too");
        s.agents.live.composer = TextEdit::new("");
        s.open_chat("ses_2");
        s.open_chat("ses_1");
        assert_eq!(s.agents.live.composer.text, "", "a cleared box stays cleared");
    }

    #[test]
    fn pressing_a_session_or_a_ticket_focuses_the_composer_and_the_arrows_dont() {
        let mut s = crate::init();
        crate::scene_agents(&mut s);
        s.open_chat("ses_2");
        assert!(s.agents.live.composer.focused, "a session's chat opens ready to type");
        s.close_chat();
        s.agents.live.composer.focused = false;
        s.press_ticket("LUM-268");
        assert!(s.agents.live.composer.focused, "so does a ticket's");
        s.agents.live.composer.focused = false;
        s.step_selection(1, 0);
        assert!(!s.agents.live.composer.focused, "the arrows keep walking the board");
        s.press_ticket("LUM-890");
        assert!(!s.agents.live.composer.focused, "a ticket without sessions has no composer to focus");
    }

    #[test]
    fn the_chat_is_the_selected_tickets_own() {
        let mut s = crate::init();
        crate::scene_agents(&mut s);
        s.open_chat("ses_2");
        s.select("LUM-268");
        s.select("LUM-268");
        assert_eq!(s.agents.live.focused.as_deref(), Some("ses_2"), "closing and reopening its detail keeps it");
        s.select("LUM-890");
        assert!(s.inspector.is_open() && s.pane_chat().is_none(), "a ticket without sessions has no chat");
        assert_eq!(s.agents.live.focused, None);
        s.select("LUM-268");
        assert_eq!(s.agents.live.focused.as_deref(), Some("ses_2"), "back on its ticket, it shows again");
    }

    #[test]
    fn a_record_takes_the_title_opencode_gives_its_session() {
        let mut s = crate::init();
        crate::scene_agents(&mut s);
        let live = |title: &str| LiveSession { id: "ses_2".into(), title: title.into(), directory: String::new(), state: SessionState::Idle, pending: vec![], model: None, agent: String::new(), updated: 0, idle: None, busy: None, revert: None };
        let title = |s: &crate::State| s.agents.sessions.iter().find(|a| a.id == "ses_2").map(|a| a.title.clone());
        let before = title(&s);
        s.got_live(LiveEvent::Sessions(vec![live("")]));
        assert_eq!(title(&s), before, "no title of its own yet");
        s.got_live(LiveEvent::Sessions(vec![live("Named by the model")]));
        assert_eq!(title(&s).as_deref(), Some("Named by the model"));
        // Renamed here: a report from before OpenCode took it doesn't undo it.
        s.agents.sessions.iter_mut().find(|a| a.id == "ses_2").unwrap().title = "Renamed here".into();
        s.got_live(LiveEvent::Sessions(vec![live("Named by the model")]));
        assert_eq!(title(&s).as_deref(), Some("Renamed here"));
    }

    #[test]
    fn a_record_follows_its_session_to_another_folder() {
        let mut s = crate::init();
        crate::scene_agents(&mut s);
        s.settings.checkouts = vec![crate::settings::Checkout { name: "lumen".into(), path: "/Users/sam/work/lumen".into() }];
        let folder = crate::sources::session_folders::root().join("tidy-notes").to_string_lossy().into_owned();
        let a = s.agents.sessions.iter_mut().find(|a| a.id == "ses_2").unwrap();
        (a.directory, a.checkout, a.worktree) = (folder.clone(), crate::sources::session_folders::NAME.into(), false);
        assert!(a.no_checkout());
        let live = |dir: &str| LiveSession { id: "ses_2".into(), title: String::new(), directory: dir.into(), state: SessionState::Idle, pending: vec![], model: None, agent: String::new(), updated: 0, idle: None, busy: None, revert: None };
        let record = |s: &crate::State| s.agents.sessions.iter().find(|a| a.id == "ses_2").map(|a| (a.directory.clone(), a.checkout.clone(), a.no_checkout())).unwrap();
        s.got_live(LiveEvent::Sessions(vec![live(&folder)]));
        assert_eq!(record(&s), (folder.clone(), crate::sources::session_folders::NAME.into(), true), "where it was recorded: nothing moves");
        s.got_live(LiveEvent::Sessions(vec![live("/Users/sam/work/lumen")]));
        assert_eq!(record(&s), ("/Users/sam/work/lumen".into(), "lumen".into(), false), "moved into a checkout, it's that checkout's");
        assert!(s.agents.live.folders.contains(&"/Users/sam/work/lumen".to_owned()), "its new folder gets the junction MCP");
        s.got_live(LiveEvent::Sessions(vec![live("")]));
        assert_eq!(record(&s).0, "/Users/sam/work/lumen", "an unread folder isn't a move");
    }

    #[test]
    fn a_finished_run_in_the_chat_is_marked_seen_once() {
        let mut s = crate::init();
        crate::scene_agents(&mut s);
        let finished = LiveSession { id: "ses_2".into(), title: String::new(), directory: String::new(), state: SessionState::Finished, pending: vec![], model: None, agent: String::new(), updated: 0, idle: Some(5), busy: None, revert: None };
        s.got_live(LiveEvent::Sessions(vec![finished.clone()]));
        assert_eq!(s.agents.live.viewed.get("ses_2"), None, "not until it's shown");
        s.open_chat("ses_2");
        assert_eq!(s.agents.live.viewed.get("ses_2"), Some(&5));
        let board: Vec<Session> = s.board_sessions().into_iter().filter(|x| x.provider == OPENCODE).collect();
        assert_eq!(board.len(), 1);
        assert_eq!(board[0].state, SessionState::Finished);
        assert_eq!(board[0].ticket_key.as_deref(), Some("LUM-268"));
    }

    #[test]
    fn a_session_marked_unread_shows_finished_until_its_chat_opens() {
        let mut s = crate::init();
        crate::scene_agents(&mut s);
        let at = |state, idle| LiveSession { id: "ses_2".into(), title: String::new(), directory: String::new(), state, pending: vec![], model: None, agent: String::new(), updated: 0, idle, busy: None, revert: None };
        s.got_live(LiveEvent::Sessions(vec![at(SessionState::Idle, Some(5))]));
        assert_eq!(s.session_state("ses_2"), Some(SessionState::Idle));
        s.set_marked_unread("ses_2", true);
        assert_eq!(s.session_state("ses_2"), Some(SessionState::Finished));
        assert_eq!(s.board_sessions().iter().find(|x| x.id == "ses_2").map(|x| x.state), Some(SessionState::Finished), "green on the board");
        // A run going shows as running; the mark waits underneath it.
        s.got_live(LiveEvent::Sessions(vec![at(SessionState::Running, None)]));
        assert_eq!(s.session_state("ses_2"), Some(SessionState::Running));
        s.got_live(LiveEvent::Sessions(vec![at(SessionState::Idle, Some(5))]));
        assert_eq!(s.session_state("ses_2"), Some(SessionState::Finished));
        s.open_chat("ses_2");
        assert!(s.agents.live.marked_unread.is_empty(), "opening it reads it");
        assert_eq!(s.session_state("ses_2"), Some(SessionState::Idle));

        // Mark as Read on an unseen run tells OpenCode it's been seen.
        s.close_chat();
        s.got_live(LiveEvent::Sessions(vec![at(SessionState::Finished, Some(9))]));
        s.mark_read("ses_2");
        assert_eq!(s.agents.live.viewed.get("ses_2"), Some(&9));
    }

    #[test]
    fn regenerate_title_asks_once_until_it_finishes() {
        let mut s = crate::init();
        crate::scene_agent_chat(&mut s);
        let id = s.agents.live.focused.clone().unwrap();
        s.generate_title(&id);
        assert!(s.agents.live.generating.contains(&id));
        s.generate_title(&id);
        assert_eq!(s.agents.live.generating.len(), 1, "a second press joins the first");
        s.apply(crate::sync::Event::TitleGenerated { session: id.clone(), result: Ok("Archived tags".into()) });
        assert!(s.agents.live.generating.is_empty());
        assert_eq!(s.toasts.current().map(|t| t.title.as_str()), Some("Title regenerated"));
    }
}
