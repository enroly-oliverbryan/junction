//! A session's terminals, as tabs in the pane beside its chat (the review's pane: Review first,
//! then a tab per terminal), drawn by OpenCode Desktop's terminal surface
//! (`opencode-feature-terminal-surface`: Ghostty's VT core, find, links, the paste guard, quoting
//! a selection) with `State` as its `TerminalSurfaceHost`.
//!
//! The shells are the OpenCode service's persistent PTYs, kept per session on the server: they
//! run on while the chat is elsewhere and through Junction's restarts (each reattaches and
//! replays), until their tab is closed or their session deleted (`opencode::delete_on`). ⌃`
//! shows or hides the session's terminal, starting one when it has none; the strip's + starts
//! another, and ▶ Run starts its checkout's Run command (Settings › Checkouts,
//! `Settings::run_commands`). Every shell Junction starts has `JUNCTION_PORT` set: a port of the
//! session's own from 3100 up, picked when its first terminal starts and kept in the store's
//! `session_ports`, so dev servers in different worktrees don't fight over one.
//!
//! The ports a session serves are read from its terminals' output (`localhost:3104`,
//! `127.0.0.1:5173`) and its `JUNCTION_PORT`, and shown while a connect to them answers
//! (`probe`, every few seconds): a link each in the pane's strip and the ticket's header, and a
//! pill on its board card and widget row, opening it in the browser.
//!
//! Agents read the terminals through the `junction` MCP's `read_terminal`
//! (`sources/terminal_tool.rs`), and a selection in one is quoted into the composer as the
//! chat's own are (`quotes.rs`).

use std::cell::Cell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::net::{SocketAddr, TcpStream};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use opencode_feature_annotations::quote::{self, comment};
use opencode_feature_terminal_surface::{
    self as surface, ContextMenuEntry, ContextMenuPick, ContextMenuSpec, PaneTarget, TerminalJob, TerminalPane, TerminalReply,
    TerminalSurfaceHost, calls, ops, panel_key,
};
use opencode_kit::client::Server;
use opencode_kit::persistent_pty::{PersistentPtyInfo, TerminalCreate};
use opencode_ui::palette::Pal;
use opencode_ui::popup;
use rune::{Color, Cx, El, Icon, Ime, KeyEvent, PointerPress, Tx, el, icon, row, text};
use rune_kit::{IconButton, IconButtonVariant, Kit, glyphs};

use crate::State;

/// The first port `JUNCTION_PORT` takes, and how many after it.
pub const PORT_FROM: u16 = 3100;
const PORT_SPAN: u16 = 900;
/// How often the ports a session may serve are tried.
const PROBE_EVERY: Duration = Duration::from_secs(3);
/// How long a try gets: a port on this Mac answers at once or not at all.
const PROBE_TIMEOUT: Duration = Duration::from_millis(120);
const STRIP_H: f32 = 40.0;

/// Desktop's terminal mark: a prompt.
pub static TERMINAL: Icon = Icon {
    name: "junction-terminal",
    view: 16.0,
    body: r#"<path d="M2.5 3.5H13.5V12.5H2.5V3.5Z" stroke="currentColor" stroke-linejoin="round" fill="none"/><path d="M5 6.5L7 8L5 9.5M8.5 10H11" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
/// Run: a play triangle.
pub(crate) static RUN: Icon = Icon {
    name: "junction-run",
    view: 16.0,
    body: r#"<path d="M5 3.5L12.5 8L5 12.5V3.5Z" stroke="currentColor" stroke-linejoin="round" fill="none"/>"#,
};
/// A served port: a globe.
static GLOBE: Icon = Icon {
    name: "junction-globe",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="5.5" stroke="currentColor" fill="none"/><path d="M2.5 8H13.5M8 2.5C9.6 4 10.3 6 10.3 8S9.6 12 8 13.5C6.4 12 5.7 10 5.7 8S6.4 4 8 2.5Z" stroke="currentColor" stroke-linejoin="round" fill="none"/>"#,
};

/// What the pane beside the chat shows: the review, or one of the session's terminals by id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tab {
    Review,
    Terminal(String),
}

enum Reply {
    /// The surface's own server calls (list, rename, remove).
    Job(TerminalReply),
    /// A terminal Junction started (`State::new_terminal`): `run` is typed into it once there.
    Started { session: String, run: Option<String>, result: Result<PersistentPtyInfo, String> },
    /// The ports that answered, by session.
    Probed(HashMap<String, Vec<u16>>),
}

pub struct Terminals {
    /// The surface's state: every session's terminals, by workspace key.
    pub pane: TerminalPane,
    /// The tab each session's pane shows, as last picked.
    pub tabs: HashMap<String, Tab>,
    replies: (mpsc::Sender<Reply>, mpsc::Receiver<Reply>),
    /// Each session's `JUNCTION_PORT`, from the store's `session_ports`.
    pub ports: HashMap<String, u16>,
    /// The local ports read from each session's terminals' output.
    pub seen: HashMap<String, BTreeSet<u16>>,
    /// The ports answering, by session, as last tried.
    pub serving: HashMap<String, Vec<u16>>,
    /// Each terminal's output as last read for ports, by the bytes written to it.
    scanned: HashMap<String, u64>,
    probing: bool,
    probed_at: Option<Instant>,
    /// Sessions a terminal is being started for.
    pub starting: HashSet<String>,
    /// A ⌃` that waits on the session's terminals being listed.
    toggle_after_list: Option<String>,
    /// The terminal's body as last laid out, and the window's scale, for its grid.
    pub size: Cell<(f32, f32)>,
    pub scale: Cell<f32>,
}

impl Default for Terminals {
    fn default() -> Self {
        Terminals {
            pane: TerminalPane::default(),
            tabs: HashMap::new(),
            replies: mpsc::channel(),
            ports: HashMap::new(),
            seen: HashMap::new(),
            serving: HashMap::new(),
            scanned: HashMap::new(),
            probing: false,
            probed_at: None,
            starting: HashSet::new(),
            toggle_after_list: None,
            size: Cell::new((0.0, 0.0)),
            scale: Cell::new(2.0),
        }
    }
}

/// A terminal's id and title.
pub struct Listed {
    pub id: String,
    pub title: String,
}

impl State {
    /// The session the pane beside the chat belongs to: the chat's (its root while a subagent's
    /// page shows).
    pub(crate) fn panel_session(&self) -> Option<&str> {
        self.pane_chat().map(|a| a.id.as_str())
    }

    /// The pane beside the chat is open (the review or a terminal), for its session alone.
    pub(crate) fn panel_open(&self) -> bool {
        self.panel_session().is_some_and(|sid| self.review.open.contains(sid))
    }

    /// Whether session `sid` has a review to show: a repository to read changes from.
    pub(crate) fn has_review(&self, sid: &str) -> bool {
        self.agents.sessions.iter().find(|a| a.id == sid).is_some_and(|a| !a.no_checkout())
    }

    /// Session `sid`'s terminals, in the strip's order.
    pub(crate) fn session_terminals(&self, sid: &str) -> Vec<Listed> {
        let wk = ops::terminal_workspace_key_for_session(self, sid);
        self.terminals.pane.workspaces.get(&wk).map_or_else(Vec::new, |ws| ws.tabs.iter().map(|t| Listed { id: t.id.clone(), title: t.display_title() }).collect())
    }

    /// The tab session `sid`'s pane shows: the one picked while it's there, else the review (with
    /// a repository), else its first terminal. None: nothing to show.
    pub(crate) fn panel_tab(&self, sid: &str) -> Option<Tab> {
        let terms = self.session_terminals(sid);
        let review = self.has_review(sid);
        match self.terminals.tabs.get(sid) {
            Some(Tab::Terminal(id)) if terms.iter().any(|t| &t.id == id) => Some(Tab::Terminal(id.clone())),
            _ if review => Some(Tab::Review),
            _ => terms.first().map(|t| Tab::Terminal(t.id.clone())),
        }
    }

    /// The terminal on show beside the chat, by id.
    pub(crate) fn terminal_shown(&self) -> Option<String> {
        if !self.panel_open() || !self.inspector.is_open() {
            return None;
        }
        match self.panel_tab(self.panel_session()?)? {
            Tab::Terminal(id) => Some(id),
            Tab::Review => None,
        }
    }

    /// Shows `tab` in session `sid`'s pane, opening it.
    pub(crate) fn show_panel_tab(&mut self, sid: &str, tab: Tab) {
        self.terminals.tabs.insert(sid.to_owned(), tab);
        if self.review.open.insert(sid.to_owned()) && !self.inspector.is_open() {
            self.inspector.set_open(true);
        }
    }

    /// Closes the pane beside the chat.
    pub(crate) fn close_panel(&mut self) {
        if let Some(sid) = self.panel_session().map(str::to_owned) {
            self.review.open.remove(&sid);
        }
    }

    /// ⌃`: hides the session's terminal while it shows; else shows it, starting one when the
    /// session has none.
    pub(crate) fn toggle_terminal(&mut self, tx: &mut Tx) {
        let Some(sid) = self.panel_session().map(str::to_owned) else { return };
        if self.terminal_shown().is_some() {
            self.close_panel();
            return;
        }
        let wk = ops::terminal_workspace_key_for_session(self, &sid);
        surface::ensure_terminal_workspace_hydrated(self, &wk);
        if calls::listing(self, &wk) {
            self.terminals.toggle_after_list = Some(sid);
            return;
        }
        let terms = self.session_terminals(&sid);
        let picked = match self.terminals.tabs.get(&sid) {
            Some(Tab::Terminal(id)) if terms.iter().any(|t| &t.id == id) => Some(id.clone()),
            _ => terms.first().map(|t| t.id.clone()),
        };
        match picked {
            Some(id) => self.select_terminal(&sid, &id, tx),
            None => self.new_terminal(false, tx),
        }
    }

    /// Shows terminal `id` of `sid` and gives it the keyboard.
    pub(crate) fn select_terminal(&mut self, sid: &str, id: &str, tx: &mut Tx) {
        tx.instant();
        self.show_panel_tab(sid, Tab::Terminal(id.to_owned()));
        ops::select_session_terminal(self, sid, id, true);
        self.agents.live.composer.focused = false;
    }

    /// The Run command of `sid`'s checkout, if it has one.
    pub(crate) fn run_command(&self, sid: &str) -> Option<&str> {
        let a = self.agents.sessions.iter().find(|a| a.id == sid)?;
        self.settings.run_commands.get(&a.checkout).map(String::as_str).filter(|r| !r.trim().is_empty())
    }

    /// Starts a terminal in the chat's session, in its folder with its `JUNCTION_PORT`: a shell,
    /// or with `run` its checkout's Run command in one. Its tab shows once the service started it.
    pub(crate) fn new_terminal(&mut self, run: bool, tx: &mut Tx) {
        let Some(a) = self.pane_chat().cloned() else { return };
        let command = if run {
            match self.run_command(&a.id) {
                Some(c) => Some(c.to_owned()),
                None => {
                    self.toast_fail(format!("{} has no Run command", a.checkout), "Set one in Settings › Checkouts.");
                    return;
                }
            }
        } else {
            None
        };
        let wk = ops::terminal_workspace_key_for_session(self, &a.id);
        let Some(server) = self.menus_server() else {
            // Scenes and tests: a recorded shell of the surface's own.
            if let Some(id) = ops::new_terminal_in(self, &wk, calls::After::Nothing) {
                self.select_terminal(&a.id, &id, tx);
            }
            return;
        };
        if !self.terminals.starting.insert(a.id.clone()) {
            return;
        }
        surface::ensure_terminal_workspace_hydrated(self, &wk);
        let port = self.junction_port(&a.id);
        let n = self.terminals.pane.workspaces.get(&wk).map_or(1, |ws| ws.next_title_number());
        let title = if command.is_some() { "Run".to_owned() } else { format!("Terminal {n}") };
        let create = TerminalCreate::new(title).cwd(Some(a.directory.clone())).size(Some(self.grid_estimate())).env("JUNCTION_PORT", port.to_string());
        let launch = calls::launch_inputs(self, &server);
        let (send, wake, session) = (self.terminals.replies.0.clone(), self.agents.live.waker.clone(), a.id.clone());
        std::thread::spawn(move || {
            let (create, _) = calls::launch(&server, &launch, create, None, Vec::new());
            let result = server.terminal_create(&session, &create).map_err(|e| e.to_string());
            let _ = send.send(Reply::Started { session, run: command, result });
            if let Some(w) = wake {
                w();
            }
        });
        tx.instant();
    }

    /// Closes terminal `id` of the chat's session, ending its shell; the pane shows the one
    /// before it, else the review, else closes.
    pub(crate) fn close_terminal(&mut self, id: &str, tx: &mut Tx) {
        let Some(sid) = self.panel_session().map(str::to_owned) else { return };
        let wk = ops::terminal_workspace_key_for_session(self, &sid);
        let before = self.session_terminals(&sid).iter().position(|t| t.id == id);
        ops::close_terminal_tab(self, &wk, id, tx);
        if self.terminals.tabs.get(&sid) == Some(&Tab::Terminal(id.to_owned())) {
            let rest = self.session_terminals(&sid);
            let next = before.and_then(|i| rest.get(i.saturating_sub(1))).or(rest.first()).map(|t| Tab::Terminal(t.id.clone()));
            match next.or_else(|| self.has_review(&sid).then_some(Tab::Review)) {
                Some(tab) => {
                    self.terminals.tabs.insert(sid, tab);
                }
                None => self.close_panel(),
            }
        }
        if self.terminal_shown().is_none() {
            self.agents.live.composer.focused = true;
        }
    }

    /// Session `sid`'s `JUNCTION_PORT`: its own, else the lowest from `PORT_FROM` no other
    /// session has and nothing answers on, kept in the store.
    pub(crate) fn junction_port(&mut self, sid: &str) -> u16 {
        if let Some(p) = self.terminals.ports.get(sid) {
            return *p;
        }
        let taken: HashSet<u16> = self.terminals.ports.values().copied().collect();
        let port = (PORT_FROM..PORT_FROM + PORT_SPAN).find(|p| !taken.contains(p) && !answers(*p)).unwrap_or(PORT_FROM);
        self.terminals.ports.insert(sid.to_owned(), port);
        if let Some(db) = &self.db
            && let Err(e) = db.set_session_port(sid, port)
        {
            crate::log::error(format_args!("saving {sid}'s port: {e}"));
        }
        port
    }

    /// The ports session `sid` serves, as last tried.
    pub(crate) fn serving(&self, sid: &str) -> &[u16] {
        self.terminals.serving.get(sid).map_or(&[], Vec::as_slice)
    }

    /// A new terminal's grid before it measures itself: the body as last laid out, else the
    /// review's width.
    fn grid_estimate(&self) -> (u16, u16) {
        let (w, h) = TerminalSurfaceHost::terminal_pane_estimate(self);
        (((w - 24.0) / 8.4).clamp(20.0, 400.0) as u16, ((h - 24.0) / 17.0).clamp(5.0, 200.0) as u16)
    }
}

/// Whether something on this Mac answers on `port`, on IPv4 or IPv6 (Node's `localhost` is
/// `::1` on macOS).
fn answers(port: u16) -> bool {
    [SocketAddr::from(([127, 0, 0, 1], port)), SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], port))].iter().any(|a| TcpStream::connect_timeout(a, PROBE_TIMEOUT).is_ok())
}

/// The local ports a line of output names: `localhost:3104`, `127.0.0.1:5173`, `0.0.0.0:8080`,
/// `[::1]:3000`.
pub fn ports_in(line: &str) -> Vec<u16> {
    const HOSTS: [&str; 4] = ["localhost:", "127.0.0.1:", "0.0.0.0:", "[::1]:"];
    let mut out = Vec::new();
    for host in HOSTS {
        let mut rest = line;
        while let Some(at) = rest.find(host) {
            let after = &rest[at + host.len()..];
            let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
            if let Ok(p) = digits.parse::<u16>()
                && p > 0
                && !out.contains(&p)
            {
                out.push(p);
            }
            rest = after;
        }
    }
    out
}

/// A `persistent-pty.*` or `pty.*` event from the service.
pub fn event(s: &mut State, ty: &str, data: &serde_json::Value) {
    surface::apply_pty_event(s, ty, data);
}

/// Lands the service's answers, lists the chat's session's terminals when it shows, reads the
/// terminals' output for ports and tries them.
pub fn poll(s: &mut State, tx: &mut Tx) -> bool {
    let mut changed = false;
    if s.menus_server_ref().is_some()
        && let Some(sid) = s.panel_session().map(str::to_owned)
    {
        let wk = ops::terminal_workspace_key_for_session(s, &sid);
        if !s.terminals.pane.workspaces.contains_key(&wk) && !ops::waits_for_folder(s, &sid) {
            changed |= surface::ensure_terminal_workspace_hydrated(s, &wk);
        }
    }
    let replies: Vec<Reply> = s.terminals.replies.1.try_iter().collect();
    for reply in replies {
        changed = true;
        match reply {
            Reply::Job(r) => ops::apply_reply(s, r, tx),
            Reply::Started { session, run, result } => started(s, session, run, result, tx),
            Reply::Probed(serving) => {
                changed = s.terminals.serving != serving;
                s.terminals.serving = serving;
                s.terminals.probing = false;
            }
        }
    }
    if let Some(sid) = s.terminals.toggle_after_list.clone() {
        let wk = ops::terminal_workspace_key_for_session(s, &sid);
        if !calls::listing(s, &wk) {
            s.terminals.toggle_after_list = None;
            if s.panel_session() == Some(sid.as_str()) {
                s.toggle_terminal(tx);
            }
            changed = true;
        }
    }
    changed |= surface::poll_panel(s, tx);
    scan(s);
    probe(s, tx);
    changed
}

/// A terminal the service started for `session`: its tab joins the strip and shows, taking the
/// keyboard, and Run's command is typed into it.
fn started(s: &mut State, session: String, run: Option<String>, result: Result<PersistentPtyInfo, String>, tx: &mut Tx) {
    s.terminals.starting.remove(&session);
    let info = match result {
        Ok(info) => info,
        Err(e) => return s.session_error(&session, format!("Couldn't start a terminal: {e}")),
    };
    let id = info.id.clone();
    ops::adopt_terminal(s, &session, info);
    if let Some(cmd) = run {
        let wk = ops::terminal_workspace_key_for_session(s, &session);
        if let Some(tab) = s.terminals.pane.workspaces.get(&wk).and_then(|ws| ws.tabs.iter().find(|t| t.id == id)) {
            tab.session.write_bytes(format!("{cmd}\r").into_bytes());
        }
    }
    if s.panel_session() == Some(session.as_str()) {
        s.select_terminal(&session, &id, tx);
    } else {
        s.terminals.tabs.insert(session, Tab::Terminal(id));
    }
}

/// Reads each terminal's screen for local ports since its output last moved.
fn scan(s: &mut State) {
    let mut found: Vec<(String, u16)> = Vec::new();
    let mut read: Vec<(String, u64)> = Vec::new();
    for (wk, ws) in &s.terminals.pane.workspaces {
        let Some((_, sid)) = wk.split_once('\0') else { continue };
        for tab in &ws.tabs {
            let snap = tab.session.peek();
            if s.terminals.scanned.get(&tab.id) == Some(&snap.written) {
                continue;
            }
            read.push((tab.id.clone(), snap.written));
            for row in &snap.screen_rows {
                found.extend(ports_in(&row.text).into_iter().map(|p| (sid.to_owned(), p)));
            }
        }
    }
    s.terminals.scanned.extend(read);
    for (sid, p) in found {
        s.terminals.seen.entry(sid).or_default().insert(p);
    }
}

/// Tries the ports each recorded session may serve (its `JUNCTION_PORT` and the ones its
/// output named), on a thread, every `PROBE_EVERY`.
fn probe(s: &mut State, tx: &mut Tx) {
    if !crate::live() || s.terminals.probing {
        return;
    }
    if let Some(at) = s.terminals.probed_at {
        let left = PROBE_EVERY.saturating_sub(at.elapsed());
        if !left.is_zero() {
            tx.wake_after(left);
            return;
        }
    }
    let mut wanted: HashMap<String, BTreeSet<u16>> = HashMap::new();
    for a in &s.agents.sessions {
        let mut ports = s.terminals.seen.get(&a.id).cloned().unwrap_or_default();
        ports.extend(s.terminals.ports.get(&a.id));
        if !ports.is_empty() {
            wanted.insert(a.id.clone(), ports);
        }
    }
    s.terminals.probed_at = Some(Instant::now());
    tx.wake_after(PROBE_EVERY);
    if wanted.is_empty() {
        if !s.terminals.serving.is_empty() {
            s.terminals.serving.clear();
        }
        return;
    }
    s.terminals.probing = true;
    let (send, wake) = (s.terminals.replies.0.clone(), s.agents.live.waker.clone());
    std::thread::spawn(move || {
        let serving = wanted
            .into_iter()
            .filter_map(|(sid, ports)| {
                let up: Vec<u16> = ports.into_iter().filter(|p| answers(*p)).collect();
                (!up.is_empty()).then_some((sid, up))
            })
            .collect();
        let _ = send.send(Reply::Probed(serving));
        if let Some(w) = wake {
            w();
        }
    });
}

/// ⌃` shows or hides the chat's session's terminal.
pub fn key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    static TOGGLE: std::sync::LazyLock<rune::Keybind> = std::sync::LazyLock::new(|| rune::Keybind::new("ctrl+`"));
    if TOGGLE.matches_tx(ev, tx) && s.panel_session().is_some() && s.settings.opencode {
        s.toggle_terminal(tx);
        return true;
    }
    false
}

/// The input method's text for the terminal that has the keyboard.
pub fn ime(s: &mut State, ime: &Ime, _tx: &mut Tx) -> bool {
    surface::ime_terminal(s, ime)
}

/// The pane beside the chat: its tab strip (Review, the terminals, +, Run, the ports served and
/// a close), then the tab shown.
pub fn panel(s: &State, k: &Kit, sid: &str) -> El {
    let p = &*crate::chat::palette(k);
    let tab = s.panel_tab(sid);
    let body = match &tab {
        Some(Tab::Review) => crate::review::view::pane(s, k, sid),
        Some(Tab::Terminal(id)) => terminal_body(s, p, sid, id),
        None => el().key("panel-empty").w_full().grow(1.0),
    };
    rune::col()
        .key("panel")
        .w_full()
        .h_full()
        .min_w(0.0)
        .fill(p.bg_base)
        .child(strip(s, k, p, sid, tab.as_ref()))
        .child(el().w_full().h(1.0).fill(p.border))
        .child(el().key("panel-body").w_full().grow(1.0).min_h(0.0).child(body))
}

/// Terminal `id` filling the pane's body.
fn terminal_body(s: &State, p: &Pal, sid: &str, id: &str) -> El {
    let size = s.terminals.size.get();
    let size = if size.0 > 0.0 { size } else { TerminalSurfaceHost::terminal_pane_estimate(s) };
    let screen = surface::surface(s, p, sid, id, size, s.terminals.scale.get(), true);
    el().key(format!("terminal-pane-{id}")).w_full().h_full().min_h(0.0).on_layout(|s: &mut State, r| s.terminals.size.set((r[2], r[3]))).child(screen)
}

fn strip(s: &State, k: &Kit, p: &Pal, sid: &str, shown: Option<&Tab>) -> El {
    let mut tabs = row().key("panel-tabs").gap(2.0).center_y().shrink().min_w(0.0).clip_x();
    if s.has_review(sid) {
        let on = shown == Some(&Tab::Review);
        let label = row().gap(6.0).center_y().child(icon(&crate::review::view::REVIEW, 16.0).color(if on { p.icon } else { p.icon_muted })).child(text("Review").font(surface::TAB_UI).color(if on { p.text } else { p.muted }));
        let sid = sid.to_owned();
        tabs = tabs.child(tab_shell(p, "panel-tab-review", "Review", on, label, None).on_press(move |s: &mut State, tx: &mut Tx| {
            tx.instant();
            s.show_panel_tab(&sid, Tab::Review);
            s.agents.live.composer.focused = true;
        }));
    }
    for t in s.session_terminals(sid) {
        let on = shown == Some(&Tab::Terminal(t.id.clone()));
        let label = surface::tab_label(s, p, &t.id, &t.title, on);
        let close_id = t.id.clone();
        let close = el()
            .key(format!("terminal-close-{}", t.id))
            .size(18.0, 18.0)
            .radius(4.0)
            .center()
            .hover(p.hover)
            .role("button")
            .label(format!("Close {}", t.title))
            .help("Close the terminal, ending its shell  ⌘W")
            .child(icon(&glyphs::CLOSE, 12.0).color(p.icon_muted))
            .on_press(move |s: &mut State, tx: &mut Tx| s.close_terminal(&close_id, tx));
        let (sid, id) = (sid.to_owned(), t.id.clone());
        tabs = tabs.child(tab_shell(p, &format!("panel-tab-{}", t.id), &t.title, on, label, Some(close)).on_press(move |s: &mut State, tx: &mut Tx| s.select_terminal(&sid, &id, tx)));
    }
    let starting = s.terminals.starting.contains(sid);
    let new = IconButton::new(&glyphs::PLUS)
        .variant(IconButtonVariant::GhostMuted)
        .label("New terminal")
        .help("New terminal")
        .disabled(starting)
        .on_press(|s: &mut State, tx: &mut Tx| s.new_terminal(false, tx))
        .build(k)
        .key("terminal-new");
    let run_help = match s.run_command(sid) {
        Some(cmd) => format!("Run {cmd}"),
        None => "Run: set this checkout's command in Settings › Checkouts".to_owned(),
    };
    let run = row()
        .key("terminal-run")
        .h(28.0)
        .px(8.0)
        .gap(6.0)
        .radius(6.0)
        .center_y()
        .border(1.0, p.border)
        .hover(p.hover)
        .role("button")
        .label("Run")
        .help(run_help)
        .child(icon(&RUN, 14.0).color(p.icon))
        .child(text("Run").font(surface::TAB_UI).color(p.text))
        .on_press(|s: &mut State, tx: &mut Tx| {
            if s.pane_chat().is_some_and(|a| s.run_command(&a.id).is_none()) {
                s.open_settings_at(crate::setup::SettingsPage::Checkouts);
                return;
            }
            s.new_terminal(true, tx);
        });
    let close = IconButton::new(&glyphs::CLOSE)
        .variant(IconButtonVariant::GhostMuted)
        .label("Close the pane")
        .help("Close the pane  ⌃⌘R / ⌃`")
        .on_press(|s: &mut State| s.close_panel())
        .build(k)
        .key("panel-close");
    row()
        .key("panel-strip")
        .w_full()
        .min_w(0.0)
        .h(STRIP_H)
        .px(8.0)
        .gap(6.0)
        .center_y()
        .child(tabs)
        .child(new)
        .child(el().grow(1.0).min_w(0.0))
        .children(port_links(s, k, sid))
        .child(run)
        .child(close)
}

/// A tab in the strip: `label`, then `close` while it has one, lit while `on`.
fn tab_shell(p: &Pal, key: &str, name: &str, on: bool, label: El, close: Option<El>) -> El {
    row()
        .key(key.to_owned())
        .h(28.0)
        .pl(8.0)
        .pr(if close.is_some() { 4.0 } else { 8.0 })
        .gap(4.0)
        .radius(6.0)
        .center_y()
        .shrink()
        .min_w(0.0)
        .fill(if on { p.layer2 } else { Color::TRANSPARENT })
        .hover(if on { p.layer2 } else { p.hover })
        .role("tab")
        .checked(on)
        .label(name.to_owned())
        .child(label)
        .children(close)
}

/// A link per port session `sid` serves, opening it in the browser.
pub fn port_links(s: &State, k: &Kit, sid: &str) -> Vec<El> {
    s.serving(sid).iter().map(|&port| port_link(port, k)).collect()
}

/// `:3104` with a globe, opening `http://localhost:3104` in the browser.
pub fn port_link(port: u16, k: &Kit) -> El {
    let url = format!("http://localhost:{port}");
    let c = &k.c;
    let link = row()
        .key(format!("port-{port}"))
        .h(28.0)
        .px(8.0)
        .gap(5.0)
        .radius(k.radius.sm)
        .center_y()
        .border(1.0, c.border_muted)
        .role("link")
        .label(format!("Open localhost:{port}"))
        .help(format!("Open {url}"))
        .child(icon(&GLOBE, 14.0).color(crate::view::green(k)))
        .child(text(format!(":{port}")).font(k.ty.small_medium).color(c.text_base))
        .on_press(move |_: &mut State, tx: &mut Tx| {
            let _ = tx.open_url(&url);
        });
    k.interactive(link)
}

/// A session's ports on its board card or widget row: small pills, each opening the port.
pub fn port_pills(ports: &[u16], k: &Kit) -> Option<El> {
    if ports.is_empty() {
        return None;
    }
    let c = &k.c;
    let mut r = row().gap(4.0).center_y();
    for &port in ports {
        let url = format!("http://localhost:{port}");
        let pill = row()
            .key(format!("port-pill-{port}"))
            .px(5.0)
            .py(1.0)
            .gap(3.0)
            .radius(4.0)
            .center_y()
            .border(1.0, c.border_muted)
            .role("link")
            .label(format!("Open localhost:{port}"))
            .help(format!("Open {url}"))
            .child(el().size(6.0, 6.0).radius(3.0).fill(crate::view::green(k)))
            .child(text(format!(":{port}")).font(k.ty.small).color(c.text_muted))
            .on_press(move |_: &mut State, tx: &mut Tx| {
                let _ = tx.open_url(&url);
            });
        r = r.child(k.interactive(pill));
    }
    Some(r)
}

/// The surface's dialogs: the paste guard and an OSC 8 link's target.
pub fn overlays(s: &State, p: &Pal, cx: &Cx<State>) -> Vec<El> {
    let mut out = surface::paste::dialog(s, p, cx);
    out.extend(surface::osc8::dialog(s, p, cx));
    out
}

impl TerminalSurfaceHost for State {
    fn terminal(&self) -> &TerminalPane {
        &self.terminals.pane
    }
    fn terminal_mut(&mut self) -> &mut TerminalPane {
        &mut self.terminals.pane
    }
    fn session_directory(&self, sid: &str) -> Option<&str> {
        self.review_dir(sid)
    }
    fn live_server(&self) -> Option<&Server> {
        self.menus_server_ref()
    }
    fn knobs(&self) -> &rune_knobs::Knobs {
        &self.agents.live.knobs
    }
    fn terminal_dark_default(&self) -> bool {
        self.settings.look().appearance == crate::theme::Appearance::Dark
    }
    fn is_composer_focused(&self) -> bool {
        self.agents.live.composer.focused
    }
    fn is_side_focused(&self) -> bool {
        self.terminal_shown().is_some()
    }
    fn focused_pane_shown_tab(&self) -> Option<String> {
        self.terminal_shown().map(|id| panel_key(&id))
    }
    fn side_tab_visible(&self, key: &str) -> bool {
        self.terminal_shown().is_some_and(|id| panel_key(&id) == key)
    }
    fn session_has_terminal_tabs(&self, sid: &str) -> bool {
        !self.session_terminals(sid).is_empty()
    }
    fn terminal_pane_estimate(&self) -> (f32, f32) {
        let (w, h) = self.terminals.size.get();
        if w > 0.0 { (w, h) } else { (self.review_width(), 640.0) }
    }
    fn focus_side_pane(&mut self, _tab: Option<(&str, &str)>) {
        self.agents.live.composer.focused = false;
    }
    fn keeping_keyboard(&mut self, f: &mut dyn FnMut(&mut dyn TerminalSurfaceHost)) {
        f(self);
    }
    fn show_side_tab(&mut self, sid: &str, key: &str, _target: Option<PaneTarget>) {
        if let Some(id) = key.strip_prefix(surface::PLUGIN).and_then(|r| r.strip_prefix(':')) {
            let root = opencode_kernel::AppEnv::panel_root(self, sid).to_owned();
            self.show_panel_tab(&root, Tab::Terminal(id.to_owned()));
        }
    }
    fn hide_side_tab(&mut self, key: &str, _tx: &mut Tx) {
        if self.side_tab_visible(key) {
            self.close_panel();
        }
    }
    fn close_side_tab(&mut self, key: &str, tx: &mut Tx) {
        if let Some(id) = key.strip_prefix(surface::PLUGIN).and_then(|r| r.strip_prefix(':')) {
            self.close_terminal(id, tx);
        }
    }
    /// The surface's server calls, each on a thread of its own.
    fn spawn_job(&mut self, job: TerminalJob) {
        let Some(server) = self.menus_server() else { return };
        let (send, wake) = (self.terminals.replies.0.clone(), self.agents.live.waker.clone());
        std::thread::spawn(move || {
            let _ = send.send(Reply::Job(ops::execute_job(&server, job)));
            if let Some(w) = wake {
                w();
            }
        });
    }
    /// A file link opens in the editor from Settings, at its line.
    fn open_link(&mut self, sid: &str, href: &str, _tx: &mut Tx) {
        let dir = self.review_dir(sid).map(std::path::PathBuf::from);
        match crate::editor::target(href, dir.as_deref()) {
            Some(t) => crate::editor::open(&t, self.settings.editor.as_deref()),
            None => self.toast_fail("Couldn't open the link", href.to_owned()),
        }
    }
    fn open_web_link(&mut self, _sid: &str, href: &str, _shift: bool, tx: &mut Tx) {
        let _ = tx.open_url(href);
    }
    fn open_context_menu(&mut self, spec: ContextMenuSpec, press: PointerPress, tx: &mut Tx, on_pick: ContextMenuPick) {
        let mut menu = popup::Menu::new(spec.label);
        for entry in spec.entries {
            menu = match entry {
                ContextMenuEntry::Item { id, label, enabled } => menu.item(popup::Item::new(id, label).enabled(enabled)),
                ContextMenuEntry::Separator => menu.separator(),
            };
        }
        popup::open(self, menu, press, tx, move |s: &mut State, picked: Option<&str>, tx: &mut Tx| on_pick(s, picked, tx));
    }
    fn read_clipboard_for_paste(&mut self, ws_key: String, tab_id: String, tx: &mut Tx) {
        surface::input::read_clipboard_into_terminal::<State>(ws_key, tab_id, tx);
    }
    fn can_quote_terminal_selection(&self, selected: &str) -> bool {
        quote::can_quote(self, selected)
    }
    /// A selection quoted into the composer as a card reading Terminal, as Desktop's.
    fn quote_terminal_selection(&mut self, selected: &str, place: Option<surface::grid::QuotePlace>, tx: &mut Tx) {
        let source = opencode_kit::quote::source("Terminal", "terminal", "the terminal");
        let anchor = place.as_ref().filter(|p| !p.boxes.is_empty()).map(|p| comment::Anchor {
            bounds: comment::Bounds::Element(p.bounds.to_owned()),
            path: p.origin.to_owned(),
            rects: p.boxes.clone(),
            short: p.single,
            backward: false,
        });
        quote::quote_selected_from(self, selected, source, place.is_some(), anchor, tx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ports_are_read_from_dev_server_lines() {
        assert_eq!(ports_in("  ➜  Local:   http://localhost:3104/"), [3104]);
        assert_eq!(ports_in("Listening on 0.0.0.0:8080 and http://127.0.0.1:9229/json"), [9229, 8080]);
        assert_eq!(ports_in("ready at [::1]:3000"), [3000]);
        assert!(ports_in("localhost: refused").is_empty());
        assert!(ports_in("nothing here").is_empty());
    }

    #[test]
    fn a_session_without_a_checkout_has_no_review_tab() {
        let mut s = crate::init();
        crate::scene_review(&mut s);
        let sid = s.panel_session().unwrap().to_owned();
        assert_eq!(s.panel_tab(&sid), Some(Tab::Review));
        s.agents.sessions.iter_mut().for_each(|a| a.directory = crate::sources::session_folders::root().join("x").to_string_lossy().into_owned());
        assert_eq!(s.panel_tab(&sid), None, "no repository and no terminals: nothing to show");
    }

    #[test]
    fn a_new_terminal_shows_in_the_pane_and_closing_it_goes_back_to_the_review() {
        let mut s = crate::init();
        crate::scene_review(&mut s);
        let sid = s.panel_session().unwrap().to_owned();
        let mut tx = Tx::default();
        s.new_terminal(false, &mut tx);
        let id = s.terminal_shown().expect("the new terminal shows");
        assert_eq!(s.session_terminals(&sid).len(), 1);
        s.close_terminal(&id, &mut tx);
        assert!(s.session_terminals(&sid).is_empty());
        assert_eq!(s.panel_tab(&sid), Some(Tab::Review));
        assert!(s.panel_open(), "the review stays open");
    }

    #[test]
    fn ctrl_backtick_hides_a_shown_terminal() {
        let mut s = crate::init();
        crate::scene_review(&mut s);
        let mut tx = Tx::default();
        s.close_panel();
        s.toggle_terminal(&mut tx);
        assert!(s.terminal_shown().is_some(), "a first terminal starts and shows");
        s.toggle_terminal(&mut tx);
        assert!(s.terminal_shown().is_none() && !s.panel_open());
        s.toggle_terminal(&mut tx);
        assert_eq!(s.session_terminals(s.panel_session().unwrap()).len(), 1, "the same terminal shows again");
    }
}
