//! Starting OpenCode agents from a ticket: the Start agent dialog (checkout, worktree, notes, or
//! an existing session to connect instead), and the ticket's agent sessions in its detail pane. The sync worker does the work
//! (`sync::Command::StartAgent`); see `sources::opencode`.

use opencode_kit::model::SessionInfo;
use rune::{Color, El, ScrollSpec, TextEdit, Tx, col, row, text};
use rune_kit::{Dialog, Field, Kit, SegmentedControl, Select, Spinner, Switch, TextArea, TextInput};

use crate::State;
use crate::model::AgentSession;
use crate::setup::SettingsTab;
use crate::settings::ModelChoice;
use crate::sources::opencode::{ConnectRequest, Models, StartRequest};
use crate::sync::Command;
use crate::view::{button, red};

/// The ticket's agents: recorded sessions, starts in flight and why one failed.
#[derive(Default)]
pub struct Agents {
    /// Every recorded session, newest first (`store::agent_sessions`).
    pub sessions: Vec<AgentSession>,
    /// Starts in flight: ticket key and what it's starting in ("cas-shield, new worktree").
    pub starting: Vec<(String, String)>,
    /// Ticket key and why its last start failed.
    pub start_errors: Vec<(String, String)>,
    pub dialog: Option<StartDialog>,
    /// The service's models, as last listed (each dialog asks again). None until it answered.
    pub models: Option<Result<Models, String>>,
    /// The service's sessions, as last listed for Connect existing (each switch to it asks
    /// again). None until it answered.
    pub service_sessions: Option<Result<Vec<SessionInfo>, String>>,
    /// Live status, requests, the focused transcript and their controls (`agent_live`).
    pub live: crate::agent_live::AgentLive,
    /// The session the delete confirmation asks about.
    pub confirm_delete: Option<String>,
    /// Sessions being deleted.
    pub deleting: Vec<String>,
    /// Session and why deleting it failed.
    pub delete_errors: Vec<(String, String)>,
    /// Commits the sessions' agents suggested (`commits.rs`).
    pub commits: crate::commits::Commits,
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
    pub worktree: bool,
    /// None until the models are listed (or when none fits).
    pub model: Option<ModelChoice>,
    pub notes: TextEdit,
    /// The `Select` that's open: `CHECKOUT_MENU` or `MODEL_MENU`.
    pub open_menu: Option<&'static str>,
}

const CHECKOUT_MENU: &str = "start-checkout";
pub(crate) const MODEL_MENU: &str = "start-model";

impl StartDialog {
    fn toggle(&mut self, menu: &'static str) {
        self.open_menu = if self.open_menu == Some(menu) { None } else { Some(menu) };
    }
}

impl State {
    pub fn open_start_agent(&mut self, ticket_key: &str) {
        let checkout = self.settings.checkouts.first().map(|c| c.path.clone());
        let worktree = self.settings.agent_worktree;
        let model = self.default_model();
        self.agents.dialog = Some(StartDialog {
            ticket_key: ticket_key.to_owned(),
            mode: StartMode::New,
            search: TextEdit::new(""),
            picked: None,
            checkout,
            worktree,
            model,
            notes: TextEdit::new(""),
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
    /// records (under any ticket), ones naming the ticket first, then by last update, filtered by
    /// the search's words over title and folder.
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
        self.agents.start_errors.retain(|(k, _)| *k != ticket_key);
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
    fn offered_models(&self) -> Option<Result<Models, String>> {
        self.agents.models.as_ref().map(|r| r.as_ref().map(|m| m.shown(&self.settings.model_visibility)).map_err(Clone::clone))
    }

    /// The service listed its models: an open dialog keeps its pick if still offered, else
    /// takes the default.
    pub fn got_models(&mut self, models: Result<Models, String>) {
        self.agents.models = Some(models);
        let fallback = self.default_model();
        let Some(Ok(models)) = self.offered_models() else { return };
        if let Some(d) = &mut self.agents.dialog
            && !d.model.as_ref().is_some_and(|m| models.has(m))
        {
            d.model = fallback;
        }
    }

    /// Starts the dialog's agent and closes it.
    /// Whether the dialog has what a start needs: a checkout, and a model unless the service
    /// couldn't list any (then its default).
    fn can_start(&self, d: &StartDialog) -> bool {
        let checkout = self.settings.checkouts.iter().any(|c| Some(&c.path) == d.checkout.as_ref());
        let model = match (&self.agents.models, self.offered_models()) {
            (None, _) => false,
            (_, Some(Ok(m))) if !m.list.is_empty() => d.model.as_ref().is_some_and(|c| m.has(c)),
            // The service lists models but Settings › Models hides them all.
            (Some(Ok(all)), _) if !all.list.is_empty() => false,
            _ => true,
        };
        checkout && model
    }

    pub fn start_agent(&mut self) {
        if !self.agents.dialog.as_ref().is_some_and(|d| self.can_start(d)) {
            return;
        }
        let Some(d) = self.agents.dialog.take() else { return };
        let Some(ticket) = self.tickets.iter().find(|t| t.key == d.ticket_key).cloned() else { return };
        let Some(checkout) = self.settings.checkouts.iter().find(|c| Some(&c.path) == d.checkout.as_ref()).cloned() else { return };
        // The next start defaults to this one's choices; a cancelled dialog doesn't count.
        let model = d.model.clone();
        self.update_settings(|s| {
            s.agent_worktree = d.worktree;
            if model.is_some() {
                s.agent_model = model;
            }
        });
        let label = if d.worktree { format!("{}, new worktree", checkout.name) } else { checkout.name.clone() };
        self.agents.start_errors.retain(|(k, _)| *k != ticket.key);
        self.agents.starting.push((ticket.key.clone(), label));
        let req = StartRequest { ticket, checkout, worktree: d.worktree, instructions: d.notes.text.clone(), model: d.model.clone() };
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

    /// The worker recorded a session or a first prompt's result. A newly recorded session ends
    /// its ticket's start in flight.
    pub fn got_agent_sessions(&mut self, sessions: Vec<AgentSession>) {
        let known: Vec<&str> = self.agents.sessions.iter().map(|s| s.id.as_str()).collect();
        let added: Vec<String> = sessions.iter().filter(|s| !known.contains(&s.id.as_str())).map(|s| s.ticket_key.clone()).collect();
        for key in added {
            if let Some(i) = self.agents.starting.iter().position(|(k, _)| *k == key) {
                self.agents.starting.remove(i);
            }
        }
        self.agents.deleting.retain(|id| sessions.iter().any(|s| s.id == *id));
        // A deleted session's chat goes with it.
        let live = &mut self.agents.live;
        if live.chat.as_ref().is_some_and(|id| !sessions.iter().any(|s| s.id == *id)) {
            live.chat = None;
            live.pane.set_open(false);
        }
        self.agents.sessions = sessions;
        self.watch_agents();
    }

    /// Deletes the session the confirmation asked about, in OpenCode and here.
    fn delete_agent(&mut self) {
        let Some(id) = self.agents.confirm_delete.take() else { return };
        if self.agents.deleting.contains(&id) {
            return;
        }
        self.agents.delete_errors.retain(|(s, _)| *s != id);
        self.agents.deleting.push(id.clone());
        self.send(Command::DeleteAgent(id));
    }

    pub fn agent_delete_failed(&mut self, session: String, error: String) {
        self.agents.deleting.retain(|id| *id != session);
        self.agents.delete_errors.retain(|(s, _)| *s != session);
        self.agents.delete_errors.push((session, error));
    }

    pub fn agent_start_failed(&mut self, ticket_key: String, error: String) {
        if let Some(i) = self.agents.starting.iter().position(|(k, _)| *k == ticket_key) {
            self.agents.starting.remove(i);
        }
        self.agents.start_errors.retain(|(k, _)| *k != ticket_key);
        self.agents.start_errors.push((ticket_key, error));
    }

    /// From the dialog with no checkouts: Settings, on Connections where checkouts are added.
    fn checkouts_in_settings(&mut self) {
        self.agents.dialog = None;
        self.form.tab = SettingsTab::Connections;
        self.open_settings();
    }

    /// From the dialog with every model hidden: Settings › Models.
    fn models_in_settings(&mut self) {
        self.agents.dialog = None;
        self.form.tab = SettingsTab::Models;
        self.open_settings();
    }
}

/// "Start agent" in the ticket's detail.
pub fn start_button(key: &str, k: &Kit) -> El {
    let key_ = key.to_owned();
    button("Start agent").on_press(move |s: &mut State| s.open_start_agent(&key_)).build(k).key("start-agent")
}

/// The ticket's agent sessions, starts in flight and the last failed start. Nothing when none.
pub fn sessions(s: &State, ticket_key: &str, k: &Kit) -> Option<El> {
    let c = &k.c;
    let mine: Vec<&AgentSession> = s.agents.sessions.iter().filter(|x| x.ticket_key == ticket_key).collect();
    let starting: Vec<&String> = s.agents.starting.iter().filter(|(t, _)| t == ticket_key).map(|(_, l)| l).collect();
    let failed = s.agents.start_errors.iter().find(|(t, _)| t == ticket_key).map(|(_, e)| e);
    if mine.is_empty() && starting.is_empty() && failed.is_none() {
        return None;
    }
    let mut list = col().key("agent-sessions").w_full().gap(8.0).child(text("Agents").font(k.ty.small).color(c.text_faint));
    for label in starting {
        list = list.child(
            card(row().gap(8.0).center_y().child(Spinner::new().size(14.0).build(k)).child(text(format!("Starting in {label}")).font(k.ty.ui).color(c.text_muted)), k),
        );
    }
    if let Some(err) = failed {
        list = list.child(text(format!("Couldn't start: {err}")).font(k.ty.small).color(red(k)).wrap());
    }
    for sess in mine {
        list = list.child(session_card(s, sess, k));
    }
    Some(list)
}

fn card(body: El, k: &Kit) -> El {
    col().w_full().padding(8.0).gap(6.0).radius(k.radius.sm).border(1.0, k.c.border_muted).child(body)
}

fn session_card(s: &State, sess: &AgentSession, k: &Kit) -> El {
    let c = &k.c;
    let place = if sess.worktree { format!("{} · worktree {}", sess.checkout, folder_name(&sess.directory)) } else { sess.checkout.clone() };
    let deleting = s.agents.deleting.contains(&sess.id);
    let id = sess.id.clone();
    let delete = rune_kit::IconButton::new(&rune_kit::glyphs::CLOSE)
        .variant(rune_kit::IconButtonVariant::GhostMuted)
        .label("Delete session")
        .help(if deleting { "Deleting" } else { "Delete session" })
        .disabled(deleting)
        .on_press(move |s: &mut State| s.agents.confirm_delete = Some(id.clone()))
        .build(k)
        .key(format!("delete-{}", sess.id));
    let head = row()
        .w_full()
        .items_start()
        .gap(8.0)
        .child(text(format!("OpenCode · {place}")).font(k.ty.ui).color(c.text_base).wrap().grow(1.0).shrink().w(0.0))
        .child(delete);
    let mut body = col().key(format!("agent-{}", sess.id)).w_full().gap(4.0).child(head);
    if let Some((_, e)) = s.agents.delete_errors.iter().find(|(id, _)| *id == sess.id) {
        body = body.child(text(format!("Couldn't delete: {e}")).font(k.ty.small).color(red(k)).wrap());
    }
    if sess.sent {
        return card(body.child(crate::agent_live::live_body(s, sess, k)), k);
    }
    let (state, color) = match &sess.error {
        Some(e) => (format!("First prompt didn't send: {e}"), red(k)),
        None => ("Sending the first prompt".to_owned(), c.text_muted),
    };
    body = body.child(text(state).font(k.ty.small).color(color).wrap());
    if sess.error.is_some() {
        let id = sess.id.clone();
        body = body.child(row().pt(2.0).child(button("Send again").on_press(move |s: &mut State| s.resend_first_prompt(&id)).build(k).key(format!("resend-{}", sess.id))));
    }
    card(body, k)
}

fn folder_name(path: &str) -> String {
    std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_owned())
}

/// Asks before deleting a session: it goes from OpenCode too, which can't be undone.
pub fn delete_dialog(s: &State, k: &Kit, layer: &mut Vec<El>) {
    let Some(sess) = s.agents.confirm_delete.as_deref().and_then(|id| s.agents.sessions.iter().find(|x| x.id == id)) else { return };
    let close = |s: &mut State| s.agents.confirm_delete = None;
    let mut what = "Deletes it in OpenCode as well, with its messages. This can't be undone.".to_owned();
    if sess.worktree {
        what.push_str(&format!(" Its worktree stays at {}.", sess.directory));
    }
    let body = col()
        .w_full()
        .gap(14.0)
        .padding(16.0)
        .pt(0.0)
        .child(text(what).font(k.ty.ui).color(k.c.text_muted).wrap())
        .child(actions(vec![
            button("Cancel").on_press(close).build(k).key("delete-cancel"),
            button("Delete").on_press(|s: &mut State| s.delete_agent()).build(k).key("delete-confirm"),
        ]));
    Dialog::new("delete-agent", "Delete this session?").description(sess.title.clone()).width(460.0).fit().open(true).on_close(close).child(body).build(k, layer);
}

/// The Start agent dialog, when open. Its checkout menu goes above it in `layer`.
pub fn dialog(s: &State, k: &Kit, layer: &mut Vec<El>) {
    let Some(d) = &s.agents.dialog else { return };
    let close = |s: &mut State| s.agents.dialog = None;
    let summary = s.tickets.iter().find(|t| t.key == d.ticket_key).map(|t| t.summary.clone()).unwrap_or_default();
    let dialog = Dialog::new("start-agent", format!("Start an agent on {}", d.ticket_key)).description(summary).width(520.0).fit().open(true).on_close(close);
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

/// New session: checkout, model, worktree and notes, or where to add checkouts when there are none.
fn new_fields(s: &State, d: &StartDialog, k: &Kit, menus: &mut Vec<El>) -> El {
    let close = |s: &mut State| s.agents.dialog = None;
    if s.settings.checkouts.is_empty() {
        col()
            .w_full()
            .gap(14.0)
            .child(text("Agents work in a local checkout. Add the ones you use in Settings, under OpenCode.").font(k.ty.ui).color(k.c.text_muted).wrap())
            .child(actions(vec![button("Cancel").on_press(close).build(k).key("start-cancel"), button("Add checkouts").on_press(|s: &mut State| s.checkouts_in_settings()).build(k).key("start-add-checkouts")]))
    } else {
        let labels: Vec<String> = s.settings.checkouts.iter().map(|c| c.name.clone()).collect();
        let current = s.settings.checkouts.iter().find(|c| Some(&c.path) == d.checkout.as_ref());
        let checkouts = s.settings.checkouts.clone();
        let picker = Select::new(CHECKOUT_MENU, &labels)
            .current(current.map(|c| c.name.as_str()))
            .placeholder("Pick a checkout")
            .label("Checkout")
            .open(d.open_menu == Some(CHECKOUT_MENU))
            .on_toggle(|s: &mut State| toggle_menu(s, CHECKOUT_MENU))
            .on_close(close_menu)
            .on_choose(move |s: &mut State, name: &str, _: &mut Tx| {
                let path = checkouts.iter().find(|c| c.name == name).map(|c| c.path.clone());
                if let Some(d) = &mut s.agents.dialog {
                    d.open_menu = None;
                    d.checkout = path;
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
        let notes = TextArea::new(&d.notes)
            .label("Notes for the agent")
            .placeholder("What you already know, where to start, what to leave alone")
            .auto_grow(3, 8)
            .width(None)
            .on_edit(|s: &mut State| &mut s.agents.dialog.as_mut().expect("dialog open while editing").notes)
            .build(k)
            .key("start-notes");
        let path = current.map(|c| c.path.clone()).unwrap_or_default();
        let start = button("Start").disabled(!s.can_start(d)).on_press(|s: &mut State| s.start_agent()).build(k).key("start-go");
        col()
            .w_full()
            .gap(14.0)
            .child(Field::new().label("Checkout").control(picker).suffix(path).build(k))
            .child(model)
            .child(Field::new().label("Worktree").control(worktree).suffix("A fresh worktree of the checkout, so the checkout itself is left as it is.").build(k))
            .child(Field::new().label("Notes").control(notes).suffix("Optional. The agent gets the ticket and your /ticket steps either way.").build(k))
            .child(actions(vec![button("Cancel").on_press(close).build(k).key("start-cancel"), start]))
    }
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
    let picked = d.picked.is_some() && s.connectable(d).iter().any(|x| Some(&x.id) == d.picked.as_ref());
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
    let title = if x.title.trim().is_empty() { "Untitled session".to_owned() } else { x.title.clone() };
    let mut meta = folder_name(&x.directory);
    if x.updated > 0 {
        meta.push_str(&format!(" · {}", ago(now - x.updated / 1000)));
    }
    let names_ticket = x.title.to_lowercase().contains(&ticket_key.to_lowercase());
    let id = x.id.clone();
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
fn model_labels(models: &Models) -> Vec<String> {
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

        s.got_agent_sessions(vec![session("ses_1", false, None)]);
        assert!(s.agents.starting.is_empty());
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
        assert_eq!(s.form.tab, SettingsTab::Models);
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
    fn deleting_asks_first_then_drops_the_session_and_its_chat() {
        let mut s = state();
        s.agents.sessions = vec![session("ses_1", true, None), session("ses_2", true, None)];
        s.open_chat("ses_1");
        s.agents.confirm_delete = Some("ses_1".into());
        s.delete_agent();
        assert_eq!(s.agents.confirm_delete, None);
        assert_eq!(s.agents.deleting, ["ses_1"]);

        // A failure leaves it listed, with why.
        s.agent_delete_failed("ses_1".into(), "offline".into());
        assert!(s.agents.deleting.is_empty());
        assert_eq!(s.agents.delete_errors, [("ses_1".to_owned(), "offline".to_owned())]);

        s.agents.confirm_delete = Some("ses_1".into());
        s.delete_agent();
        assert!(s.agents.delete_errors.is_empty());
        s.got_agent_sessions(vec![session("ses_2", true, None)]);
        assert!(s.agents.deleting.is_empty());
        assert_eq!(s.agents.live.chat, None, "its chat closes");
        assert!(!s.agents.live.pane.is_open());
    }

    #[test]
    fn a_failed_start_replaces_the_last_error() {
        let mut s = state();
        s.agents.starting.push(("LUM-268".into(), "lumen".into()));
        s.agent_start_failed("LUM-268".into(), "offline".into());
        s.agent_start_failed("LUM-268".into(), "still offline".into());
        assert!(s.agents.starting.is_empty());
        assert_eq!(s.agents.start_errors, [("LUM-268".to_owned(), "still offline".to_owned())]);
        s.open_start_agent("LUM-268");
        s.start_agent();
        assert!(s.agents.start_errors.is_empty(), "starting again clears it");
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
    fn no_checkout_no_start() {
        let mut s = state();
        s.settings.checkouts.clear();
        s.open_start_agent("LUM-268");
        s.start_agent();
        assert!(s.agents.starting.is_empty());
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
