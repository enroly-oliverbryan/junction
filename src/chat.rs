//! The chat pane: OpenCode Desktop's own session view (OpenCode Desktop's `session-view`), hosted
//! by Junction's `State`. Its timeline draws the focused session's transcript, its composer
//! sends replies, and its dock stands in for the composer while the session waits on an
//! approval or a question. The live thread supplies the transcript and the requests
//! (`agent_live`); the replies go back to it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use opencode_kit::client::{PathAttachment, Prompt};
use opencode_kit::model::{Attachment, Message, Pending, Transcript};
use rune::{Cx, El, Key, KeyEvent, TextEdit, Tx, col, el, row, text};
use session_view::composer::attachments as attach;
use rune_kit::{IconButton, IconButtonVariant, Kit, glyphs};
use session_view::composer::ComposerHost;
use session_view::dock::{Dock, DockHost};
use session_view::palette::{Pal, pal};
use session_view::TimelineHost;

/// An up arrow: the chat header's Push.
static PUSH: rune::Icon = rune::Icon {
    name: "junction-push",
    view: 16.0,
    body: r#"<path d="M8 13V3M3.5 7.5L8 3L12.5 7.5" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// A chain link broken in two: Disconnect, in the chat's header and on the widget's sessions.
pub(crate) static UNLINK: rune::Icon = rune::Icon {
    name: "junction-unlink",
    view: 16.0,
    body: r#"<path d="M7.4 4.6L8.4 3.6C9.5 2.5 11.3 2.5 12.4 3.6C13.5 4.7 13.5 6.5 12.4 7.6L11.4 8.6M4.6 7.4L3.6 8.4C2.5 9.5 2.5 11.3 3.6 12.4C4.7 13.5 6.5 13.5 7.6 12.4L8.6 11.4M2.5 5.5H4M5.5 2.5V4M13.5 10.5H12M10.5 13.5V12" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// What a path in inline code links to (`session-view` builds these from `code_links`).
const CODE_LINK: &str = "opencode-code-path:";

use crate::State;
use crate::agent::DisconnectFrom;
use crate::sources::opencode_live::LiveCommand;
use crate::view::red;

/// The session view's palette for Junction's kit (after `sync_theme`).
pub fn palette(k: &Kit) -> std::sync::Arc<Pal> {
    pal(k.dark)
}

/// The OpenCode theme Junction's look registers as.
const THEME_ID: &str = "junction";

/// Paints the session view in Junction's look, registered as an OpenCode theme laid over
/// OpenCode's own: Dark with Junction's darker grounds (`dark_tokens`), and either with the
/// accent picked (`accent_tokens`), and the send button in the accent. Cheap to call every frame: it re-registers only when the look
/// changes.
pub fn sync_theme(look: &crate::theme::Look, k: &Kit) {
    use crate::theme::Look;
    use std::sync::Mutex;
    static LAST: Mutex<Option<Look>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if last.as_ref() != Some(look) {
        let mut accent = if look.accent().is_some() { accent_tokens(k) } else { Default::default() };
        // The composer's send button (and the dock's submit) in Junction's accent, picked or not.
        accent.insert("background-bg-icon-button-contrast".into(), serde_json::Value::String(k.c.bg_accent.hex()));
        let mut dark = dark_tokens();
        dark.extend(accent.clone());
        session_view::themes::register(THEME_ID, "Junction", [accent, dark]);
        *last = Some(look.clone());
    }
    drop(last);
    // Per thread in `opencode-ui`: set on the thread that draws, every time.
    session_view::themes::set_active(THEME_ID);
}

/// OpenCode's dark grounds (deep #080808, base #161616, layers #242424 and #2e2e2e) moved onto
/// Junction's Dark shades, so the chat sits in the pane as the board does. The higher layers and
/// everything else stay OpenCode's.
fn dark_tokens() -> serde_json::Map<String, serde_json::Value> {
    use crate::theme::{dark_panel, dark_window};
    let lift = |l: f32| rune::oklch(l, 0.0, 0.0);
    [
        ("background-bg-deep", dark_window()),
        ("background-bg-base", dark_panel()),
        ("background-bg-layer-01", lift(0.215)),
        ("background-bg-layer-02", lift(0.25)),
    ]
    .into_iter()
    .map(|(name, color)| (name.to_owned(), serde_json::Value::String(color.hex())))
    .collect()
}

/// OpenCode's accent tokens from Junction's kit, for an accent picked in Settings.
fn accent_tokens(k: &Kit) -> serde_json::Map<String, serde_json::Value> {
    let c = &k.c;
    [
        ("background-bg-accent", c.bg_accent),
        ("text-text-accent", c.text_accent),
        ("text-text-accent-hover", c.text_accent),
        ("icon-icon-accent", c.icon_accent),
        ("icon-icon-accent-hover", c.icon_accent),
        ("icon-interactive-base", c.icon_accent),
        ("border-border-focus", c.border_focus),
    ]
    .into_iter()
    .map(|(name, color)| (name.to_owned(), serde_json::Value::String(color.hex())))
    .collect()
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
    /// The session the timeline shows: the focused one, or a subagent opened in its place.
    fn active_session_id(&self) -> Option<&str> {
        self.agents.live.shown()
    }
    fn transcript(&self, session: &str) -> Option<&Transcript> {
        self.agents.live.transcript_of(session)
    }
    /// A steered prompt waiting in the inbox shows Pending at the timeline's end (`queue.rs`).
    fn inbox_for(&self, session: &str) -> Option<&opencode_kit::model::Inbox> {
        opencode_feature_inbox::queue::inbox_for(self, session)
    }
    fn pending_steer_label(&self, item: &opencode_kit::model::InboxItem) -> String {
        opencode_feature_inbox::queue::pending_label(item)
    }
    /// The live thread reads the newest page of a transcript; older pages come as the timeline
    /// nears its top (`State::load_older`).
    fn more_above(&self, session: &str) -> bool {
        self.agents.live.more_above.as_deref() == Some(session)
    }
    fn loading_older(&self, session: &str) -> bool {
        self.agents.live.loading_older.as_deref() == Some(session)
    }
    fn on_timeline_near_top(&mut self, session: &str, near_top: bool) -> bool {
        let live = &mut self.agents.live;
        let was = live.near_top.as_deref() == Some(session);
        if near_top == was {
            return false;
        }
        live.near_top = near_top.then(|| session.to_owned());
        let loading = live.loading_older.is_some();
        self.load_older();
        loading != self.agents.live.loading_older.is_some()
    }
    /// A recorded session's folder, else a subagent's.
    fn session_directory(&self, session: &str) -> Option<&str> {
        let recorded = self.agents.sessions.iter().find(|a| a.id == session).map(|a| a.directory.as_str());
        recorded.or_else(|| self.agents.live.info(session).map(|i| i.directory.as_str()).filter(|d| !d.is_empty()))
    }
    fn session_title(&self, session: &str) -> Option<String> {
        let recorded = self.agents.sessions.iter().find(|a| a.id == session).map(|a| a.title.clone());
        recorded.or_else(|| self.agents.live.info(session).map(|i| i.title.to_string()))
    }
    fn is_session_live(&self, session: &str) -> bool {
        self.agent_running(session) || self.agents.live.running.contains(session)
    }
    /// A subagent's row in the timeline opens its session in the chat (`subagents.rs`).
    fn can_open_subagent(&self) -> bool {
        true
    }
    fn resolve_subagent<'a>(&'a self, parent: &str, target: session_view::activity::events::SubagentTarget<'a>) -> Option<&'a str> {
        opencode_feature_subagents::resolve_target(self, parent, target)
    }
    fn open_subagent(&mut self, parent: &str, child: &str, title: &str, agent: &str, tx: &mut Tx) {
        opencode_feature_subagents::open_child(self, parent, child, title, agent, tx);
    }
    /// A subagent's row says so while it, or one below it, waits on me.
    fn subagent_waiting(&self, child: &str) -> bool {
        crate::subagents::waiting(self, child)
    }
    /// A web or mail link opens in the browser; a file link (a path, maybe with `:line`, or a
    /// path in inline code the reply named) opens in the editor Settings picked, read against
    /// the session's checkout or worktree.
    fn open_link(&mut self, url: &str, tx: &mut Tx) {
        if ["http://", "https://", "mailto:"].iter().any(|p| url.starts_with(p)) {
            let _ = tx.open_url(url);
            return;
        }
        let url = url.strip_prefix(CODE_LINK).unwrap_or(url);
        let dir = self.agents.live.focused.as_deref().and_then(|id| self.session_directory(id)).map(Path::new);
        match crate::editor::target(url, dir) {
            Some(t) => crate::editor::open(&t, self.settings.editor.as_deref()),
            None => self.chat_error(format!("Can't open {url}")),
        }
    }
    fn wrap_code_blocks(&self) -> bool {
        self.settings.wrap_code
    }
    fn code_wrap_overrides(&self) -> Option<&HashMap<String, bool>> {
        Some(&self.agents.live.code_wrap)
    }
    fn set_code_wrap_override(&mut self, key: String, wrap: Option<bool>) {
        match wrap {
            Some(on) => self.agents.live.code_wrap.insert(key, on),
            None => self.agents.live.code_wrap.remove(&key),
        };
    }
    /// Inline code in a finished reply that names a file in the session's folder: those draw as
    /// links (OpenCode Desktop's file paths in code). Cached per reply, so it reads the disk once.
    fn code_links(&self, session: &str, body: &str, live: bool) -> Option<crate::agent_live::CodeLinks> {
        if live {
            return None;
        }
        let dir = self.session_directory(session)?;
        let key = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (dir, body).hash(&mut h);
            h.finish()
        };
        let mut cache = self.agents.live.code_links.borrow_mut();
        let found = cache.entry(key).or_insert_with(|| std::rc::Rc::new(file_spans(body, Path::new(dir)))).clone();
        (!found.is_empty()).then_some(found)
    }

    /// Settings › Chat's media switch: galleries for the images, video and audio a reply names in
    /// inline code or a tool call (`generate_video`, ...) saved.
    fn transcript_media(&self) -> bool {
        self.settings.transcript_media
    }
    /// The file each video or audio clip a gallery names is, of its candidates (its folder hint,
    /// then the path read against the session's folder), as the tile shows it. A tile shows only
    /// once its file is found, so a path a reply merely announces shows nothing.
    fn reply_media_sources(&self, session: &str, files: &[(&str, Option<&str>)], lookup: bool) -> Vec<Option<String>> {
        let dir = self.session_directory(session);
        files.iter().map(|&(path, folder)| media_file(self, dir, path, folder, lookup)).collect()
    }
    /// A gallery lays its tiles out at a fixed width, where prose wraps to the pane: the chat's
    /// width less its margins, as in Desktop.
    fn reply_media_width(&self) -> f32 {
        self.content_width().min((self.chat_pane_width() - 52.0).max(1.0))
    }
    /// A clip's expand button, or a double press on it: the clip over the whole window (`fullscreen.rs`).
    fn fullscreen_reply_video(&mut self, name: &str, clip: std::rc::Rc<dyn AsRef<rune::Player>>, tx: &mut Tx) {
        crate::fullscreen::open(self, name, clip, tx);
    }
    /// Play on a clip: the file found for it, played from disk.
    fn load_reply_media(
        &mut self,
        _kind: session_view::media::ClipKind,
        key: &session_view::media::ClipKey,
        _token: u64,
        path: &str,
        folder: Option<&str>,
        lookup: bool,
        _tx: &mut Tx,
    ) -> session_view::media::ReplyMediaLoad {
        let dir = self.session_directory(&key.0).map(str::to_owned);
        // Looked up again: the file may have gone since the tile showed.
        self.agents.live.media_files.borrow_mut().clear();
        match media_file(self, dir.as_deref(), path, folder, lookup) {
            Some(found) => session_view::media::ReplyMediaLoad::Ready(found),
            None => {
                self.chat_error(format!("Can't find {path}"));
                session_view::media::ReplyMediaLoad::Failed
            }
        }
    }

    // `session_view::delegate_view_state!`, which takes a field of `self` and not a path.
    fn find_row_version(&self, row_key: &str) -> u64 {
        self.agents.live.find.row_version(row_key)
    }
    fn find_text_highlights(&self, p: &Pal, row_key: &str) -> Vec<rune::TextHighlight> {
        self.agents.live.find.text_highlights(p, row_key)
    }
    fn find_markdown_highlights(&self, p: &Pal, row_key: &str) -> Vec<(&[std::ops::Range<usize>], rune_kit::Highlight)> {
        self.agents.live.find.markdown_highlights(p, row_key)
    }
    fn find_row_hits(&self, row_key: &str) -> Option<(&[Vec<std::ops::Range<usize>>], Option<usize>)> {
        self.agents.live.find.row_hits(row_key)
    }
    fn expanded(&self) -> &session_view::disclosure::Disclosures {
        &self.agents.live.view.expanded
    }
    fn expanded_mut(&mut self) -> &mut session_view::disclosure::Disclosures {
        &mut self.agents.live.view.expanded
    }
    fn copied_state(&self) -> &session_view::copied::Copied {
        &self.agents.live.view.copied
    }
    /// session-view asks for this mutably only to show a copy button's tick (a press copied) or,
    /// from `session_view::poll`, to drop expired ticks: outside that poll it's a copy.
    fn copied_state_mut(&mut self) -> &mut session_view::copied::Copied {
        if !self.agents.live.view_polling {
            self.sound(crate::sounds::Sound::Copy);
        }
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
    /// A staged revert hides its prompt and what followed (`history.rs`).
    fn session_revert(&self, session: &str) -> Option<&str> {
        crate::history::session_revert(self, session)
    }
    /// Each prompt's hover footer: Fork from here, Undo or Revert to here after Copy; the rest is
    /// its right-click menu (`context_menu`). None on a subagent's page: its prompt is its parent's call.
    fn user_actions(&self, p: &Pal, session: &str, id: &str) -> Option<El> {
        if self.agents.live.child.is_some() {
            return None;
        }
        crate::history::user_actions(self, p, session, id)
    }
    fn user_actions_version(&self, session: &str, id: &str) -> u64 {
        if self.agents.live.child.is_some() {
            return 0;
        }
        crate::history::user_actions_version(self, session, id)
    }
    /// A right-click on a message: its menu (`history::message_menu`); on an image, the image's.
    fn context_menu(&mut self, at: session_view::images::menu::MenuAt, press: rune::PointerPress, tx: &mut Tx) {
        if at.image.is_none()
            && self.agents.live.child.is_none()
            && let (Some(sid), Some(mid)) = (at.session.as_deref(), at.message.as_deref())
            && crate::history::message_menu(self, sid, mid, press, tx)
        {
            return;
        }
        session_view::images::menu::open_default(self, at, press, tx);
    }
    fn user_menu_open_on(&self, id: &str) -> bool {
        crate::history::user_menu_open_on(self, id)
    }
    /// A `suggest_commit` call's row: Commit, while its suggestion is pending (`commits.rs`); a
    /// `suggest_pr` call's: Open pull request (`pr_suggest.rs`).
    fn tool_row_action(&self, _p: &Pal, session: &str, call: &session_view::tools::Call) -> Option<El> {
        crate::commits::row_action(self, session, call).or_else(|| crate::pr_suggest::row_action(self, session, call))
    }
    fn tool_row_action_version(&self, _id: &str) -> u64 {
        crate::commits::row_action_version(self) ^ crate::pr_suggest::row_action_version(self).rotate_left(1)
    }
    /// The emoji agents reacted to the prompt with (`reactions.rs`).
    fn user_status(&self, p: &Pal, id: &str) -> Option<El> {
        crate::reactions::view(self, p, id)
    }
    fn user_status_version(&self, id: &str) -> u64 {
        crate::reactions::version(self, id)
    }
    /// A settled selection offers its Quote button (`quotes.rs`).
    fn on_timeline_selection_change(s: &mut Self, change: &rune::SelectionChange, tx: &mut Tx) {
        opencode_feature_annotations::quote::selection_changed(s, change, tx);
    }
}

impl ComposerHost for State {
    fn composer_edit(&self) -> &TextEdit {
        &self.agents.live.composer
    }
    fn composer_edit_mut(&mut self) -> &mut TextEdit {
        &mut self.agents.live.composer
    }
    fn composer_ghost_text(&self) -> Option<(&str, &str)> {
        self.prompt_suggestion().map(|t| (t, "suggestion"))
    }
    /// The open `@` or `/` menu takes its keys first, then the suggested next prompt.
    fn composer_on_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        // An open running list shuts before Escape does anything else (stopping the run).
        if crate::subagents::escape(self, ev, tx) {
            return true;
        }
        // An open queued prompt's edit, ⌘↑ and ⌘Enter (`queue.rs`).
        if crate::queue::key(self, ev, tx) {
            return true;
        }
        if ev.key == Key::Escape && crate::chat_features::escape(self, tx) {
            return true;
        }
        if crate::chat_features::key(self, ev, tx) {
            return true;
        }
        // The pickers' shortcuts: ⌘' opens the model's list, ⇧⌘D cycles the effort.
        // ↑ and ↓ then recall sent prompts.
        self.menus_key(ev, tx) || self.suggestion_key(ev) || crate::pickers::key(self, ev, tx) || self.history_key(ev, tx)
    }
    /// The attach button, then the model and effort pickers (`pickers.rs`).
    fn composer_toolbar_items(&self, p: &Pal, _scope: &str, _queues: bool) -> Vec<El> {
        crate::pickers::toolbar(self, p)
    }
    /// The default effort shows while the pointer is over the composer.
    fn composer_set_hovered(&mut self, hovered: bool) {
        self.agents.live.pickers.composer_hovered = hovered;
    }
    fn composer_on_change(&mut self, tx: &mut Tx) {
        // Typing leaves the timeline's selection, and its Quote button, behind.
        opencode_feature_annotations::quote::typed(self, tx);
        self.menus_input(tx);
    }
    fn composer_active_option(&self) -> Option<String> {
        self.menus_active_option()
    }
    fn composer_busy(&self) -> bool {
        self.agents.live.focused.as_deref().is_some_and(|id| self.agent_running(id))
    }
    /// A reply goes to the session now: while it runs, the server steers the run with it.
    /// Attached files go with it: inline ones in the prompt, by-path ones as `Attached file:`
    /// lines the server reads, as OpenCode Desktop sends them. So do the quotes waiting in it:
    /// as lines in the text and as the prompt's comments, which its bubble shows (`quotes.rs`).
    /// A queued prompt open for an edit goes back as edited instead (`queue.rs`).
    fn composer_send(&mut self, tx: &mut Tx) {
        if !self.confirm_queue_edit(false, tx) {
            self.send_prompt(None, tx);
        }
    }
    fn composer_editing(&self) -> bool {
        opencode_feature_inbox::queue::editing(self).is_some()
    }
    fn composer_has_extra_payload(&self) -> bool {
        !self.agents.live.files.is_empty() || !self.agents.live.paths.is_empty() || self.agents.live.quotes.any()
    }
    fn composer_quote_chips(&self, p: &Pal) -> Vec<El> {
        crate::quotes::chips(self, p)
    }
    fn composer_attachments(&self) -> &[Attachment] {
        &self.agents.live.files
    }
    fn composer_remove_attachment(&mut self, identity: &str) {
        self.agents.live.files.retain(|f| session_view::images::identity(f) != identity);
    }
    fn composer_paste_attachment(&mut self, a: Attachment) -> bool {
        attach::push_unique(&mut self.agents.live.files, a);
        true
    }
    fn composer_paste_files(&mut self, files: &[PathBuf]) -> bool {
        for path in files {
            self.attach_path(path, AttachTo::Chat);
        }
        true
    }
    /// "+": a file dialog, its picks attached.
    fn composer_pick_attachment(&mut self, tx: &mut Tx) {
        pick_attachments(tx, AttachTo::Chat);
    }
    fn composer_path_attachments(&self) -> &[PathAttachment] {
        &self.agents.live.paths
    }
    fn composer_remove_path_attachment(&mut self, path: &str) {
        self.agents.live.paths.retain(|p| p.path != path);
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

impl State {
    /// A reply goes to the session now: while it runs, the server steers the run with it, or,
    /// with `delivery` Queue (⌘Enter), it waits in the queue strip until the run ends (`queue.rs`).
    /// Attached files go with it: inline ones in the prompt, by-path ones as `Attached file:`
    /// lines the server reads, as OpenCode Desktop sends them. So do the quotes waiting in it:
    /// as lines in the text and as the prompt's comments, which its bubble shows (`quotes.rs`).
    pub(crate) fn send_prompt(&mut self, delivery: Option<opencode_kit::model::Delivery>, tx: &mut Tx) {
        let queued = delivery == Some(opencode_kit::model::Delivery::Queue);
        // The draft's `@` pills go as the prompt's agents, skills and files; a `/command` draft
        // as the command and its arguments (`composer.rs`).
        let (wire, command) = self.menus_wire();
        self.close_menus(tx);
        // Junction's own commands (`/compact`) run here and send nothing.
        if opencode_feature_composer_input::slash::run_slash(self, &wire.text, tx) {
            return;
        }
        // A model or effort picked for the session goes with it, switching the session first.
        let (agent, model) = session_view::pickers::PickerHost::picked_choice(self);
        // A staged revert is committed by the send: the messages it hid go first (`history.rs`).
        // A command takes no quotes either: they wait for the next prompt.
        let quotes = if command.is_none() { self.agents.live.quotes.quotes() } else { Vec::new() };
        let live = &self.agents.live;
        let empty = wire.text.is_empty() && live.files.is_empty() && live.paths.is_empty() && quotes.is_empty();
        let sending = live.focused.clone().filter(|_| !empty);
        let from_revert = sending.is_some_and(|session| crate::history::commit_revert(self, &session));
        let live = &mut self.agents.live;
        let text = wire.display.trim().to_owned();
        let Some(session) = live.focused.clone() else { return };
        if empty {
            return;
        }
        if command.is_none() {
            live.quotes.take();
        }
        let files = std::mem::take(&mut live.files);
        // A command takes no path attachments: they wait for the next prompt.
        let paths = if command.is_none() { std::mem::take(&mut live.paths) } else { Vec::new() };
        // Its bubble shows now, under the id the server's copy will carry (the live thread
        // echoes it into its own copy too, so its next snapshot keeps it), with its files.
        let id = opencode_kit::client::message_id();
        if !files.is_empty() {
            opencode_kit::model::set_user_files(&id, files.clone());
        }
        if !paths.is_empty() {
            opencode_kit::mention::set_user_path_attachments(&id, paths.clone());
        }
        if !quotes.is_empty() {
            opencode_kit::quote::set_user_comments(&id, quotes.clone());
        }
        opencode_feature_mentions::echo_wire_mentions(&id, wire.marks.clone());
        // A session started with nothing typed gets Junction's briefing with its first prompt.
        let first = live.transcript().is_some_and(|t| t.session == session && t.messages.is_empty());
        let dir = std::path::PathBuf::from(self.session_directory(&session).unwrap_or_default());
        let live = &mut self.agents.live;
        // A queued one shows in the strip until it's delivered, a steer as its bubble.
        if queued {
            crate::queue::queued(self, &session, &id, &text, files.clone());
        } else if let Some(t) = live.transcript_mut().filter(|t| t.session == session) {
            t.messages.push(Message::User { id: id.clone(), text: text.as_str().into() });
            live.transcript_version += 1;
        }
        let live = &mut self.agents.live;
        // The suggestion was for the run this reply follows.
        live.suggestions.remove(&session);
        // ↑ in the empty composer recalls it.
        if !live.composer.text.trim().is_empty() {
            live.menus.prompts.add(session_view::composer::history::Entry::of(&live.composer), false);
        }
        live.unsent = Some(crate::agent_live::Unsent {
            id: id.clone(),
            text: live.composer.text.clone(),
            files: files.clone(),
            paths: paths.clone(),
            comments: quotes.clone(),
        });
        let focused = live.composer.focused;
        live.composer = TextEdit::new("");
        live.composer.focused = focused;
        let briefing = first.then_some(dir);
        let body = match &command {
            Some((_, args)) => args.clone(),
            None => opencode_kit::quote::model_text(&attach::path_lines(&wire.text, &paths), &quotes),
        };
        let prompt = Prompt {
            id: Some(id.clone()),
            text: body,
            display_text: Some(text.clone()),
            files: wire.files.into_iter().chain(attach::inputs(&files)).collect(),
            agents: wire.agents,
            skills: wire.skills,
            attachments: paths,
            command: command.map(|(name, _)| name),
            comments: quotes,
            agent,
            model,
            delivery,
            ..Prompt::default()
        };
        // The review's line comments it took leave the diff (`review/`).
        crate::review::sent(self, &session, &prompt.comments);
        if !queued {
            session_view::composer::land(self, &session, &id, "prompt", tx);
        }
        self.sound(crate::sounds::Sound::Sent);
        self.reset_pr_wakes(&session);
        self.master_prompted(&session, crate::master::wake::Prompter::User);
        self.live(LiveCommand::Send { session, text, prompt: Box::new(prompt), from_revert, briefing });
        tx.instant();
    }
}

/// An automation trigger in words: "Once, <date>", "Every 5 minutes", a cron line, or an event.
pub(crate) fn automation_schedule(trigger: &opencode_kit::model::AutomationTrigger) -> String {
    use opencode_kit::model::AutomationTrigger as T;
    let zoned = |what: &str, tz: &Option<String>| match tz.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        Some(tz) => format!("{what} {tz}"),
        None => what.to_owned(),
    };
    match trigger {
        T::At { at, tz } => format!("Once, {}", zoned(at, tz)),
        T::Every { every, .. } => format!("Every {}", every.strip_prefix("1 ").unwrap_or(every)),
        T::Cron { cron, tz } => zoned(cron, tz),
        T::Event { server, event, .. } => format!("{event} from {server}"),
    }
}

impl DockHost for State {
    fn dock(&self) -> &Dock {
        &self.agents.live.dock
    }
    fn dock_mut(&mut self) -> &mut Dock {
        &mut self.agents.live.dock
    }
    /// The live thread already gathers a session's subagents' requests onto it; a subagent's
    /// page takes its own and those below it (`subagents::pending`).
    fn dock_pending(&self, id: &str) -> Vec<Pending> {
        crate::subagents::pending(self, id)
    }
    /// A permission auto-accept answers shows no card.
    fn dock_auto_accept(&self, session: &str) -> bool {
        self.auto_accepts(session)
    }
    fn dock_parent(&self, _id: &str) -> Option<String> {
        None
    }
    /// The approval's split button: Allow always, its arrow offering Allow once, as Desktop's.
    fn dock_permission_menu(&self, id: &str, trigger: El) -> El {
        use opencode_ui::popup::{Align, Item, Menu, MenuButton};
        const KEY: &str = "perm-options";
        let id = id.to_owned();
        trigger.key(KEY).expanded(opencode_ui::popup::PopupHost::popup(self).open_at(KEY)).menu_button(KEY, move |s: &mut State, tx: &mut Tx| {
            let menu = Menu::new("Permission options").item(Item::new("once", "Allow once")).above().align(Align::End).gap(6.0);
            let id = id.clone();
            opencode_ui::popup::open(s, menu, KEY, tx, move |s: &mut State, picked, tx| {
                if let Some(decision) = picked
                    && s.agents.live.request(&id).is_some()
                {
                    session_view::dock::permission::decide(s, &id, decision, tx);
                }
            });
        })
    }
    /// What an automation's permission says of when it runs, as Desktop's pending trigger label.
    fn dock_automation_schedule(&self, trigger: &opencode_kit::model::AutomationTrigger) -> String {
        automation_schedule(trigger)
    }
    fn dock_reply_permission(&mut self, id: &str, decision: &str) {
        let Some(session) = self.agents.live.request(id).map(|p| p.session().to_owned()) else { return };
        self.agents.live.answered.insert(id.to_owned());
        self.sound(if decision == "reject" { crate::sounds::Sound::Deny } else { crate::sounds::Sound::Approve });
        self.live(LiveCommand::Reply { session, request: id.to_owned(), decision: decision.to_owned() });
    }
    fn dock_submit_form(&mut self, id: &str) {
        let Some(Pending::Form { session, fields, .. }) = self.agents.live.request(id).cloned() else { return };
        let Some(answer) = self.agents.live.dock.answer(id, &fields) else { return };
        self.agents.live.answered.insert(id.to_owned());
        self.sound(crate::sounds::Sound::Approve);
        self.live(LiveCommand::Answer { session, form: id.to_owned(), answer });
    }
    fn dock_dismiss_form(&mut self, id: &str) {
        let Some(session) = self.agents.live.request(id).map(|p| p.session().to_owned()) else { return };
        self.agents.live.answered.insert(id.to_owned());
        self.sound(crate::sounds::Sound::Deny);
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

/// Where an attached file goes: the chat's composer, or the Start agent dialog's first prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttachTo {
    Chat,
    Start,
}

impl State {
    /// Attaches a file as OpenCode Desktop does: inline when the model reads it natively and it
    /// fits (images, PDFs, up to 20 MB), else by path for the server to read (it's this Mac's).
    pub(crate) fn attach_path(&mut self, path: &Path, to: AttachTo) {
        let name = attach::name_of(path);
        match std::fs::metadata(path) {
            // Read on the worker (up to 20 MB): `Event::Attached` brings it back.
            Ok(m) if m.is_file() && attach::native_mime(path).is_some() && m.len() as usize <= attach::MAX_BYTES => {
                if self.has_worker() {
                    self.send(crate::sync::Command::ReadAttachment(path.to_path_buf(), to));
                } else {
                    let read = attach::from_path(path);
                    self.attached(to, read);
                }
            }
            Ok(m) if m.is_file() => {
                let mime = match attach::head(path) {
                    Ok(h) => attach::mime_for(path, &h).to_owned(),
                    Err(e) => return self.attach_error(to, e),
                };
                let path = path.to_string_lossy().into_owned();
                if let Some((_, paths)) = self.attachments_mut(to)
                    && !paths.iter().any(|p| p.path == path)
                {
                    paths.push(PathAttachment { name, mime, path, mentions: Vec::new() });
                }
            }
            Ok(_) => self.attach_error(to, format!("{name} is a folder")),
            Err(e) => self.attach_error(to, format!("{name}: {e}")),
        }
    }

    /// Files pasted or dropped: Finder's files, else an image on the clipboard as a PNG.
    pub(crate) fn paste_attachments(&mut self, content: &rune::ClipboardContent, to: AttachTo) -> bool {
        if !content.files().is_empty() {
            for path in content.files() {
                self.attach_path(path, to);
            }
            return true;
        }
        let Some(img) = content.image() else { return false };
        let Some((files, _)) = self.attachments_mut(to) else { return false };
        let a = Attachment { mime: "image/png".into(), name: format!("pasted-image-{}.png", files.len() + 1), bytes: img.png().into(), media: None };
        attach::push_unique(files, a);
        true
    }

    /// A file read for `to` (`attach_path`), or why it couldn't be.
    pub fn attached(&mut self, to: AttachTo, read: Result<Attachment, String>) {
        match read {
            Ok(a) => {
                if let Some((files, _)) = self.attachments_mut(to) {
                    attach::push_unique(files, a);
                }
            }
            Err(e) => self.attach_error(to, e),
        }
    }

    /// `to`'s inline and by-path files; None when the dialog has closed meanwhile.
    fn attachments_mut(&mut self, to: AttachTo) -> Option<(&mut Vec<Attachment>, &mut Vec<PathAttachment>)> {
        match to {
            AttachTo::Chat => Some((&mut self.agents.live.files, &mut self.agents.live.paths)),
            AttachTo::Start => self.agents.dialog.as_mut().map(|d| (&mut d.files, &mut d.paths)),
        }
    }

    fn attach_error(&mut self, to: AttachTo, error: String) {
        match to {
            AttachTo::Chat => self.chat_error(error),
            AttachTo::Start => {
                if let Some(d) = &mut self.agents.dialog {
                    d.attach_error = Some(error);
                }
            }
        }
    }

    /// A failure in the chat, as a toast naming its session.
    pub(crate) fn chat_error(&mut self, error: String) {
        match self.agents.live.focused.clone() {
            Some(session) => self.session_error(&session, error),
            None => self.toast_fail(error, ""),
        }
    }
}

/// A file dialog whose picks are attached to `to`.
pub(crate) fn pick_attachments(tx: &mut Tx, to: AttachTo) {
    let options = rune::FileDialogOptions { title: "Attach files".into(), ..Default::default() };
    tx.open_files(options, move |s: &mut State, picked, _| match picked {
        Ok(Some(paths)) => {
            for path in paths {
                s.attach_path(&path, to);
            }
        }
        Ok(None) => {}
        Err(e) => s.attach_error(to, e.0),
    });
}

/// Inline code spans in `body` that name a file under `dir` (a path, maybe with `:line`).
/// The first of `path`'s candidates (session-view's `candidate_paths`: the folder hint, then the
/// path, `~` and project-relative forms when `lookup`) that is a file, absolute. Each is looked up
/// once (`AgentLive::media_files`).
fn media_file(s: &State, dir: Option<&str>, path: &str, folder: Option<&str>, lookup: bool) -> Option<String> {
    let mut seen = s.agents.live.media_files.borrow_mut();
    session_view::media::parse::candidate_paths(dir, path, folder, lookup).into_iter().find_map(|cand| {
        let abs = match dir {
            Some(d) => opencode_kit::path::absolute(d, &cand),
            None if Path::new(&cand).is_absolute() => cand,
            None => return None,
        };
        let there = *seen.entry(abs.clone()).or_insert_with(|| Path::new(&abs).is_file());
        there.then_some(abs)
    })
}

fn file_spans(body: &str, dir: &Path) -> HashMap<String, Option<String>> {
    let mut found = HashMap::new();
    let mut in_fence = false;
    for line in body.lines() {
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let mut parts = line.split('`');
        parts.next();
        while let (Some(code), Some(_)) = (parts.next(), parts.next()) {
            let looks_like_path = !code.is_empty() && !code.contains(char::is_whitespace) && (code.contains('/') || code.contains('.'));
            if looks_like_path && crate::editor::target(code, Some(dir)).is_some() {
                found.insert(code.to_owned(), None);
            }
        }
    }
    found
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
        changed |= s.poll_menus(tx);
        changed |= crate::chat_features::poll(s, now, tx);
        changed |= crate::history::poll(s, tx);
        changed |= crate::queue::poll(s, tx);
        changed |= crate::subagents::poll(s, tx);
        changed |= crate::fullscreen::poll(s, tx);
        changed |= opencode_feature_annotations::quote::poll(s, now, tx);
        changed |= crate::dropzone::poll(s, tx);
        s.agents.live.view_polling = true;
        changed |= session_view::poll(s, now, tx);
        s.agents.live.view_polling = false;
        changed |= crate::pickers::poll(s, now, tx);
    }
    // The prompts' menus and Settings' editor picker (open with no chat) share one popup.
    opencode_ui::popup::poll(s, tx);
    changed
}

/// Escape closes an open diagram or image first, as in OpenCode; then Find's keys.
pub fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.key != Key::Escape && crate::chat_features::key(s, ev, tx) {
        return true;
    }
    if ev.key == Key::Escape && s.agents.live.view.diagram.is_open() {
        session_view::diagram::close(s, tx);
        return true;
    }
    // The Quote button hides for its selection, as does the review's Comment button.
    if crate::quotes::escape(s, ev, tx) || crate::review::escape(s, ev, tx) {
        return true;
    }
    // The running list shuts, then a subagent's page goes back to its parent's.
    crate::subagents::escape(s, ev, tx)
}

/// The session view's overlays (full-size images, diagrams, a tool's details).
pub fn overlays(s: &State, k: &Kit, cx: &mut Cx<State>) -> Vec<El> {
    if s.agents.live.focused.is_none() {
        return Vec::new();
    }
    let p = palette(k);
    let mut layer = session_view::overlays(s, &p, cx);
    layer.extend(crate::composer::overlays(s, &p, cx));
    layer.extend(crate::chat_features::overlays(s, &p));
    layer.extend(crate::subagents::overlays(s, &p));
    layer.extend(crate::history::overlays(s, &p, cx));
    layer.extend(crate::pickers::overlays(s, &p));
    layer.extend(crate::quotes::overlays(s, &p, cx));
    layer.extend(crate::review::view::overlays(s, &p, cx));
    layer
}

/// The session's title in the chat's header. A press on it renames it: a field in its place,
/// where Enter or leaving it saves and Escape doesn't.
fn title(s: &State, a: &crate::model::AgentSession, k: &Kit) -> El {
    let c = &k.c;
    if s.agents.live.rename.as_deref() == Some(a.id.as_str()) {
        return rune_kit::TextInput::new(&s.agents.live.rename_edit)
            .label("Session name")
            .text_style(k.ty.body_medium)
            .width(None)
            .on_edit(|s: &mut State| &mut s.agents.live.rename_edit)
            .on_submit(|s: &mut State, _| s.finish_rename(true))
            .on_blur(|s: &mut State, _| s.finish_rename(true))
            .on_key(|s: &mut State, ev: &KeyEvent, _: &mut Tx| {
                let escape = ev.key == Key::Escape;
                if escape {
                    s.finish_rename(false);
                }
                escape
            })
            .build(k)
            .key("chat-title-edit");
    }
    let id = a.id.clone();
    k.interactive(
        el().key("chat-title")
            .role("button")
            .label(format!("Rename {}", a.short_title()))
            .w_full()
            .mx(-4.0)
            .px(4.0)
            .py(2.0)
            .radius(k.radius.sm)
            .child(text(a.short_title().to_owned()).font(k.ty.body_medium).color(c.text_base).wrap().max_lines(2))
            .on_press(move |s: &mut State| s.start_rename(&id)),
    )
}

impl State {
    /// The chat header's title becomes a field holding it, selected.
    pub fn start_rename(&mut self, id: &str) {
        let Some(a) = self.agents.sessions.iter().find(|a| a.id == id) else { return };
        let mut edit = TextEdit::new(a.short_title());
        edit.anchor = 0;
        edit.focus = edit.text.len();
        edit.focused = true;
        self.agents.live.rename_edit = edit;
        self.agents.live.rename = Some(id.to_owned());
    }

    /// Ends the rename, saving the name typed when `save` and it's a change: the header shows it
    /// at once, and OpenCode and Junction's record take it on the worker (`Command::RenameAgent`).
    pub fn finish_rename(&mut self, save: bool) {
        let Some(id) = self.agents.live.rename.take() else { return };
        let edit = std::mem::replace(&mut self.agents.live.rename_edit, TextEdit::new(""));
        let name = edit.text.trim();
        let Some(a) = self.agents.sessions.iter_mut().find(|a| a.id == id) else { return };
        if !save || name.is_empty() || name == a.short_title() {
            return;
        }
        a.title = a.titled(name);
        let title = a.title.clone();
        self.send(crate::sync::Command::RenameAgent { session: id, title });
    }
}

/// The chat header's Push (not for a session without a checkout: it has no repository) and
/// Disconnect (not for Master's own session), after `top`'s other buttons.
fn push_and_disconnect(s: &State, a: &crate::model::AgentSession, mut top: El, k: &Kit, layer: &mut Vec<El>) -> El {
    if !a.no_checkout() {
        let pushing = s.agents.commits.pushing.contains(&a.id);
        let nothing = s.nothing_to_push(&a.id);
        let push_id = a.id.clone();
        let push_help = match (pushing, nothing) {
            (true, _) => "Pushing…",
            (false, true) => "Nothing to push",
            (false, false) => "Push the branch this session's folder is on",
        };
        top = top.child(
            IconButton::new(&PUSH)
                .label(if pushing { "Pushing…" } else { "Push" })
                .disabled(pushing || nothing)
                .help(push_help)
                .on_press(move |s: &mut State| s.push_session(&push_id))
                .build(k)
                .key("push-chat"),
        );
    }
    if a.is_master() {
        return top;
    }
    top.child(crate::agent::disconnect(s, &a.id, DisconnectFrom::Chat, k, layer))
}

/// The side pane's chat: which session it is and its status, then the timeline, the agent's
/// suggested commits, and the composer (or the dock, while the session waits on me). Under its
/// ticket's detail (`under_ticket`) the session's tab names it, so the header is its status and
/// actions (the title only while being renamed); a standalone session's names it and closes the
/// pane. Its popovers go in `layer`.
pub fn chat_pane(s: &State, k: &Kit, under_ticket: bool, layer: &mut Vec<El>) -> El {
    let c = &k.c;
    let live = &s.agents.live;
    let pane = col().key("agent-chat").w_full().grow(1.0).shrink().min_h(0.0);
    let Some(a) = s.pane_chat() else {
        return pane;
    };
    let mut top = row().w_full().center_y().gap(8.0);
    if under_ticket {
        top = top.child(el().grow(1.0).shrink().min_w(0.0).child(crate::agent_live::status_line(s, &a.id, k)));
    } else {
        // A standalone session goes by its checkout, and its worktree's name when it has one.
        let mut place = row().center_y().gap(8.0).shrink().min_w(0.0).child(text(a.checkout.clone()).font(k.ty.ui_medium).color(c.text_muted));
        if let Some(w) = a.worktree_name() {
            place = place.child(crate::view::worktree_mark(&w, Some(&a.directory), k.ty.ui, c.text_faint).key("chat-worktree"));
        }
        top = top.child(place).child(el().grow(1.0));
    }
    let open_id = a.id.clone();
    // The editor's mark when Desktop has one, else its name.
    let editor = s.settings.editor.as_deref();
    let open_label = crate::editor::open_in_label(editor);
    let open = match crate::editor::mark(editor, k.dark) {
        Some(mark) => IconButton::new(mark)
            .label(open_label.clone())
            .help(open_label)
            .on_press(move |s: &mut State| s.open_session_folder(&open_id))
            .build(k),
        None => crate::view::button(open_label)
            .help("Open this session's folder")
            .on_press(move |s: &mut State| s.open_session_folder(&open_id))
            .build(k),
    };
    // The review of what the session changed, beside the chat (`review/`); a session without a
    // checkout has no repository to review.
    if !a.no_checkout() {
        top = top.child(crate::review::view::toggle(s, k));
    }
    // The session's terminals, in the same pane (`terminal.rs`).
    let term_open = s.terminal_shown().is_some();
    let term_label = if term_open { "Hide terminal" } else { "Show terminal" };
    top = top.child(
        IconButton::new(&crate::terminal::TERMINAL)
            .label(term_label)
            .help(format!("{term_label}  ⌃`"))
            .on_press(|s: &mut State, tx: &mut rune::Tx| s.toggle_terminal(tx))
            .build(k)
            .key("terminal-toggle"),
    );
    top = top.child(open.key("open-in-editor"));
    top = push_and_disconnect(s, a, top, k, layer);
    let mut head = col().w_full().gap(6.0).px(16.0).pt(if under_ticket { 8.0 } else { 16.0 }).pb(8.0);
    if under_ticket {
        head = head.child(top);
        if live.rename.as_deref() == Some(a.id.as_str()) {
            head = head.child(title(s, a, k));
        }
    } else {
        let close = IconButton::new(&glyphs::CLOSE)
            .variant(IconButtonVariant::GhostMuted)
            .label("Close chat")
            .on_press(|s: &mut State| s.close_chat())
            .build(k)
            .key("close-chat");
        head = head.child(top.child(close)).child(title(s, a, k)).child(crate::agent_live::status_line(s, &a.id, k));
    }
    // Its first prompt didn't go.
    if !a.sent
        && let Some(e) = &a.error
    {
        let id = a.id.clone();
        head = head.child(text(format!("First prompt didn't send: {e}")).font(k.ty.small).color(red(k)).wrap()).child(
            row().child(crate::view::button("Send again").on_press(move |s: &mut State| s.resend_first_prompt(&id)).build(k).key("chat-resend")),
        );
    }
    let pal_ = palette(k);
    let p = &*pal_;
    let Some(id) = live.shown() else { return pane.child(head) };
    if let Some(bar) = crate::chat_features::find_bar(s, p) {
        head = head.child(bar);
    }
    let timeline = session_view::timeline_area(s, p, id, live.transcript(), Vec::new(), None);
    // A subagent's page: its timeline, then its status bar in the composer's place.
    if live.child.is_some() {
        return pane.child(head).child(el().w_full().grow(1.0).shrink().min_h(0.0).child(timeline)).child(crate::subagents::page_dock(s, p, id));
    }
    // The running list's capsule and the plan's pill sit over the composer, as in Desktop.
    let capsule = crate::subagents::capsule(s, p, id);
    let gap = if capsule.is_some() { 8.0 } else { 0.0 };
    let todos = crate::chat_features::pills(s, p, id).map(|pill| pill.ml(gap));
    let pills = (capsule.is_some() || todos.is_some()).then(|| row().key("activity").w_full().px(16.0).pb(8.0).children(capsule).children(todos));
    let revert = crate::history::revert_bar(s, k, id);
    let commits = crate::commits::tray(s, k, id, layer);
    // Plan limits, over the composer's context indicator.
    crate::usage::popover(s, k, layer);
    let pane = pane
        .child(head)
        .child(el().w_full().grow(1.0).shrink().min_h(0.0).child(timeline))
        .children(commits)
        .children(revert)
        .children(pills)
        // Prompts queued while it runs, over the composer (`queue.rs`).
        .child(crate::queue::strip(s, p, id))
        .child(session_view::composer::dock(s, p));
    // Files dropped on it attach to the composer.
    crate::dropzone::target(s, p, pane)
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
    fn inline_code_naming_a_file_in_the_folder_is_a_link() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let body = "Change `src/main.rs:42` and `src/nope.rs`, not `Cargo.lock` or `let x = 1`.\n```\n`src/agent.rs`\n```\nSee `src/chat.rs`.";
        let found = file_spans(body, dir);
        let mut found: Vec<&str> = found.keys().map(String::as_str).collect();
        found.sort();
        assert_eq!(found, ["Cargo.lock", "src/chat.rs", "src/main.rs:42"], "not a missing file, a sentence, or code in a fence");
    }

    #[test]
    fn files_attach_inline_when_the_model_reads_them_else_by_path_and_go_with_the_reply() {
        let mut s = crate::init();
        crate::scene_agent_chat(&mut s);
        s.agents.live.paths.clear();
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let png = std::env::temp_dir().join(format!("junction-attach-{}.png", std::process::id()));
        std::fs::write(&png, b"\x89PNG\r\n\x1a\n").unwrap();
        s.attach_path(&png, AttachTo::Chat);
        let _ = std::fs::remove_file(&png);
        s.attach_path(&dir.join("Cargo.toml"), AttachTo::Chat);
        s.attach_path(&dir.join("Cargo.toml"), AttachTo::Chat);
        s.attach_path(&dir.join("src"), AttachTo::Chat);
        let live = &s.agents.live;
        assert_eq!(live.files.len(), 1, "the image goes inline");
        assert_eq!(live.paths.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Cargo.toml"], "the rest by path, once, and not the folder");
        assert!(s.toasts.current().is_some_and(|t| t.title.contains("folder")), "a folder can't be attached: a toast says so");

        s.agents.live.composer = TextEdit::new("");
        assert!(s.composer_has_extra_payload(), "files alone can be sent");
        let mut tx = Tx::default();
        s.composer_send(&mut tx);
        assert!(s.agents.live.files.is_empty() && s.agents.live.paths.is_empty(), "they went with it");
    }

    #[test]
    fn pressing_the_title_renames_the_session_keeping_its_tickets_key() {
        let mut s = crate::init();
        crate::scene_agent_chat(&mut s);
        let id = s.agents.live.chat.clone().unwrap();
        let before = s.agents.sessions.iter().find(|a| a.id == id).unwrap().clone();
        let key = before.ticket().unwrap().to_owned();
        s.start_rename(&id);
        let edit = &s.agents.live.rename_edit;
        assert_eq!(edit.text, before.short_title(), "the field holds the title as shown, without the key");
        assert!(edit.focused && edit.anchor == 0 && edit.focus == edit.text.len(), "focused, all selected");

        s.agents.live.rename_edit = TextEdit::new("  Something else  ");
        s.finish_rename(false);
        assert_eq!(s.agents.live.rename, None);
        assert_eq!(s.agents.sessions.iter().find(|a| a.id == id).unwrap().title, before.title, "Escape keeps the old name");

        s.start_rename(&id);
        s.agents.live.rename_edit = TextEdit::new("  Something else  ");
        s.finish_rename(true);
        assert_eq!(s.agents.sessions.iter().find(|a| a.id == id).unwrap().title, format!("{key}: Something else"));

        s.start_rename(&id);
        s.agents.live.rename_edit = TextEdit::new("   ");
        s.finish_rename(true);
        assert_eq!(s.agents.sessions.iter().find(|a| a.id == id).unwrap().title, format!("{key}: Something else"), "a blank name isn't saved");
    }

    #[test]
    fn a_title_without_its_tickets_key_is_renamed_without_one() {
        let mut a = crate::model::AgentSession { ticket_key: "LUM-1".into(), title: "Made in OpenCode".into(), ..Default::default() };
        assert_eq!(a.short_title(), "Made in OpenCode");
        assert_eq!(a.titled("New"), "New");
        a.title = "LUM-1: Fix it".into();
        assert_eq!(a.short_title(), "Fix it");
        assert_eq!(a.titled("New"), "LUM-1: New");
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
        s.agents.live.paths.clear();
        assert!(s.composer_busy());
        s.agents.live.composer = TextEdit::new("   ");
        let mut tx = Tx::default();
        s.composer_send(&mut tx);
        assert_eq!(s.agents.live.composer.text, "   ", "blank text isn't sent");
        let before = s.agents.live.transcript().unwrap().messages.len();
        s.agents.live.composer = TextEdit::new("Add a test");
        s.composer_send(&mut tx);
        assert_eq!(s.agents.live.composer.text, "", "sent, and the box clears");
        let t = s.agents.live.transcript().unwrap();
        assert_eq!(t.messages.len(), before + 1, "its bubble shows at once");
        assert!(matches!(t.messages.last(), Some(Message::User { text, .. }) if text == "Add a test"));
    }
}
