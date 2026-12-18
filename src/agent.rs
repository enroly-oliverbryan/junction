//! Starting OpenCode agents: on a ticket, or standalone in any checkout (New session, ⌘N: no
//! ticket, the prompt as typed, its chat opened). The Start agent dialog (checkout, worktree,
//! notes or the prompt, or an existing session to connect instead), and the ticket's agent
//! sessions in its detail pane. The sync worker does the work (`sync::Command::StartAgent`); see
//! `sources::opencode`. A standalone session is recorded with an empty ticket key
//! (`AgentSession::ticket`), and its starts and errors go under that key too.

use opencode_kit::model::SessionInfo;
use rune::{Color, El, ScrollSpec, TextEdit, Tx, col, el, row, text};
use rune_kit::{Dialog, Field, IconButton, IconButtonVariant, Kit, Placement, Popover, SegmentedControl, Select, Spinner, Switch, TextArea, TextInput};

use crate::State;
use crate::chat::AttachTo;
use crate::model::AgentSession;
use crate::setup::SettingsPage;
use crate::settings::ModelChoice;
use crate::sources::opencode::{ConnectRequest, Models, StartRequest};
use crate::sync::Command;
use crate::view::{button, red};

/// The ticket's agents: recorded sessions, starts in flight and why one failed.
#[derive(Default)]
pub struct Agents {
    /// Every recorded session, newest first (`store::agent_sessions`).
    pub sessions: Vec<AgentSession>,
    /// The `seq` of the worker's last applied session list (`Event::AgentSessions`).
    pub sessions_seq: u64,
    /// A standalone start is under way whose chat opens once it's recorded.
    pub open_standalone: bool,
    /// Starts in flight: ticket key and what it's starting in ("cas-shield, new worktree").
    pub starting: Vec<(String, String)>,
    pub dialog: Option<StartDialog>,
    /// The session whose Disconnect is asking "are you sure", and which of its Disconnect buttons
    /// the popover hangs from (`disconnect`).
    pub confirm_disconnect: Option<(String, DisconnectFrom)>,
    /// The session the Delete dialog asks about (the session menu's Delete…).
    pub confirm_delete: Option<String>,
    /// Sessions deleted from their menu, off every list while their Undo toast shows (by its
    /// stack id); the delete is sent when it goes (`State::toast_closed`).
    pub deleting: Vec<(u64, AgentSession)>,
    /// The service's models, as last listed (each dialog asks again). None until it answered.
    pub models: Option<Result<Models, String>>,
    /// The service's sessions, as last listed for Connect existing (each switch to it asks
    /// again). None until it answered.
    pub service_sessions: Option<Result<Vec<SessionInfo>, String>>,
    /// Live status, requests, the focused transcript and their controls (`agent_live`).
    pub live: crate::agent_live::AgentLive,
    /// Commits the sessions' agents suggested (`commits.rs`).
    pub commits: crate::commits::Commits,
    /// Pull requests they suggested (`pr_suggest.rs`).
    pub prs: crate::pr_suggest::Prs,
    /// Emoji the agents reacted to my prompts with (`reactions.rs`).
    pub reactions: crate::reactions::Reactions,
}

/// What a session recorded before its first prompt went shows when Junction didn't see the
/// send finish (it quit meanwhile).
pub const INTERRUPTED: &str = "Junction closed before it was sent";

impl Agents {
    /// Sessions as the store has them at launch: one not sent and without an error was being
    /// sent when Junction last quit, so nothing is sending it now.
    pub fn loaded(mut sessions: Vec<AgentSession>) -> Agents {
        for s in &mut sessions {
            if !s.sent && s.error.is_none() {
                s.error = Some(INTERRUPTED.into());
            }
        }
        Agents { sessions, ..Agents::default() }
    }
}

/// Whether the dialog starts a new session or connects one made elsewhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartMode {
    New,
    Existing,
}

impl StartMode {
    pub const ALL: [StartMode; 2] = [StartMode::New, StartMode::Existing];

    pub fn label(self) -> &'static str {
        match self {
            StartMode::New => "New session",
            StartMode::Existing => "Connect existing",
        }
    }
}

/// The Start agent dialog's choices.
pub struct StartDialog {
    pub ticket_key: String,
    pub mode: StartMode,
    /// Connect existing: the filter over the service's sessions, and the session picked.
    pub search: TextEdit,
    pub picked: Option<String>,
    /// The chosen checkout's path.
    pub checkout: Option<String>,
    /// No checkout: the session gets a new folder of its own (`session_folders`), and
    /// `checkout` and `worktree` don't count.
    pub no_checkout: bool,
    pub worktree: bool,
    /// None until the models are listed (or when none fits).
    pub model: Option<ModelChoice>,
    pub notes: TextEdit,
    /// Files for the first prompt (pasted, dropped or picked): inline and by path, and why the
    /// last one couldn't be attached.
    pub files: Vec<opencode_kit::model::Attachment>,
    pub paths: Vec<opencode_kit::client::PathAttachment>,
    pub attach_error: Option<String>,
    /// A file drag is over the dialog.
    pub drop_over: bool,
    /// The `Select` that's open: `CHECKOUT_MENU` or `MODEL_MENU`.
    pub open_menu: Option<&'static str>,
}

const CHECKOUT_MENU: &str = "start-checkout";
/// The checkout menu's last row: a new folder of its own.
const NO_CHECKOUT: &str = crate::sources::session_folders::NAME;
pub(crate) const MODEL_MENU: &str = "start-model";

impl StartDialog {
    fn toggle(&mut self, menu: &'static str) {
        self.open_menu = if self.open_menu == Some(menu) { None } else { Some(menu) };
    }
}

impl State {
    /// New session: the dialog with no ticket.
    pub fn open_new_session(&mut self) {
        if self.settings.opencode {
            self.open_start_agent("");
        }
    }

    /// Picks a folder for the dialog: a checkout already, it's chosen; else it's added to
    /// Settings' checkouts first.
    fn choose_folder(&mut self, path: std::path::PathBuf) {
        let path_ = path.to_string_lossy().into_owned();
        if !self.settings.checkouts.iter().any(|c| c.path == path_) {
            self.add_checkout(path);
        }
        if let Some(c) = self.settings.checkouts.iter().find(|c| c.path == path_)
            && let Some(d) = &mut self.agents.dialog
        {
            d.checkout = Some(c.path.clone());
            d.no_checkout = false;
            d.open_menu = None;
        }
    }

    pub fn open_start_agent(&mut self, ticket_key: &str) {
        let checkout = self.settings.checkouts.first().map(|c| c.path.clone());
        let worktree = self.settings.agent_worktree;
        let model = self.default_model();
        self.agents.dialog = Some(StartDialog {
            ticket_key: ticket_key.to_owned(),
            mode: StartMode::New,
            search: TextEdit::new(""),
            picked: None,
            no_checkout: checkout.is_none(),
            checkout,
            worktree,
            model,
            notes: TextEdit::new(""),
            files: Vec::new(),
            paths: Vec::new(),
            attach_error: None,
            drop_over: false,
            open_menu: None,
        });
        self.send(Command::ListModels);
    }

    /// Switches the dialog between a new session and connecting one; Connect existing lists the
    /// service's sessions afresh.
    fn set_start_mode(&mut self, mode: StartMode) {
        let Some(d) = &mut self.agents.dialog else { return };
        if d.mode == mode {
            return;
        }
        d.mode = mode;
        d.open_menu = None;
        if mode == StartMode::Existing {
            self.agents.service_sessions = None;
            self.send(Command::ListSessions);
        }
    }

    /// The sessions Connect existing offers for `d`: the service's, less those Junction already
    /// records (under any ticket), ones naming the ticket first,
    /// then by last update, filtered by the search's words over title and folder.
    pub(crate) fn connectable(&self, d: &StartDialog) -> Vec<&SessionInfo> {
        let Some(Ok(all)) = &self.agents.service_sessions else { return Vec::new() };
        let words: Vec<String> = d.search.text.split_whitespace().map(str::to_lowercase).collect();
        let key = d.ticket_key.to_lowercase();
        let mut list: Vec<&SessionInfo> = all
            .iter()
            .filter(|x| !self.agents.sessions.iter().any(|a| a.id == x.id))
            .filter(|x| {
                let hay = format!("{} {}", x.title, x.directory).to_lowercase();
                words.iter().all(|w| hay.contains(w))
            })
            .collect();
        // Stable: within each group the service's order (last updated first) holds.
        list.sort_by_key(|x| !x.title.to_lowercase().contains(&key));
        list
    }

    /// Records the picked session under the dialog's ticket and closes it.
    pub fn connect_agent(&mut self) {
        let Some(d) = &self.agents.dialog else { return };
        let Some(session) = d.picked.as_deref().and_then(|id| self.connectable(d).into_iter().find(|x| x.id == id)).cloned() else { return };
        let ticket_key = d.ticket_key.clone();
        self.agents.dialog = None;
        let req = ConnectRequest { ticket_key, session, checkouts: self.settings.checkouts.clone() };
        self.send(Command::ConnectAgent(Box::new(req)));
    }

    fn default_model(&self) -> Option<ModelChoice> {
        match self.offered_models() {
            Some(Ok(models)) => models.default_for(self.settings.agent_model.as_ref()),
            _ => None,
        }
    }

    /// The service's models the dialog offers: the ones Settings › Models shows.
    pub(crate) fn offered_models(&self) -> Option<Result<Models, String>> {
        self.agents.models.as_ref().map(|r| r.as_ref().map(|m| m.shown(&self.settings.model_visibility)).map_err(Clone::clone))
    }

    /// The service listed its models: an open dialog keeps its pick if still offered, else
    /// takes the default. The first listing seeds Settings › Models' switches.
    pub fn got_models(&mut self, models: Result<Models, String>) {
        if let Ok(m) = &models {
            self.update_settings(|x| x.seed_models(&m.list));
            crate::pickers::load_catalog(self, &m.catalog);
        }
        self.agents.models = Some(models);
        let fallback = self.default_model();
        let Some(Ok(models)) = self.offered_models() else { return };
        if let Some(d) = &mut self.agents.dialog
            && !d.model.as_ref().is_some_and(|m| models.has(m))
        {
            d.model = fallback;
        }
    }

    /// Whether the dialog has what a start needs: a checkout or none, and a model unless the
    /// service couldn't list any (then its default).
    fn can_start(&self, d: &StartDialog) -> bool {
        let checkout = d.no_checkout || self.settings.checkouts.iter().any(|c| Some(&c.path) == d.checkout.as_ref());
        let model = match (&self.agents.models, self.offered_models()) {
            (None, _) => false,
            (_, Some(Ok(m))) if !m.list.is_empty() => d.model.as_ref().is_some_and(|c| m.has(c)),
            // The service lists models but Settings › Models hides them all.
            (Some(Ok(all)), _) if !all.list.is_empty() => false,
            _ => true,
        };
        checkout && model
    }

    /// Enter in the dialog's notes starts the agent; Shift+Enter is a newline.
    fn start_key(&mut self, ev: &rune::KeyEvent) -> bool {
        let plain = !(ev.mods.shift || ev.mods.cmd || ev.mods.alt || ev.mods.ctrl);
        if ev.key != rune::Key::Enter || !plain {
            return false;
        }
        self.start_agent();
        true
    }

    /// Starts the dialog's agent and closes it.
    pub fn start_agent(&mut self) {
        if !self.agents.dialog.as_ref().is_some_and(|d| self.can_start(d)) {
            return;
        }
        let Some(d) = self.agents.dialog.take() else { return };
        let ticket = match d.ticket_key.as_str() {
            "" => None,
            key => match self.tickets.iter().find(|t| t.key == key).cloned() {
                Some(t) => Some(t),
                None => return,
            },
        };
        let checkout = match d.no_checkout {
            true => None,
            false => match self.settings.checkouts.iter().find(|c| Some(&c.path) == d.checkout.as_ref()).cloned() {
                Some(c) => Some(c),
                None => return,
            },
        };
        // The next start defaults to this one's choices; a cancelled dialog doesn't count. A start
        // without a checkout had no worktree to choose.
        let model = d.model.clone();
        let worktree = checkout.is_some() && d.worktree;
        self.update_settings(|s| {
            if checkout.is_some() {
                s.agent_worktree = d.worktree;
            }
            if model.is_some() {
                s.agent_model = model;
            }
        });
        let label = match &checkout {
            None => "a new folder".to_owned(),
            Some(c) if worktree => format!("{}, new worktree", c.name),
            Some(c) => c.name.clone(),
        };
        self.agents.starting.push((d.ticket_key.clone(), label));
        self.agents.open_standalone |= ticket.is_none();
        let req = StartRequest { ticket, checkout, worktree, instructions: d.notes.text.clone(), model: d.model.clone(), files: d.files, paths: d.paths, owner: crate::model::Owner::User };
        self.send(Command::StartAgent(Box::new(req)));
    }

    /// Sends a session's first prompt again. Until the worker answers it shows as sending
    /// (not sent, no error), as the worker clears the stored error first.
    pub fn resend_first_prompt(&mut self, session: &str) {
        let Some(s) = self.agents.sessions.iter_mut().find(|s| s.id == session && !s.sent) else { return };
        if s.error.take().is_some() {
            self.send(Command::ResendFirstPrompt(session.to_owned()));
        }
    }

    /// The worker recorded a session or a first prompt's result. A read older than one already
    /// applied is dropped: agent threads answer in any order.
    pub fn got_agent_sessions(&mut self, seq: u64, mut sessions: Vec<AgentSession>) {
        if seq <= self.agents.sessions_seq {
            return;
        }
        self.agents.sessions_seq = seq;
        // One waiting on its Undo stays off the lists until its delete goes.
        sessions.retain(|a| !self.agents.deleting.iter().any(|(_, d)| d.id == a.id));
        self.set_agent_sessions(sessions);
    }

    /// The session menu's Delete…: the dialog asks first.
    pub fn ask_delete(&mut self, id: &str) {
        if self.agents.sessions.iter().any(|a| a.id == id && !a.is_master()) {
            self.agents.confirm_delete = Some(id.to_owned());
        }
    }

    /// The dialog's Delete: the session goes off every list at once, with an Undo toast; its
    /// delete (OpenCode's session and Junction's record) is sent only when the toast goes.
    pub fn delete_session(&mut self, id: &str) {
        self.agents.confirm_delete = None;
        let Some(a) = self.agents.sessions.iter().find(|a| a.id == id && !a.is_master()).cloned() else { return };
        let rest: Vec<AgentSession> = self.agents.sessions.iter().filter(|s| s.id != id).cloned().collect();
        self.set_agent_sessions(rest);
        let toast = self.toast_undo("Session deleted", a.short_title().to_owned(), crate::toasts::Action::UndoDelete(a.id.clone()));
        self.agents.deleting.push((toast, a));
    }

    /// Undo on a deleted session's toast: it's back, nothing sent.
    pub fn undo_delete(&mut self, id: &str) {
        let Some(i) = self.agents.deleting.iter().position(|(_, a)| a.id == id) else { return };
        let (_, a) = self.agents.deleting.remove(i);
        let mut all = self.agents.sessions.clone();
        all.push(a);
        all.sort_by_key(|a| std::cmp::Reverse(a.created_at));
        self.set_agent_sessions(all);
    }

    /// A toast went: a deleted session's sends its delete.
    pub fn toast_closed(&mut self, toast: u64) {
        let Some(i) = self.agents.deleting.iter().position(|(t, _)| *t == toast) else { return };
        let (_, a) = self.agents.deleting.remove(i);
        self.send(Command::DeleteAgent { session: a.id });
    }

    /// Shows `sessions` as the recorded ones. A newly recorded session of the user's own ends its
    /// ticket's start in flight; one Master started doesn't, nor does it take over the chat.
    pub fn set_agent_sessions(&mut self, sessions: Vec<AgentSession>) {
        let known: Vec<&str> = self.agents.sessions.iter().map(|s| s.id.as_str()).collect();
        let fresh = |s: &&AgentSession| !known.contains(&s.id.as_str()) && s.owner == crate::model::Owner::User;
        let added: Vec<(String, String)> = sessions.iter().filter(fresh).map(|s| (s.ticket_key.clone(), s.id.clone())).collect();
        let mut open = None;
        for (key, id) in added {
            if let Some(i) = self.agents.starting.iter().position(|(k, _)| *k == key) {
                self.agents.starting.remove(i);
                // A standalone start's chat opens on it: there's no ticket to find it under.
                if key.is_empty() && std::mem::take(&mut self.agents.open_standalone) {
                    open = Some(id);
                }
            }
        }
        // A session newly recorded under the ticket on show (started or connected there) shows.
        let shown = self.selected.clone().filter(|_| self.inspector.is_open());
        if open.is_none()
            && let Some(key) = shown.as_deref()
        {
            open = sessions.iter().filter(fresh).filter(|a| a.ticket() == Some(key)).max_by_key(|a| a.created_at).map(|a| a.id.clone());
        }
        // A disconnected session's chat goes with it: its ticket shows another of its own, and a
        // standalone one's pane closes.
        let gone = self.agents.live.chat.as_ref().is_some_and(|id| !sessions.iter().any(|s| s.id == *id));
        self.agents.sessions = sessions;
        if gone {
            self.agents.live.chat = None;
            if self.selected.is_none() {
                self.inspector.set_open(false);
            }
        }
        self.watch_agents();
        if let Some(id) = open {
            self.open_chat(&id);
        }
        self.master_recorded();
    }

    /// Asks whether to disconnect `id`, in a popover on the Disconnect pressed (`from`), before
    /// `disconnect_agent`. A second press on the same button closes it.
    pub fn ask_disconnect(&mut self, id: &str, from: DisconnectFrom) {
        if self.agents.sessions.iter().any(|a| a.id == id && a.is_master()) {
            return;
        }
        let asking = Some((id.to_owned(), from));
        self.agents.confirm_disconnect = if self.agents.confirm_disconnect == asking { None } else { asking };
    }

    /// Forgets a session's link to its ticket. The session stays in OpenCode, with its
    /// messages and worktree; Connect existing links it again.
    pub fn disconnect_agent(&mut self, id: &str) {
        self.agents.confirm_disconnect = None;
        let Some(ticket_key) = self.agents.sessions.iter().find(|s| s.id == id && !s.is_master()).map(|s| s.ticket_key.clone()) else { return };
        let rest: Vec<AgentSession> = self.agents.sessions.iter().filter(|s| s.id != id).cloned().collect();
        self.set_agent_sessions(rest);
        self.send(Command::DisconnectAgent { session: id.to_owned(), ticket_key });
    }

    pub fn agent_failed(&mut self, ticket_key: String, what: &str, error: String) {
        if let Some(i) = self.agents.starting.iter().position(|(k, _)| *k == ticket_key) {
            self.agents.starting.remove(i);
        }
        if ticket_key.is_empty() {
            self.agents.open_standalone = false;
        }
        let title = if ticket_key.is_empty() { what.to_owned() } else { format!("{what} on {ticket_key}") };
        self.toast_fail(title, error);
    }

    /// From the dialog with every model hidden: Settings › Models.
    fn models_in_settings(&mut self) {
        self.agents.dialog = None;
        self.open_settings_at(SettingsPage::Models);
    }
}

/// OpenCode's mark (opencode.ai's favicon), in the ink's colour: a frame, its lower half filled
/// faintly.
static OPENCODE_MARK: rune::Icon = rune::Icon {
    name: "junction-opencode-mark",
    view: 16.0,
    body: r#"<path d="M10 7V11H6V7H10Z" fill="currentColor" fill-opacity="0.4"/><path fill-rule="evenodd" clip-rule="evenodd" d="M12 13H4V3H12V13ZM10 5H6V11H10V5Z" fill="currentColor"/>"#,
};

/// "Start session" in the ticket's detail.
pub fn start_button(key: &str, k: &Kit) -> El {
    let key_ = key.to_owned();
    button("Start session").icon(&OPENCODE_MARK).on_press(move |s: &mut State| s.open_start_agent(&key_)).build(k).key("start-agent")
}

/// The ticket's sessions as tabs over its chat (oldest first, a press shows one, a double press
/// renames it), with starts in flight after them. Nothing when there are none (a failed start
/// is a toast).
pub fn tabs(s: &State, ticket_key: &str, k: &Kit) -> Option<El> {
    let c = &k.c;
    // Recorded newest first.
    let mine: Vec<&AgentSession> = s.agents.sessions.iter().rev().filter(|x| x.ticket_key == ticket_key).collect();
    let starting: Vec<&String> = s.agents.starting.iter().filter(|(t, _)| t == ticket_key).map(|(_, l)| l).collect();
    if mine.is_empty() && starting.is_empty() {
        return None;
    }
    let shown = s.pane_chat().map(|a| a.id.as_str());
    // Inset as the chat's card is (`view::chat_card`), the first tab at its left edge: the shown
    // tab, in the chat's ground, joins the card below.
    let mut strip = row()
        .key("session-tabs")
        .role("tablist")
        .label("Sessions")
        .self_stretch()
        .min_w(0.0)
        .mx(crate::view::FRAME_INSET)
        .items_end()
        .gap(2.0);
    for sess in mine {
        strip = strip.child(tab(s, sess, shown == Some(sess.id.as_str()), k));
    }
    for label in starting {
        strip = strip.child(
            row()
                .px(12.0)
                .py(7.0)
                .gap(6.0)
                .center_y()
                .child(Spinner::new().size(12.0).build(k))
                .child(text(format!("Starting in {label}")).font(k.ty.small).color(c.text_muted).max_lines(1)),
        );
    }
    let out = col().w_full().gap(6.0);
    Some(out.child(strip))
}

/// A session's tab: its state's dot, then its name (its own title when it has one besides the
/// ticket's, else its checkout) and its worktree.
fn tab(s: &State, sess: &AgentSession, selected: bool, k: &Kit) -> El {
    let c = &k.c;
    let summary = s.tickets.iter().find(|t| Some(t.key.as_str()) == sess.ticket()).map(|t| t.summary.as_str());
    let name = if Some(sess.short_title()) == summary || sess.short_title().is_empty() { sess.checkout.clone() } else { sess.short_title().to_owned() };
    let state = s.session_state(&sess.id);
    let ink = if selected { c.text_base } else { c.text_muted };
    let mut t = row()
        .key(format!("chat-{}", sess.id))
        .role("tab")
        .label(format!("Chat: {name}"))
        .checked(selected)
        .help(if selected { "Double-click to rename" } else { "Show this session" })
        .center_y()
        .gap(6.0)
        .px(12.0)
        .py(7.0)
        .corners([k.radius.sm, k.radius.sm, 0.0, 0.0])
        .shrink()
        .min_w(0.0)
        .max_w(240.0);
    if let Some(st) = state {
        t = t.child(crate::view::state_dot(st, k));
    }
    if sess.by_master() {
        t = t.child(crate::master::mark(k));
    }
    t = t.child(text(name).font(k.ty.small_medium).color(ink).truncate().shrink().min_w(0.0));
    if let Some(w) = sess.worktree_name() {
        t = t.child(crate::view::worktree_mark(&w, Some(&sess.directory), k.ty.small, c.text_faint));
    }
    if selected {
        t = t.fill(crate::chat::palette(k).bg_base);
    }
    let (id, rename, menu) = (sess.id.clone(), sess.id.clone(), sess.id.clone());
    k.interactive(
        t.on_press(move |s: &mut State| s.open_chat(&id))
            .on_double_press(move |s: &mut State| s.start_rename(&rename))
            .on_secondary_press(move |s: &mut State, at, tx| crate::agent_live::session_menu(s, &menu, at, tx)),
    )
}

fn folder_name(path: &str) -> String {
    std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_owned())
}

/// The Start agent dialog, when open. Its checkout menu goes above it in `layer`.
pub fn dialog(s: &State, k: &Kit, layer: &mut Vec<El>) {
    let Some(d) = &s.agents.dialog else { return };
    let close = |s: &mut State| s.agents.dialog = None;
    let (title, about) = match d.ticket_key.as_str() {
        "" => ("New OpenCode session".to_owned(), "In any checkout or none, on no ticket. It shows under Sessions, bottom left.".to_owned()),
        key => (format!("Start an agent on {key}"), s.tickets.iter().find(|t| t.key == key).map(|t| t.summary.clone()).unwrap_or_default()),
    };
    let dialog = Dialog::new("start-agent", title).description(about).width(520.0).fit().open(true).on_close(close);
    let mut menus = Vec::new();

    let mode = SegmentedControl::new(&StartMode::ALL.map(StartMode::label), StartMode::ALL.iter().position(|m| *m == d.mode))
        .label("Session")
        .fit()
        .on_pick(|s: &mut State, i, _| s.set_start_mode(StartMode::ALL[i]))
        .build(k)
        .key("start-mode");
    let fields = match d.mode {
        StartMode::New => new_fields(s, d, k, &mut menus),
        StartMode::Existing => existing_fields(s, d, k),
    };
    let body = col().w_full().gap(14.0).padding(16.0).pt(0.0).child(mode).child(fields);
    dialog.child(body).build(k, layer);
    layer.extend(menus);
}

/// Which Disconnect button a session's "are you sure" hangs from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisconnectFrom {
    /// The chat's header.
    Chat,
    /// The session's row in the board's widget.
    Widget,
    /// The session's right-click menu: no button to hang from, so a dialog (`disconnect_dialog`).
    Menu,
}

/// What disconnecting `sess` does, as the confirmation says it.
fn disconnect_about(sess: &AgentSession) -> String {
    match sess.ticket() {
        Some(key) => format!("“{}” is no longer linked to {key}. It stays in OpenCode, and Connect existing links it again.", sess.short_title()),
        None => format!("“{}” leaves Junction's Sessions. It stays in OpenCode.", sess.short_title()),
    }
}

/// The session menu's Disconnect… asking first, as the Disconnect buttons' popover does.
pub fn disconnect_dialog(s: &State, k: &Kit, layer: &mut Vec<El>) {
    let Some(sess) = s.agents.confirm_disconnect.as_ref().filter(|(_, f)| *f == DisconnectFrom::Menu).and_then(|(id, _)| s.agents.sessions.iter().find(|a| a.id == *id)) else { return };
    let id = sess.id.clone();
    let close = |s: &mut State| s.agents.confirm_disconnect = None;
    let body = col()
        .w_full()
        .gap(12.0)
        .padding(16.0)
        .pt(0.0)
        .child(text(disconnect_about(sess)).font(k.ty.body).color(k.c.text_base).wrap())
        .child(actions(vec![
            button("Cancel").on_press(close).build(k).key("disconnect-cancel"),
            button("Disconnect").variant(rune_kit::ButtonVariant::Danger).on_press(move |s: &mut State| s.disconnect_agent(&id)).build(k).key("disconnect-confirm"),
        ]));
    Dialog::new("disconnect-session", "Disconnect this session?").width(400.0).fit().open(true).on_close(close).child(body).build(k, layer);
}

/// A session's Disconnect button with its "are you sure" popover, open while
/// `confirm_disconnect` names this session and button. In the widget it's a quiet icon shown
/// while its row is hovered (or while it asks), asking out to the widget's right, over the board;
/// in the chat's header, an icon asking below it.
pub fn disconnect(s: &State, id: &str, from: DisconnectFrom, k: &Kit, layer: &mut Vec<El>) -> El {
    let asking = s.agents.confirm_disconnect.as_ref().is_some_and(|(i, f)| i == id && *f == from);
    let help = match s.agents.sessions.iter().find(|x| x.id == id).and_then(|a| a.ticket()) {
        Some(key) => format!("Disconnect from {key}. The session stays in OpenCode."),
        None => "Disconnect from Junction. The session stays in OpenCode.".to_owned(),
    };
    let press = id.to_owned();
    let mut unlink = IconButton::new(&crate::chat::UNLINK).help(help).on_press(move |s: &mut State| s.ask_disconnect(&press, from));
    let (placement, key) = match from {
        DisconnectFrom::Widget => {
            unlink = unlink.variant(IconButtonVariant::GhostMuted).label("Disconnect session");
            (Placement::RightStart, format!("session-disconnect-{id}"))
        }
        DisconnectFrom::Chat | DisconnectFrom::Menu => {
            unlink = unlink.label("Disconnect");
            (Placement::BottomEnd, "disconnect-chat".to_owned())
        }
    };
    let mut trigger = unlink.build(k).key(key);
    if from == DisconnectFrom::Widget && !asking {
        trigger = trigger.group_opacity(0.0, 1.0);
    }
    let close = |s: &mut State| s.agents.confirm_disconnect = None;
    let pop = Popover::new(format!("disconnect-pop-{from:?}-{id}")).trigger(trigger).title("Disconnect this session?").placement(placement).open(asking).on_close(close);
    let Some(sess) = s.agents.sessions.iter().find(|x| x.id == id).filter(|_| asking) else { return crate::view::popover(pop, k, layer) };
    let about = disconnect_about(sess);
    let id = sess.id.clone();
    let actions = row()
        .w_full()
        .justify_end()
        .gap(8.0)
        .child(button("Cancel").on_press(close).build(k).key("disconnect-cancel"))
        .child(button("Disconnect").variant(rune_kit::ButtonVariant::Danger).on_press(move |s: &mut State| s.disconnect_agent(&id)).build(k).key("disconnect-confirm"));
    // Laid out and edged as the context popover is (`usage::popover`).
    let body = col().w_full().gap(16.0).child(text(about).font(k.ty.small).color(k.c.text_base).wrap()).child(actions);
    crate::view::popover(pop.padding(12.0).child(body), &crate::theme::popover_kit(k, 200.0, 340.0), layer)
}

/// New session: checkout (or none), model, worktree and notes.
fn new_fields(s: &State, d: &StartDialog, k: &Kit, menus: &mut Vec<El>) -> El {
    let close = |s: &mut State| s.agents.dialog = None;
    // The checkouts, then none: a new folder of its own.
    let labels: Vec<String> = s.settings.checkouts.iter().map(|c| c.name.clone()).chain([NO_CHECKOUT.to_owned()]).collect();
    let current = s.settings.checkouts.iter().find(|c| Some(&c.path) == d.checkout.as_ref()).filter(|_| !d.no_checkout);
    let checkouts = s.settings.checkouts.clone();
    let picker = Select::new(CHECKOUT_MENU, &labels)
        .current(if d.no_checkout { Some(NO_CHECKOUT) } else { current.map(|c| c.name.as_str()) })
        .placeholder("Pick a checkout")
        .label("Checkout")
        .placement(Placement::BottomStart)
        .open(d.open_menu == Some(CHECKOUT_MENU))
        .on_toggle(|s: &mut State| toggle_menu(s, CHECKOUT_MENU))
        .on_close(close_menu)
        .on_choose(move |s: &mut State, name: &str, _: &mut Tx| {
            let path = checkouts.iter().find(|c| c.name == name).map(|c| c.path.clone());
            if let Some(d) = &mut s.agents.dialog {
                d.open_menu = None;
                d.no_checkout = path.is_none();
                if path.is_some() {
                    d.checkout = path;
                }
            }
        })
        .build(k, menus);
    let model = model_field(s, d, k, menus);
    let worktree = Switch::new(d.worktree)
        .label("Work in a new worktree")
        .on_toggle(|s: &mut State| {
            if let Some(d) = &mut s.agents.dialog {
                d.worktree = !d.worktree;
            }
        })
        .build(k)
        .key("start-worktree");
    let standalone = d.ticket_key.is_empty();
    let notes = TextArea::new(&d.notes)
        .label(if standalone { "First prompt" } else { "Notes for the agent" })
        .placeholder(if standalone { "What the agent should do" } else { "What you already know, where to start, what to leave alone" })
        .auto_grow(3, 8)
        .width(None)
        .on_edit(|s: &mut State| &mut s.agents.dialog.as_mut().expect("dialog open while editing").notes)
        .on_key(|s: &mut State, ev: &rune::KeyEvent, _: &mut Tx| s.start_key(ev))
        .on_submit(|s: &mut State, _| s.start_agent())
        // An image or Finder's files on the clipboard attach rather than paste as text.
        .on_input_paste(|s: &mut State, content: &rune::ClipboardContent, _: &mut Tx| s.paste_attachments(content, AttachTo::Start))
        .trailing(attach_button(k))
        .build(k)
        .key("start-notes");
    let notes = match attachments(d, k) {
        Some(chips) => col().w_full().gap(8.0).child(notes).child(chips),
        None => notes,
    };
    let notes = match &d.attach_error {
        Some(e) => col().w_full().gap(6.0).child(notes).child(text(e.clone()).font(k.ty.small).color(red(k)).wrap()),
        None => notes,
    };
    // A file drag over the dialog lights the prompt it lands in.
    let notes = if d.drop_over { notes.radius(k.radius.sm).outline(2.0, 2.0, k.c.border_focus) } else { notes };
    let path = match current {
        _ if d.no_checkout => "A new empty folder of its own, with no repository. Settings › Checkouts purges these.".to_owned(),
        Some(c) => c.path.clone(),
        None => String::new(),
    };
    let start = button("Start").disabled(!s.can_start(d)).on_press(|s: &mut State| s.start_agent()).build(k).key("start-go");
    col()
        .w_full()
        .gap(14.0)
        .child(Field::new().label("Checkout").control(row().w_full().center_y().gap(8.0).child(el().grow(1.0).shrink().w(0.0).child(picker)).child(choose_folder_button(k))).suffix(path).build(k))
        .children(s.form.checkout_error.clone().map(|e| text(e).font(k.ty.small).color(red(k)).wrap()))
        .child(model)
        .children((!d.no_checkout).then(|| Field::new().label("Worktree").control(worktree).suffix("A fresh worktree of the checkout, so the checkout itself is left as it is.").build(k)))
        .child(if standalone {
            Field::new().label("Prompt").control(notes).suffix("Optional: without one the session opens empty, for you to write in its chat. Paste or drop images and files to attach them.").build(k)
        } else {
            Field::new().label("Notes").control(notes).suffix("Optional. The agent gets @junction-ticket with the ticket's link either way. Paste or drop images and files to attach them.").build(k)
        })
        .child(actions(vec![button("Cancel").on_press(close).build(k).key("start-cancel"), start]))
        // Files dropped anywhere on the dialog attach to the prompt.
        .on_drop_files(|s: &mut State, files: &[std::path::PathBuf], _: &mut Tx| {
            for path in files {
                s.attach_path(path, AttachTo::Start);
            }
        })
        .on_drop_hover(|s: &mut State, over, _: &mut Tx| {
            if let Some(d) = &mut s.agents.dialog {
                d.drop_over = over;
            }
        })
}

/// The prompt's "Attach files" button: a file dialog, its picks attached.
fn attach_button(k: &Kit) -> El {
    rune_kit::IconButton::new(&rune_kit::glyphs::PLUS)
        .variant(rune_kit::IconButtonVariant::GhostMuted)
        .label("Attach files")
        .help("Attach files")
        .on_press(|s: &mut State, tx: &mut Tx| {
            if let Some(d) = &mut s.agents.dialog {
                d.attach_error = None;
            }
            crate::chat::pick_attachments(tx, AttachTo::Start);
        })
        .build(k)
        .key("start-attach")
}

/// The prompt's attached files, each with a remove button. None when there are none.
fn attachments(d: &StartDialog, k: &Kit) -> Option<El> {
    if d.files.is_empty() && d.paths.is_empty() {
        return None;
    }
    let chip = |key: String, glyph: &'static rune::Icon, name: &str, help: String, on_remove: Box<dyn Fn(&mut StartDialog)>| {
        let remove = rune_kit::IconButton::new(&rune_kit::glyphs::CLOSE)
            .variant(rune_kit::IconButtonVariant::GhostMuted)
            .label(format!("Remove {name}"))
            .on_press(move |s: &mut State| {
                if let Some(d) = &mut s.agents.dialog {
                    on_remove(d);
                }
            })
            .build(k)
            .key(format!("{key}-remove"));
        row()
            .key(key)
            .gap(6.0)
            .center_y()
            .pl(8.0)
            .pr(2.0)
            .py(2.0)
            .max_w(220.0)
            .radius(k.radius.sm)
            .border(1.0, k.c.border_muted)
            .help(help)
            .child(rune::icon(glyph, 14.0).color(k.c.text_muted))
            .child(text(name.to_owned()).font(k.ty.small).color(k.c.text_base).truncate().shrink().min_w(0.0))
            .child(remove)
    };
    let mut r = row().key("start-attachments").w_full().wrap().gap(6.0);
    for f in &d.files {
        let id = session_view::images::identity(f);
        let glyph = if f.is_image() { &rune_kit::glyphs::FILE_IMAGE } else { &rune_kit::glyphs::FILE };
        let gone = id.clone();
        r = r.child(chip(format!("start-file-{id}"), glyph, &f.name, f.name.clone(), Box::new(move |d| d.files.retain(|f| session_view::images::identity(f) != gone))));
    }
    for p in &d.paths {
        let gone = p.path.clone();
        r = r.child(chip(format!("start-path-{}", p.path), &rune_kit::glyphs::FILE, &p.name, p.path.clone(), Box::new(move |d| d.paths.retain(|p| p.path != gone))));
    }
    Some(r)
}

/// Connect existing: the service's sessions to pick from, filtered by a search.
fn existing_fields(s: &State, d: &StartDialog, k: &Kit) -> El {
    let c = &k.c;
    let close = |s: &mut State| s.agents.dialog = None;
    let search = TextInput::new(&d.search)
        .label("Search sessions")
        .placeholder("Search by title or folder")
        .width(None)
        .on_edit(|s: &mut State| &mut s.agents.dialog.as_mut().expect("dialog open while editing").search)
        .on_submit(|s: &mut State, _| s.connect_agent())
        .build(k)
        .key("connect-search");
    let message = |m: String, color: Color| el_msg(m, color, k);
    let list: El = match &s.agents.service_sessions {
        None => row().gap(8.0).center_y().py(12.0).child(Spinner::new().size(14.0).build(k)).child(text("Listing sessions").font(k.ty.ui).color(c.text_muted)),
        Some(Err(e)) => message(format!("Couldn't list sessions: {e}"), red(k)),
        Some(Ok(_)) => {
            let found = s.connectable(d);
            if found.is_empty() {
                let why = if d.search.text.trim().is_empty() { "No sessions to connect: Junction already has every one" } else { "No sessions match" };
                message(why.to_owned(), c.text_faint)
            } else {
                found.into_iter().fold(
                    col().key("connect-sessions").w_full().max_h(280.0).gap(2.0).scroll(ScrollSpec { stick_bottom: false }),
                    |l, x| l.child(connect_row(x, d.picked.as_deref() == Some(x.id.as_str()), &d.ticket_key, s.now, k)),
                )
            }
        }
    };
    let picked = d.picked.is_some() && s.connectable(d).iter().any(|x| d.picked.as_deref() == Some(x.id.as_str()));
    let connect = button("Connect").disabled(!picked).on_press(|s: &mut State| s.connect_agent()).build(k).key("connect-go");
    col()
        .w_full()
        .gap(14.0)
        .child(
            Field::new()
                .label("Session")
                .control(col().w_full().gap(8.0).child(search).child(list))
                .suffix(format!("Shows under {} from now on. Nothing is sent to it.", d.ticket_key))
                .build(k),
        )
        .child(actions(vec![button("Cancel").on_press(close).build(k).key("start-cancel"), connect]))
}

fn el_msg(m: String, color: Color, k: &Kit) -> El {
    row().w_full().py(12.0).child(text(m).font(k.ty.ui).color(color).wrap())
}

/// One of the service's sessions: its title, then its folder and when it was last updated.
fn connect_row(x: &SessionInfo, picked: bool, ticket_key: &str, now: i64, k: &Kit) -> El {
    let c = &k.c;
    let title = if x.title.trim().is_empty() { "Untitled session".to_owned() } else { x.title.to_string() };
    let mut meta = folder_name(&x.directory);
    if x.updated > 0 {
        meta.push_str(&format!(" · {}", ago(now - x.updated / 1000)));
    }
    let names_ticket = x.title.to_lowercase().contains(&ticket_key.to_lowercase());
    let id = x.id.to_string();
    let row_ = col()
        .key(format!("connect-{}", x.id))
        .role("radio")
        .label(title.clone())
        .checked(picked)
        .w_full()
        .px(8.0)
        .py(6.0)
        .gap(2.0)
        .radius(k.radius.sm)
        .fill(if picked { c.layer_02 } else { Color::TRANSPARENT })
        .border(1.0, if picked { c.border_focus } else { Color::TRANSPARENT })
        .child(text(title).font(k.ty.ui).color(if names_ticket || picked { c.text_base } else { c.text_muted }).truncate())
        .child(text(meta).font(k.ty.small).color(c.text_faint).truncate())
        .on_press(move |s: &mut State| {
            if let Some(d) = &mut s.agents.dialog {
                d.picked = Some(id.clone());
            }
        });
    k.interactive(row_)
}

/// "3m ago", "5h ago", "2d ago".
fn ago(secs: i64) -> String {
    match secs / 60 {
        m if m < 1 => "just now".into(),
        m if m < 60 => format!("{m}m ago"),
        m if m < 60 * 24 => format!("{}h ago", m / 60),
        m => format!("{}d ago", m / (60 * 24)),
    }
}

fn toggle_menu(s: &mut State, menu: &'static str) {
    if let Some(d) = &mut s.agents.dialog {
        d.toggle(menu);
    }
}

fn close_menu(s: &mut State) {
    if let Some(d) = &mut s.agents.dialog {
        d.open_menu = None;
    }
}

/// Each model's label in the menu: its name, with its provider when another provider's model
/// has the same name (the menu answers with the label).
pub(crate) fn model_labels(models: &Models) -> Vec<String> {
    models
        .list
        .iter()
        .map(|m| {
            let shared = models.list.iter().filter(|o| o.name == m.name).count() > 1;
            if shared { format!("{} ({})", m.name, m.choice.provider) } else { m.name.clone() }
        })
        .collect()
}

/// The model menu, by provider, or why there isn't one.
fn model_field(s: &State, d: &StartDialog, k: &Kit, menus: &mut Vec<El>) -> El {
    let field = Field::new().label("Model");
    match &s.agents.models {
        None => return field.control(row().gap(8.0).center_y().child(Spinner::new().size(14.0).build(k)).child(text("Listing models").font(k.ty.ui).color(k.c.text_muted))).build(k),
        Some(Err(e)) => return field.control(text(format!("Couldn't list models: {e}")).font(k.ty.ui).color(red(k)).wrap()).suffix("Starts on OpenCode's default model.").build(k),
        Some(Ok(m)) if m.list.is_empty() => return field.control(text("OpenCode offers no models").font(k.ty.ui).color(k.c.text_muted)).suffix("Starts on OpenCode's default model.").build(k),
        Some(Ok(_)) => {}
    }
    let Some(Ok(offered)) = s.offered_models() else { return field.build(k) };
    let models = &offered;
    if models.list.is_empty() {
        let choose = button("Choose models").on_press(|s: &mut State| s.models_in_settings()).build(k).key("choose-models");
        return field.control(row().gap(10.0).center_y().child(text("Settings › Models hides every model").font(k.ty.ui).color(k.c.text_muted)).child(choose)).build(k);
    }
    let labels = model_labels(models);
    let options: Vec<(&str, &str)> = models.list.iter().zip(&labels).map(|(m, l)| (m.group.as_str(), l.as_str())).collect();
    let current = d.model.as_ref().and_then(|c| models.list.iter().position(|m| m.choice == *c)).map(|i| labels[i].as_str());
    let choices: Vec<(String, ModelChoice)> = labels.iter().cloned().zip(models.list.iter().map(|m| m.choice.clone())).collect();
    let picker = Select::grouped(MODEL_MENU, &options)
        .current(current)
        .placeholder("Pick a model")
        .label("Model")
        .placement(Placement::BottomStart)
        .open(d.open_menu == Some(MODEL_MENU))
        .on_toggle(|s: &mut State| toggle_menu(s, MODEL_MENU))
        .on_close(close_menu)
        .on_choose(move |s: &mut State, label: &str, _: &mut Tx| {
            let picked = choices.iter().find(|(l, _)| l == label).map(|(_, c)| c.clone());
            if let Some(d) = &mut s.agents.dialog {
                d.open_menu = None;
                d.model = picked;
            }
        })
        .build(k, menus);
    let suffix = d.model.as_ref().map(|m| format!("{}/{}", m.provider, m.id)).unwrap_or_else(|| "The next start picks this again.".into());
    field.control(picker).suffix(suffix).build(k)
}

/// "Choose folder…": any folder as the checkout, added to Settings' checkouts if it's new.
fn choose_folder_button(k: &Kit) -> El {
    button("Choose folder…")
        .help("Any folder: it's added to your checkouts")
        .on_press(|_: &mut State, tx: &mut rune::Tx| {
            let options = rune::FileDialogOptions { title: "Choose a checkout".into(), ..Default::default() };
            tx.open_folder(options, |s: &mut State, picked, _| match picked {
                Ok(Some(path)) => s.choose_folder(path),
                Ok(None) => {}
                Err(e) => s.form.checkout_error = Some(e.0),
            });
        })
        .build(k)
        .key("start-choose-folder")
}

/// The session menu's Delete… asking first: the session and its messages go from OpenCode for
/// good (its worktree stays), though its toast offers Undo for a few seconds.
pub fn delete_dialog(s: &State, k: &Kit, layer: &mut Vec<El>) {
    let Some(a) = s.agents.confirm_delete.as_deref().and_then(|id| s.agents.sessions.iter().find(|a| a.id == id)) else { return };
    let id = a.id.clone();
    let body = col()
        .w_full()
        .gap(12.0)
        .padding(16.0)
        .pt(0.0)
        .child(text(format!("“{}” and its messages are deleted from OpenCode. Its folder and any worktree stay.", a.short_title())).font(k.ty.body).color(k.c.text_base).wrap())
        .child(actions(vec![
            button("Cancel").on_press(|s: &mut State| s.agents.confirm_delete = None).build(k).key("delete-cancel"),
            button("Delete").variant(rune_kit::ButtonVariant::Danger).on_press(move |s: &mut State| s.delete_session(&id)).build(k).key("delete-confirm"),
        ]));
    Dialog::new("delete-session", "Delete session?").width(400.0).fit().open(true).on_close(|s: &mut State| s.agents.confirm_delete = None).child(body).build(k, layer);
}

fn actions(buttons: Vec<El>) -> El {
    buttons.into_iter().fold(row().w_full().justify_end().gap(8.0).pt(4.0), |r, b| r.child(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> State {
        let mut s = crate::init();
        crate::scene_opencode_detail(&mut s);
        s
    }

    fn session(id: &str, sent: bool, error: Option<&str>) -> AgentSession {
        AgentSession {
            id: id.into(),
            ticket_key: "LUM-268".into(),
            service: "mac.local".into(),
            checkout: "lumen".into(),
            directory: "/w/lumen".into(),
            worktree: false,
            title: "t".into(),
            created_at: 1,
            sent,
            error: error.map(String::from),
            owner: crate::model::Owner::User,
        }
    }

    #[test]
    fn starting_shows_until_the_session_is_recorded() {
        let mut s = state();
        s.open_start_agent("LUM-268");
        let d = s.agents.dialog.as_ref().unwrap();
        assert_eq!(d.checkout.as_deref(), Some("/Users/sam/work/lumen"), "the first checkout is picked");
        assert!(!d.worktree, "off until a start used one");
        s.start_agent();
        assert!(s.agents.dialog.is_none());
        assert_eq!(s.agents.starting, [("LUM-268".to_owned(), "lumen".to_owned())]);

        s.got_agent_sessions(2, vec![session("ses_1", false, None)]);
        assert!(s.agents.starting.is_empty());
        s.got_agent_sessions(1, Vec::new());
        assert_eq!(s.agents.sessions.len(), 1, "an older read doesn't undo a newer one");
    }

    #[test]
    fn a_standalone_session_starts_on_no_ticket_and_opens_its_chat() {
        let mut s = state();
        s.open_new_session();
        assert_eq!(s.agents.dialog.as_ref().unwrap().ticket_key, "", "no ticket");
        assert!(s.can_start(s.agents.dialog.as_ref().unwrap()), "a checkout is all it needs");
        s.start_agent();
        assert_eq!(s.agents.starting, [(String::new(), "lumen".to_owned())]);
        assert!(s.agents.open_standalone);

        let standalone = AgentSession { ticket_key: String::new(), ..session("ses_new", true, None) };
        s.got_agent_sessions(1, vec![standalone]);
        assert!(s.agents.starting.is_empty());
        assert_eq!(s.agents.live.chat.as_deref(), Some("ses_new"), "its chat opens: there's no ticket to find it under");
        assert!(s.inspector.is_open() && s.selected.is_none(), "in the side pane, alone");
        assert_eq!(s.agents.sessions[0].ticket(), None);
    }

    #[test]
    fn a_session_starts_without_a_checkout_in_a_folder_of_its_own() {
        let mut s = state();
        s.update_settings(|x| x.agent_worktree = true);
        s.open_new_session();
        let d = s.agents.dialog.as_mut().unwrap();
        assert!(!d.no_checkout, "a checkout first, when there's one");
        d.no_checkout = true;
        assert!(s.can_start(s.agents.dialog.as_ref().unwrap()));
        s.start_agent();
        assert_eq!(s.agents.starting, [(String::new(), "a new folder".to_owned())]);
        assert!(s.settings.agent_worktree, "no worktree was offered, so the choice stays");

        s.settings.checkouts.clear();
        s.open_start_agent("LUM-268");
        let d = s.agents.dialog.as_ref().unwrap();
        assert!(d.no_checkout && s.can_start(d), "with no checkouts, no checkout is picked and starts");
    }

    #[test]
    fn enter_in_the_prompt_starts_and_shift_enter_doesnt() {
        let key = |shift| rune::KeyEvent { key: rune::Key::Enter, mods: rune::Mods { shift, ..Default::default() } };
        let mut s = state();
        s.open_new_session();
        assert!(!s.start_key(&key(true)), "Shift+Enter is left to the field, a newline");
        assert!(s.agents.dialog.is_some());
        assert!(s.start_key(&key(false)));
        assert!(s.agents.dialog.is_none(), "started");
        assert_eq!(s.agents.starting, [(String::new(), "lumen".to_owned())]);
    }

    #[test]
    fn files_attach_to_the_dialogs_prompt_and_leave_with_it() {
        let mut s = state();
        s.open_new_session();
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let png = std::env::temp_dir().join(format!("junction-start-attach-{}.png", std::process::id()));
        std::fs::write(&png, b"\x89PNG\r\n\x1a\n").unwrap();
        s.attach_path(&png, AttachTo::Start);
        let _ = std::fs::remove_file(&png);
        s.attach_path(&dir.join("Cargo.toml"), AttachTo::Start);
        s.attach_path(&dir.join("Cargo.toml"), AttachTo::Start);
        s.attach_path(&dir.join("src"), AttachTo::Start);
        let d = s.agents.dialog.as_ref().unwrap();
        assert_eq!(d.files.len(), 1, "the image goes inline");
        assert_eq!(d.paths.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Cargo.toml"], "the rest by path, once, and not the folder");
        assert!(d.attach_error.as_deref().is_some_and(|e| e.contains("folder")));
        assert!(s.agents.live.files.is_empty() && s.agents.live.paths.is_empty(), "the chat's composer keeps its own");

        s.start_agent();
        assert!(s.agents.dialog.is_none(), "started with them");
        // A read finishing after the dialog closed goes nowhere.
        s.attached(AttachTo::Start, Err("late".into()));
        s.attached(AttachTo::Start, Ok(opencode_kit::model::Attachment::default()));
    }

    #[test]
    fn a_failed_standalone_start_doesnt_open_a_later_chat() {
        let mut s = state();
        s.open_new_session();
        s.start_agent();
        s.agent_failed(String::new(), "Couldn't start a session", "offline".into());
        assert!(!s.agents.open_standalone);
        assert_eq!(s.toasts.current().map(|t| (t.title.as_str(), t.description.as_deref())), Some(("Couldn't start a session", Some("offline"))));
    }

    #[test]
    fn the_worktree_choice_carries_to_the_next_start() {
        let mut s = state();
        s.open_start_agent("LUM-268");
        s.agents.dialog.as_mut().unwrap().worktree = true;
        s.start_agent();
        assert!(s.settings.agent_worktree);
        s.open_start_agent("LUM-268");
        assert!(s.agents.dialog.as_ref().unwrap().worktree, "on, as last time");

        // Turning it off and cancelling leaves the remembered choice alone.
        s.agents.dialog.as_mut().unwrap().worktree = false;
        s.agents.dialog = None;
        s.open_start_agent("LUM-268");
        assert!(s.agents.dialog.as_ref().unwrap().worktree);

        s.agents.dialog.as_mut().unwrap().worktree = false;
        s.start_agent();
        s.open_start_agent("LUM-268");
        assert!(!s.agents.dialog.as_ref().unwrap().worktree, "off, as last time");
    }

    fn choice(provider: &str, id: &str) -> ModelChoice {
        ModelChoice { provider: provider.into(), id: id.into() }
    }

    #[test]
    fn the_model_starts_as_opencodes_recent_one_then_as_last_started() {
        let mut s = state();
        s.open_start_agent("LUM-268");
        assert_eq!(s.agents.dialog.as_ref().unwrap().model, Some(choice("openai", "gpt-6.2-sol")), "OpenCode's recent model");
        s.agents.dialog.as_mut().unwrap().model = Some(choice("claude-agent", "opus"));
        s.start_agent();
        assert_eq!(s.settings.agent_model, Some(choice("claude-agent", "opus")));

        s.open_start_agent("LUM-268");
        assert_eq!(s.agents.dialog.as_ref().unwrap().model, Some(choice("claude-agent", "opus")), "as last time");

        // Picking another and cancelling leaves the remembered one alone.
        s.agents.dialog.as_mut().unwrap().model = Some(choice("opencode", "big-pickle"));
        s.agents.dialog = None;
        s.open_start_agent("LUM-268");
        assert_eq!(s.agents.dialog.as_ref().unwrap().model, Some(choice("claude-agent", "opus")));
    }

    #[test]
    fn the_dialog_offers_only_the_models_settings_shows() {
        let mut s = state();
        s.settings.model_visibility.insert("openai/gpt-6.2-sol".into(), false);
        s.open_start_agent("LUM-268");
        let offered = s.offered_models().unwrap().unwrap();
        let ids: Vec<&str> = offered.list.iter().map(|m| m.choice.id.as_str()).collect();
        assert_eq!(ids, ["gpt-6.2-astra", "opus", "sonnet", "big-pickle"], "not the hidden one, nor one hidden by default");
        assert_eq!(s.agents.dialog.as_ref().unwrap().model, None, "OpenCode's recent model is hidden, so nothing's preselected");

        s.settings.model_visibility.insert("openai/gpt-5.6-luna".into(), true);
        assert!(s.offered_models().unwrap().unwrap().has(&choice("openai", "gpt-5.6-luna")), "a model shown in Settings");

        // Every model hidden: no start, and a way to Settings › Models.
        s.settings.model_visibility = s.agents.models.as_ref().unwrap().as_ref().unwrap().list.iter().map(|m| (m.key(), false)).collect();
        s.agents.dialog.as_mut().unwrap().model = Some(choice("claude-agent", "opus"));
        assert!(!s.can_start(s.agents.dialog.as_ref().unwrap()), "a hidden model doesn't start");
        s.models_in_settings();
        assert!(s.agents.dialog.is_none() && s.settings_open);
        assert_eq!(s.form.page, SettingsPage::Models);
    }

    #[test]
    fn models_listed_after_the_dialog_opened_fill_in_its_default() {
        let mut s = state();
        s.agents.models = None;
        s.settings.agent_model = Some(choice("claude-agent", "sonnet"));
        s.open_start_agent("LUM-268");
        assert_eq!(s.agents.dialog.as_ref().unwrap().model, None);
        s.start_agent();
        assert!(s.agents.starting.is_empty(), "no start before the models are listed");

        s.got_models(Ok(crate::model_fixtures()));
        assert_eq!(s.agents.dialog.as_ref().unwrap().model, Some(choice("claude-agent", "sonnet")));
    }

    #[test]
    fn without_a_model_list_it_starts_on_the_default() {
        let mut s = state();
        s.got_models(Err("offline".into()));
        s.open_start_agent("LUM-268");
        s.start_agent();
        assert_eq!(s.agents.starting.len(), 1);
        assert_eq!(s.settings.agent_model, None, "nothing picked, nothing remembered");
    }

    #[test]
    fn disconnecting_drops_the_link_and_its_chat_at_once() {
        let mut s = state();
        s.agents.sessions = vec![session("ses_1", true, None), session("ses_2", true, None)];
        s.open_chat("ses_1");
        s.ask_disconnect("ses_1", DisconnectFrom::Widget);
        s.ask_disconnect("ses_1", DisconnectFrom::Widget);
        assert_eq!(s.agents.confirm_disconnect, None, "a second press closes the question");
        s.ask_disconnect("ses_1", DisconnectFrom::Chat);
        assert_eq!(s.agents.sessions.len(), 2, "asking disconnects nothing");
        s.disconnect_agent("ses_1");
        assert_eq!(s.agents.confirm_disconnect, None, "the question closes");
        assert_eq!(s.agents.sessions.iter().map(|x| x.id.as_str()).collect::<Vec<_>>(), ["ses_2"]);
        assert_eq!(s.agents.live.chat, None, "its chat closes");
        assert!(s.inspector.is_open(), "its ticket stays");
        assert_eq!(s.pane_chat().map(|a| a.id.as_str()), Some("ses_2"), "showing its other session");
    }

    #[test]
    fn disconnecting_a_standalone_session_closes_the_pane() {
        let mut s = state();
        s.agents.sessions = vec![AgentSession { ticket_key: String::new(), ..session("ses_1", true, None) }];
        s.open_chat("ses_1");
        assert!(s.inspector.is_open() && s.selected.is_none());
        s.disconnect_agent("ses_1");
        assert!(!s.inspector.is_open());
    }

    #[test]
    fn a_session_started_on_the_ticket_on_show_shows() {
        let mut s = state();
        s.agents.sessions = vec![session("ses_1", true, None)];
        assert!(s.shows_selected("LUM-268"));
        assert_eq!(s.pane_chat().map(|a| a.id.as_str()), Some("ses_1"));
        let newer = AgentSession { created_at: 10, ..session("ses_2", true, None) };
        s.got_agent_sessions(1, vec![newer, session("ses_1", true, None)]);
        assert_eq!(s.pane_chat().map(|a| a.id.as_str()), Some("ses_2"));
    }

    #[test]
    fn a_failed_start_replaces_the_last_error() {
        let mut s = state();
        s.agents.starting.push(("LUM-268".into(), "lumen".into()));
        s.agent_failed("LUM-268".into(), "Couldn't start a session", "offline".into());
        assert!(s.agents.starting.is_empty());
        assert_eq!(s.toasts.current().map(|t| t.title.as_str()), Some("Couldn't start a session on LUM-268"));
    }

    #[test]
    fn connect_existing_lists_unrecorded_sessions_ticket_first_and_records_the_pick() {
        let mut s = crate::init();
        crate::scene_start_agent_existing(&mut s);
        let d = s.agents.dialog.as_ref().unwrap();
        let ids: Vec<&str> = s.connectable(d).iter().map(|x| x.id.as_str()).collect();
        assert_eq!(ids, ["ses_s2", "ses_s1", "ses_s3", "ses_s4"], "the ticket's first, ses_t2 already recorded");

        s.agents.dialog.as_mut().unwrap().search = TextEdit::new("lumen-docs");
        let d = s.agents.dialog.as_ref().unwrap();
        assert_eq!(s.connectable(d).iter().map(|x| x.id.as_str()).collect::<Vec<_>>(), ["ses_s3"], "the search matches folders too");
        s.connect_agent();
        assert!(s.agents.dialog.is_some(), "the pick (ses_s2) is filtered out: nothing to connect");

        s.agents.dialog.as_mut().unwrap().search = TextEdit::new("");
        s.connect_agent();
        assert!(s.agents.dialog.is_none());
    }

    #[test]
    fn switching_to_connect_existing_lists_the_sessions_afresh() {
        let mut s = state();
        s.open_start_agent("LUM-268");
        s.agents.service_sessions = Some(Ok(vec![]));
        s.set_start_mode(StartMode::Existing);
        assert!(s.agents.service_sessions.is_none(), "listing again");
        assert_eq!(s.agents.dialog.as_ref().unwrap().mode, StartMode::Existing);
    }

    #[test]
    fn with_no_checkouts_it_starts_in_a_new_folder() {
        let mut s = state();
        s.settings.checkouts.clear();
        s.open_start_agent("LUM-268");
        s.start_agent();
        assert_eq!(s.agents.starting, [("LUM-268".to_owned(), "a new folder".to_owned())]);
    }

    #[test]
    fn an_unsent_session_at_launch_was_interrupted_and_can_send_again() {
        let mut s = state();
        s.agents = Agents::loaded(vec![session("ses_1", false, None), session("ses_2", true, None)]);
        assert_eq!(s.agents.sessions[0].error.as_deref(), Some(INTERRUPTED));
        assert_eq!(s.agents.sessions[1].error, None);
        s.resend_first_prompt("ses_1");
        assert_eq!(s.agents.sessions[0].error, None, "shows as sending");
        s.resend_first_prompt("ses_2");
        assert!(s.agents.sessions[1].sent, "a sent session isn't sent again");
    }
}
