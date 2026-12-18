//! The window: a toolbar with Sync, the board (status columns of cards, or one list grouped by
//! column) with a widget of unlinked sessions and today's calendar floating over its bottom-left
//! corner, and a detail pane that slides in for the selected ticket.
//! Under `rune dev`, edits to function bodies in this file patch live without restarting.

use chrono::{Local, TimeZone};
use rune::{Color, Cx, El, Icon, ScrollSpec, col, el, icon, oklch, row, text};
use rune_kit::shell::{SplitView, Toolbar};
use rune_kit::{Button, ButtonVariant, Divider, IconButton, IconButtonVariant, Kit, Popover, SegmentedControl, SegmentedMetrics, Spinner, glyphs};

use crate::model::{
    CalEvent, Card, Ci, Column, Need, PullRequest, Reason, Review, Session, SessionState, Ticket, board, countdown,
    feature_env, feature_env_url, feature_envs, is_done, next_event, on_board, widget_sessions,
};
use std::collections::HashSet;
use crate::settings::BoardLayout;
use crate::sources::google;
use crate::sync::{Command, Source};
use crate::State;

/// Arrow out of a box: opens something outside Junction.
static OPEN_EXTERNAL: Icon = Icon {
    name: "junction-open-external",
    view: 16.0,
    body: r#"<path d="M9 3.5H12.5V7M12.5 3.5L7.5 8.5M11 9.5V12.5H3.5V5H6.5" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// Two chain links: copies a link.
static LINK: Icon = Icon {
    name: "junction-link",
    view: 16.0,
    body: r#"<path d="M6.8 9.2L9.2 6.8M7.4 4.6L8.4 3.6C9.5 2.5 11.3 2.5 12.4 3.6C13.5 4.7 13.5 6.5 12.4 7.6L11.4 8.6M4.6 7.4L3.6 8.4C2.5 9.5 2.5 11.3 3.6 12.4C4.7 13.5 6.5 13.5 7.6 12.4L8.6 11.4" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// Two arrows chasing round a circle: the toolbar's Sync.
static SYNC: Icon = Icon {
    name: "junction-sync",
    view: 16.0,
    body: r#"<path d="M13 8A5 5 0 0 1 4.2 11.3M3 8A5 5 0 0 1 11.8 4.7M11.8 2.2V4.7H9.3M4.2 13.8V11.3H6.7" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// Two sliders: Settings.
static SETTINGS: Icon = Icon {
    name: "junction-settings",
    view: 16.0,
    body: r#"<path d="M2.5 5H4.2M7.8 5H13.5M2.5 11H8.2M11.8 11H13.5" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" fill="none"/><circle cx="6" cy="5" r="1.8" fill="none" stroke="currentColor" stroke-width="1.3"/><circle cx="10" cy="11" r="1.8" fill="none" stroke="currentColor" stroke-width="1.3"/>"#,
};

/// Three side-by-side columns: the board's Columns layout.
static LAYOUT_COLUMNS: Icon = Icon {
    name: "junction-layout-columns",
    view: 16.0,
    body: r#"<rect x="2.5" y="3" width="11" height="10" rx="1.5" stroke="currentColor" stroke-width="1.3" fill="none"/><path d="M6.2 3V13M9.8 3V13" stroke="currentColor" stroke-width="1.3" fill="none"/>"#,
};

/// Stacked rows: the board's List layout.
static LAYOUT_LIST: Icon = Icon {
    name: "junction-layout-list",
    view: 16.0,
    body: r#"<path d="M2.5 4H13.5M2.5 8H13.5M2.5 12H13.5" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" fill="none"/>"#,
};

/// Jira's mark, in Jira's blue: the ticket detail's Open in Jira.
static JIRA_MARK: Icon = Icon {
    name: "junction-jira-mark",
    view: 24.0,
    body: r##"<path d="M11.571 11.513H0a5.218 5.218 0 0 0 5.232 5.215h2.13v2.057A5.215 5.215 0 0 0 12.575 24V12.518a1.005 1.005 0 0 0-1.005-1.005zm5.723-5.756H5.736a5.215 5.215 0 0 0 5.215 5.214h2.129v2.058a5.218 5.218 0 0 0 5.215 5.214V6.758a1.001 1.001 0 0 0-1.001-1.001zM23.013 0H11.455a5.215 5.215 0 0 0 5.215 5.215h2.129v2.057A5.215 5.215 0 0 0 24 12.483V1.005A1.001 1.001 0 0 0 23.013 0Z" fill="#2684FF"/>"##,
};

/// Enroly's logomark (enroly.com's), in its own colours: a feature env's Open.
static ENROLY_MARK: Icon = Icon {
    name: "junction-enroly-mark",
    view: 1920.0,
    body: r##"<path fill="#014" d="M0 576C0 192 192 0 576 0h768c384 0 576 192 576 576v768c0 384-192 576-576 576H576c-384 0-576-192-576-576V576Z"/><path fill="#0AF" fill-rule="evenodd" d="M320 960c0-371.2 268.8-640 640-640s640 268.8 640 640h-320c0-185.6-134.4-320-320-320S640 774.4 640 960s134.4 320 320 320v320c-371.2 0-640-268.8-640-640Z" clip-rule="evenodd"/><path fill="#fff" fill-rule="evenodd" d="M960 640c-185.6 0-320 134.4-320 320h640c0-185.6-134.4-320-320-320Z" clip-rule="evenodd"/><path fill="#FB0" fill-rule="evenodd" d="M1360 1120c-139.2 0-240 100.8-240 240s100.8 240 240 240h240v-240c0-139.2-100.8-240-240-240Z" clip-rule="evenodd"/>"##,
};

/// Jira's issue type icons: a coloured tile with a white glyph, in Jira's own colours.
static TYPE_EPIC: Icon = Icon {
    name: "junction-type-epic",
    view: 16.0,
    body: r##"<rect width="16" height="16" rx="3" fill="#904EE2"/><path d="M9.2 3L5 9H8L6.8 13L11 7H8Z" fill="#FFFFFF"/>"##,
};
static TYPE_STORY: Icon = Icon {
    name: "junction-type-story",
    view: 16.0,
    body: r##"<rect width="16" height="16" rx="3" fill="#63BA3C"/><path d="M5.5 4H10.5A1 1 0 0 1 11.5 5V12.5L8 10.2L4.5 12.5V5A1 1 0 0 1 5.5 4Z" fill="#FFFFFF"/>"##,
};
static TYPE_TASK: Icon = Icon {
    name: "junction-type-task",
    view: 16.0,
    body: r##"<rect width="16" height="16" rx="3" fill="#4BADE8"/><path d="M4.5 8.2L7 10.7L11.5 5.5" stroke="#FFFFFF" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"##,
};
static TYPE_SUBTASK: Icon = Icon {
    name: "junction-type-subtask",
    view: 16.0,
    body: r##"<rect width="16" height="16" rx="3" fill="#4BAEE8"/><rect x="3.8" y="3.8" width="5.4" height="5.4" rx="0.8" stroke="#FFFFFF" stroke-width="1.4" fill="none"/><rect x="6.8" y="6.8" width="5.4" height="5.4" rx="0.8" fill="#FFFFFF"/>"##,
};
static TYPE_BUG: Icon = Icon {
    name: "junction-type-bug",
    view: 16.0,
    body: r##"<rect width="16" height="16" rx="3" fill="#E5493A"/><circle cx="8" cy="8" r="3.5" fill="#FFFFFF"/>"##,
};
/// Any other type (Tech Debt, Initiative, a site's own): a neutral tile, named on hover.
static TYPE_OTHER: Icon = Icon {
    name: "junction-type-other",
    view: 16.0,
    body: r##"<rect width="16" height="16" rx="3" fill="#8590A2"/><circle cx="8" cy="8" r="2.2" fill="#FFFFFF"/>"##,
};

/// The Jira icon for an issue type, named in its tooltip and label.
fn type_icon(issue_type: &str, size: f32) -> El {
    let i = match issue_type.to_ascii_lowercase().as_str() {
        "epic" => &TYPE_EPIC,
        "story" => &TYPE_STORY,
        "task" => &TYPE_TASK,
        "sub-task" | "subtask" => &TYPE_SUBTASK,
        "bug" => &TYPE_BUG,
        _ => &TYPE_OTHER,
    };
    icon(i, size).label(issue_type.to_owned()).help(issue_type.to_owned())
}

const COLUMN_MIN: f32 = 150.0;
/// Pull requests listed on a ticket card before "+N more".
const CARD_PRS: usize = 3;
/// Sessions listed on a ticket card before "+N more".
const CARD_SESSIONS: usize = 2;

/// Every text button in the app starts here: Outline is the house style.
pub fn button(label: impl Into<String>) -> Button {
    Button::new(label).variant(ButtonVariant::Outline)
}

/// Every popover is built here: rune-kit's surface has no press handler of its own, so a press
/// on its blank space reaches the outside-press scrim under it and closes it. The surface, the
/// last element `build` pushes, takes those presses and does nothing with them.
pub fn popover(pop: Popover, k: &Kit, layer: &mut Vec<El>) -> El {
    let before = layer.len();
    let trigger = pop.build(k, layer);
    if layer.len() > before
        && let Some(surface) = layer.last_mut()
    {
        let built = std::mem::replace(surface, el());
        *surface = built.on_background_press(|_: &mut State| {});
    }
    trigger
}

/// A status colour as `dark` (OKLCH) on dark themes and `light` on light ones, so it reads on
/// either.
fn tone(k: &Kit, dark: [f32; 3], light: [f32; 3]) -> Color {
    let [l, c, h] = if k.dark { dark } else { light };
    oklch(l, c, h)
}

/// Errors and blocked work.
pub fn red(k: &Kit) -> Color {
    tone(k, [0.82, 0.12, 25.0], [0.55, 0.19, 25.0])
}

/// The Blocked badge's fill, under `red` text.
fn red_fill(k: &Kit) -> Color {
    tone(k, [0.36, 0.09, 25.0], [0.92, 0.05, 25.0])
}

pub fn green(k: &Kit) -> Color {
    tone(k, [0.78, 0.14, 150.0], [0.55, 0.14, 150.0])
}

pub(crate) fn amber(k: &Kit) -> Color {
    tone(k, [0.82, 0.13, 80.0], [0.62, 0.14, 70.0])
}

pub(crate) fn blue(k: &Kit) -> Color {
    tone(k, [0.75, 0.12, 250.0], [0.55, 0.15, 250.0])
}

fn purple(k: &Kit) -> Color {
    tone(k, [0.75, 0.12, 300.0], [0.52, 0.16, 300.0])
}

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    // Set on every run: a run that doesn't is unzoomed.
    cx.zoom(s.settings.zoom);
    if !s.settings.ready() {
        return crate::setup::view(s, cx);
    }
    let look = s.settings.look();
    let k = crate::theme::kit(&look);
    crate::chat::sync_theme(&look, &k);
    let c = &k.c;

    let sessions = s.board_sessions();
    let columns = board(&s.tickets, &s.prs, &sessions, &s.settings.columns);
    let on_board = on_board(&columns);
    let mut layer = Vec::new();
    let widget = widget(s, &sessions, &on_board, &k, &mut layer);
    // Where the widget floats, the board ends above it, so nothing on the board is under it.
    let room = if widget.is_some() && s.widget_h > 0.0 { s.widget_h + WIDGET_GAP } else { 0.0 };
    let n = columns.len();
    let board = match s.settings.board {
        BoardLayout::Columns => columns
            .into_iter()
            .enumerate()
            // Scrolls sideways when zoomed in (or narrow) past the columns' minimum width.
            .fold(row().key("board").w_full().h_full().gap(12.0).padding(16.0).scroll_x(), |r, (i, (col_, cards))| {
                let room = if under_widget(s.board_w, i, n) { room } else { 0.0 };
                r.child(column(s, col_, &cards, room, &k))
            }),
        BoardLayout::List => {
            let mut list = col().key("board").w_full().h_full().gap(14.0).padding(16.0).scroll(ScrollSpec { stick_bottom: false });
            if first_sync(s) {
                list = list.child(loading("Loading", &k));
            }
            let list = columns.into_iter().fold(list, |l, (col_, cards)| l.child(list_section(s, col_, &cards, &k)));
            col().w_full().h_full().pb(room).child(list)
        }
    };
    // The widget floats over the board's bottom-left corner.
    let mut area = el().key("board-area").w(0.0).grow(1.0).shrink().h_full().on_layout(|s: &mut State, r| s.board_w = r[2]).child(board);
    if let Some(w) = widget {
        area = area.child(w.pin(Some(16.0), None, None, Some(16.0)));
    }
    let main = row().w_full().h_full().fill(c.bg_base).child(area);

    // The side pane: the ticket's detail with its session's chat under it, or a standalone
    // session's chat alone.
    let inspector = match s.selection() {
        Some(t) => ticket_detail(s, t, &k, &mut layer),
        None if s.pane_chat().is_some() => {
            let chat = chat_card(col().key("detail-chat").grow(1.0).min_h(0.0), [k.radius.lg; 4], &k);
            col().w_full().h_full().child(chat.child(crate::chat::chat_pane(s, &k, false, &mut layer)))
        }
        None => col().key("detail-empty"),
    };
    let inspector = with_review(s, &k, inspector);

    let shell = SplitView::new(main)
        .inspector(&s.inspector, |s: &mut State| &mut s.inspector, inspector)
        .toolbar(toolbar(s, &k, &mut layer))
        .titlebar_inset(cx.titlebar_inset())
        .frame_inset(FRAME_INSET)
        .toolbar_in_panel()
        .reduced_motion(cx.is_reduced_motion())
        .build(&borderless(&k));
    crate::agent::dialog(s, &k, &mut layer);
    crate::agent::delete_dialog(s, &k, &mut layer);
    crate::agent::disconnect_dialog(s, &k, &mut layer);
    crate::setup::dialog(s, &k, &mut layer);
    crate::shortcuts::dialog(s, &k, &mut layer);
    let overlays = crate::chat::overlays(s, &k, cx);
    // The terminals' grids draw at the window's scale; their paste guard and link dialogs.
    s.terminals.scale.set(cx.env().scale);
    layer.extend(crate::terminal::overlays(s, &crate::chat::palette(&k), cx));
    // Settings' drawn menus (editor, code font) are the popup the chat's overlays draw; with no
    // chat on show they're drawn here.
    if s.settings_open && s.agents.live.focused.is_none() {
        layer.extend(opencode_ui::popup::view(s, &crate::chat::palette(&k)));
    }
    layer.extend(overlays);
    s.agents.live.fullscreen.window.set(cx.is_full_screen());
    layer.extend(crate::fullscreen::view(s));
    layer.extend(crate::toasts::view(s, &k));
    rune_kit::root(shell, layer)
}

/// `k` for the shell around the panes: `SplitView` outlines the main pane in `border_muted`
/// (and uses the token nowhere else), so a transparent one leaves the pane unoutlined. The
/// panes' own content is built with `k` and keeps its borders.
fn borderless(k: &Kit) -> Kit {
    let mut shell = k.clone();
    shell.c.border_muted = Color::TRANSPARENT;
    shell
}

const WIDGET_WIDTH: f32 = 260.0;
/// Between the widget and the board ending above it.
const WIDGET_GAP: f32 = 12.0;

/// Whether column `i` of `n` is under the widget, on a board `w` wide (0: not laid out yet,
/// taken as the first column only). The columns share the width past the board's padding and
/// their gaps, as `view` lays them out, down to `COLUMN_MIN`.
fn under_widget(w: f32, i: usize, n: usize) -> bool {
    let (pad, gap) = (16.0, 12.0);
    let col_w = ((w - 2.0 * pad - gap * (n.max(1) - 1) as f32) / n.max(1) as f32).max(COLUMN_MIN);
    if w <= 0.0 {
        return i == 0;
    }
    // Its left edge, from the board's, against the widget's right edge (both 16 in).
    i as f32 * (col_w + gap) < WIDGET_WIDTH
}

/// The card floating over the board's bottom-left corner: standalone sessions (with standalone
/// starts under way), after any ticket's session whose ticket has no card, then Master's
/// (`widget_sessions`), then today's calendar. None when it would be empty.
fn widget(s: &State, all: &[Session], on_board: &HashSet<&str>, k: &Kit, layer: &mut Vec<El>) -> Option<El> {
    let w = widget_sessions(all, on_board);
    let starting: Vec<&str> = s.agents.starting.iter().filter(|(t, _)| t.is_empty()).map(|(_, l)| l.as_str()).collect();
    // With OpenCode on, Sessions always shows: its + starts a standalone session.
    let any_sessions = s.settings.opencode || !all.is_empty() || !starting.is_empty();
    if !any_sessions && !s.settings.calendar {
        return None;
    }
    let c = &k.c;
    let mut card = col()
        .key("widget")
        .role("region")
        .label("Today")
        .w(WIDGET_WIDTH)
        .padding(10.0)
        .gap(10.0)
        .radius(k.radius.lg)
        .fill(c.layer_01)
        .border(1.0, c.border_muted)
        .on_layout(|s: &mut State, r| s.widget_h = r[3]);
    if any_sessions {
        card = card.child(sessions_section(s, &w, &starting, k, layer));
    }
    if s.settings.calendar {
        if any_sessions {
            card = card.child(Divider::horizontal().build(k));
        }
        card = card.child(today(s, k));
    }
    Some(k.elevate(card, &k.elevation.floating))
}

/// Sessions: ticket sessions with no card to show on, a divider, then standalone ones and
/// standalone starts, then Master's in a section of their own. Master's button heads it.
/// The header folds the sessions away, as Today's folds the day; starts under way still show.
fn sessions_section(s: &State, w: &crate::model::WidgetSessions, starting: &[&str], k: &Kit, layer: &mut Vec<El>) -> El {
    let c = &k.c;
    let (linked, standalone) = (&w.linked[..], &w.standalone[..]);
    let folded = !s.settings.sessions_open;
    let toggle = row()
        .key("sessions-header")
        .role("button")
        .label(if folded { "Show sessions" } else { "Hide sessions" })
        .grow(1.0)
        .center_y()
        .gap(6.0)
        .px(4.0)
        .py(2.0)
        .radius(k.radius.sm)
        .child(icon(if folded { &glyphs::CARET_RIGHT } else { &glyphs::TRIANGLE_DOWN }, 12.0).color(c.text_faint))
        .child(text("Sessions").font(k.ty.ui_medium).color(c.text_base))
        .child(text((linked.len() + standalone.len() + w.master.len() + w.automations.len()).to_string()).font(k.ty.small).color(c.text_faint))
        .child(el().grow(1.0))
        .on_press(|s: &mut State| s.update_settings(|st| st.sessions_open = !st.sessions_open));
    let (linked, standalone) = if folded { (&[][..], &[][..]) } else { (linked, standalone) };
    let mut head = row().w_full().center_y().gap(6.0).child(k.interactive(toggle));
    if s.settings.opencode {
        head = head.child(crate::master::button(s, k)).child(
            IconButton::new(&glyphs::PLUS)
                .variant(IconButtonVariant::GhostMuted)
                .label("New session")
                .help("New session in any checkout (⌘N)")
                .on_press(|s: &mut State| s.open_new_session())
                .build(k)
                .key("new-session"),
        );
    }
    let section = col().key("sessions").w_full().shrink().gap(8.0).child(head);
    let any_standalone = !standalone.is_empty() || !starting.is_empty();
    let master = if folded { None } else { crate::master::section(s, &w.master, k, layer) };
    let automations = if folded { None } else { crate::automations::section(s, &w.automations, k, layer) };
    if linked.is_empty() && !any_standalone && master.is_none() && automations.is_none() {
        return section;
    }
    let mut list = col().w_full().max_h(400.0).gap(2.0).scroll(ScrollSpec { stick_bottom: false });
    for sess in linked {
        list = list.child(session_row(s, sess, k, layer));
    }
    if !linked.is_empty() && any_standalone {
        list = list.child(el().key("sessions-divider").w_full().py(4.0).child(Divider::horizontal().build(k)));
    }
    for label in starting {
        list = list.child(
            row().px(4.0).py(4.0).gap(8.0).center_y().child(Spinner::new().size(12.0).build(k)).child(text(format!("Starting in {label}")).font(k.ty.small).color(c.text_muted).truncate()),
        );
    }
    for sess in standalone {
        list = list.child(session_row(s, sess, k, layer));
    }
    if let Some(m) = master {
        if !linked.is_empty() || any_standalone {
            list = list.child(el().key("master-divider").w_full().py(4.0).child(Divider::horizontal().build(k)));
        }
        list = list.child(m);
    }
    if let Some(a) = automations {
        if !linked.is_empty() || any_standalone || !w.master.is_empty() {
            list = list.child(el().key("automations-divider").w_full().py(4.0).child(Divider::horizontal().build(k)));
        }
        list = list.child(a);
    }
    section.child(list)
}

/// A session's worktree: OpenCode's worktree mark and the worktree's name, in `font` and `color`,
/// its full folder on hover when `folder` is given. Beside the checkout's name wherever a session
/// says where it works.
pub fn worktree_mark(name: &str, folder: Option<&str>, font: rune::TextStyle, color: Color) -> El {
    let mark = row()
        .center_y()
        .gap(3.0)
        .shrink()
        .min_w(0.0)
        .label(format!("Worktree {name}"))
        .child(icon(&rune_theme_opencode::icons::OUTLINE_WORKTREE, font.size).color(color).a11y_hidden())
        .child(text(name.to_owned()).font(font).color(color).truncate().shrink().min_w(0.0));
    match folder {
        Some(f) => mark.help(f.to_owned()),
        None => mark.help(format!("Worktree {name}")),
    }
}

/// Where a session works: its checkout's name, then its worktree's when it has one, small and
/// faint, as its tab says it. Shrinks, truncating, before what's beside it.
fn place(sess: &Session, k: &Kit) -> El {
    let c = &k.c;
    let mut p = row().center_y().gap(4.0).shrink().min_w(0.0).child(text(sess.project.clone()).font(k.ty.small).color(c.text_faint).truncate().shrink().min_w(0.0));
    if let Some(w) = &sess.worktree {
        p = p.child(worktree_mark(w, None, k.ty.small, c.text_faint));
    }
    p
}

/// A session with its state and its ticket's key, opening its chat on click, with Disconnect
/// at its top right on hover.
pub(crate) fn session_row(s: &State, sess: &Session, k: &Kit, layer: &mut Vec<El>) -> El {
    let c = &k.c;
    let mut meta = row().w_full().center_y().gap(6.0);
    if let Some(key) = &sess.ticket_key {
        meta = meta.child(text(key.clone()).font(k.ty.small_medium).color(c.text_muted));
    }
    // Where it works gives way before its state does: a worktree's name can run long.
    meta = meta.child(place(sess, k).child(text(format!("· {}", sess.state_label())).font(k.ty.small).color(c.text_faint))).children(crate::terminal::port_pills(&sess.ports, k));
    let ticket = sess.ticket_key.as_deref().map(|k| format!(" ({k})")).unwrap_or_default();
    // A ticket's session is titled "KEY: summary"; the key shows under it already.
    let title = sess.ticket_key.as_deref().and_then(|k| sess.title.strip_prefix(k)).and_then(|t| t.strip_prefix(": ")).unwrap_or(&sess.title);
    // Disconnect, top right, shown while the row is hovered or it has focus, or while it asks.
    let disconnect = crate::agent::disconnect(s, &sess.id, crate::agent::DisconnectFrom::Widget, k, layer);
    let row_ = row()
        .key(format!("session-{}", sess.id))
        .role("button")
        .label(format!("{}: {}{ticket}", sess.state_label(), sess.title))
        .w_full()
        .items_start()
        .px(4.0)
        .py(4.0)
        .gap(8.0)
        .radius(k.radius.sm)
        .child(el().pt(6.0).child(state_dot(sess.state, k)))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .w(0.0)
                .gap(2.0)
                .child(text(title.to_owned()).font(k.ty.ui).color(c.text_base).wrap().max_lines(2))
                .child(meta),
        )
        .child(disconnect)
        .hover_group()
        .on_press(open_session(sess))
        .on_secondary_press(session_menu(sess));
    k.interactive(row_)
}

pub(crate) fn session_color(state: SessionState, k: &Kit) -> Color {
    match state {
        SessionState::WaitingApproval | SessionState::WaitingInput => amber(k),
        SessionState::Failed => red(k),
        SessionState::Finished => green(k),
        SessionState::Running => blue(k),
        SessionState::Idle => k.c.text_faint,
    }
}

pub(crate) fn state_dot(state: SessionState, k: &Kit) -> El {
    el().size(7.0, 7.0).radius(3.5).fill(session_color(state, k))
}

/// One linked session on a ticket card: state dot and state. A right-click opens its menu.
fn session_line(sess: &Session, k: &Kit) -> El {
    let line = row().key(format!("card-session-{}", sess.id)).on_secondary_press(session_menu(sess)).w_full().center_y().gap(6.0).child(state_dot(sess.state, k));
    let line = if sess.by_master { line.child(crate::master::mark(k)) } else { line };
    line.child(text(sess.state_label()).font(k.ty.small).color(session_color(sess.state, k)).truncate().shrink().min_w(0.0))
        .children(crate::terminal::port_pills(&sess.ports, k))
}

/// Opens the session's chat in the side pane, under its ticket's detail when the ticket is on
/// the board.
fn open_session(sess: &Session) -> impl Fn(&mut State) + 'static {
    let id = sess.id.clone();
    move |s: &mut State| s.open_chat(&id)
}

/// The session's right-click menu (`agent_live::session_menu`).
fn session_menu(sess: &Session) -> impl Fn(&mut State, rune::PointerPress, &mut rune::Tx) + 'static {
    let id = sess.id.clone();
    move |s: &mut State, at, tx| crate::agent_live::session_menu(s, &id, at, tx)
}

/// Today's agenda: setup or errors, the next meeting with its countdown and Join, then the day.
/// The header unfolds the day's list under the next meeting.
fn today(s: &State, k: &Kit) -> El {
    let c = &k.c;
    let date = Local.timestamp_opt(s.now, 0).single().map(|t| t.format("%a %-d %b").to_string()).unwrap_or_default();
    let folded = !s.settings.agenda_open;
    let header = row()
        .key("today-header")
        .role("button")
        .label(if folded { "Show today's agenda" } else { "Hide today's agenda" })
        .w_full()
        .center_y()
        .gap(6.0)
        .px(4.0)
        .py(2.0)
        .radius(k.radius.sm)
        .child(icon(if folded { &glyphs::CARET_RIGHT } else { &glyphs::TRIANGLE_DOWN }, 12.0).color(c.text_faint))
        .child(text("Today").font(k.ty.ui_medium).color(c.text_base))
        .child(el().grow(1.0))
        .child(text(date).font(k.ty.small).color(c.text_faint))
        .on_press(|s: &mut State| s.update_settings(|st| st.agenda_open = !st.agenda_open));
    let mut section = col().key("today").w_full().shrink().gap(10.0).child(k.interactive(header));
    let st = &s.calendar;
    if st.signing_in {
        return section.child(text("Finish signing in to Google in your browser").font(k.ty.small).color(c.text_muted).wrap());
    }
    if st.error.as_deref() == Some(google::NOT_CONFIGURED) {
        return section.child(text("Calendar needs a Google OAuth client.").font(k.ty.small).color(c.text_faint).wrap()).child(
            button("Open Settings").on_press(|s: &mut State| s.open_settings_at(crate::setup::SettingsPage::Calendar)).build(k).key("calendar-settings"),
        );
    }
    if let Some(err) = &st.error {
        section = section.child(text(err.clone()).font(k.ty.small).color(red(k)).wrap());
    }
    if st.needs_sign_in || st.error.is_some() {
        let label = if st.needs_sign_in { "Connect Google Calendar" } else { "Reconnect" };
        section = section.child(
            button(label).on_press(|s: &mut State| s.send(Command::SignIn(Source::Calendar))).build(k).key("calendar-sign-in"),
        );
        if s.events.is_empty() {
            return section;
        }
    }

    if let Some(next) = next_event(&s.events, s.now, &s.dismissed_meetings) {
        section = section.child(next_meeting(next, s.now, k));
    }
    if folded {
        return section;
    }
    let mut list = col().key("agenda").w_full().max_h(220.0).gap(2.0).scroll(ScrollSpec { stick_bottom: false });
    let all_day: Vec<&CalEvent> = s.events.iter().filter(|e| e.all_day && !e.declined).collect();
    if !all_day.is_empty() {
        let names = all_day.iter().map(|e| e.title.as_str()).collect::<Vec<_>>().join(" · ");
        list = list.child(text(format!("All day: {names}")).font(k.ty.small).color(c.text_muted).wrap().px(4.0));
    }
    for e in s.events.iter().filter(|e| !e.all_day) {
        list = list.child(agenda_row(e, s.now, k));
    }
    section.child(list)
}

/// The meeting on now or coming up, with Join. Its × dismisses it for the run, giving way to
/// the next one and silencing its bells.
fn next_meeting(e: &CalEvent, now: i64, k: &Kit) -> El {
    let c = &k.c;
    let soon = e.start - now <= 5 * 60;
    let id = e.id.clone();
    let head = row()
        .w_full()
        .center_y()
        .gap(6.0)
        .child(text(countdown(e, now)).font(k.ty.body_medium).color(if soon { c.text_accent } else { c.text_base }).grow(1.0).shrink().min_w(0.0).truncate())
        .child(
            IconButton::new(&glyphs::CLOSE)
                .variant(IconButtonVariant::GhostMuted)
                .label("Dismiss meeting")
                .help("Dismiss")
                .on_press(move |s: &mut State| {
                    s.dismissed_meetings.insert(id.clone());
                })
                .build(k)
                .key("dismiss-meeting"),
        );
    let mut card = col()
        .key("next-meeting")
        .w_full()
        .padding(10.0)
        .gap(6.0)
        .radius(k.radius.md)
        .fill(c.layer_02)
        .border(1.0, if soon { c.bg_accent } else { c.border_muted })
        .child(head)
        .child(text(e.title.clone()).font(k.ty.ui).color(c.text_base).wrap().max_lines(2))
        .child(text(time_range(e)).font(k.ty.small).color(c.text_faint));
    if let Some(url) = &e.join_url {
        card = card.child(
            open_button("Join", url, "join-meeting", k),
        );
    }
    card
}

fn agenda_row(e: &CalEvent, now: i64, k: &Kit) -> El {
    let c = &k.c;
    let past = e.end <= now;
    let on_now = e.start <= now && now < e.end && !e.declined;
    let mut title = text(e.title.clone()).font(k.ty.ui).color(if e.declined { c.text_faint } else { c.text_base }).truncate();
    if e.declined {
        title = title.strike(0, e.title.len(), None);
    }
    let url = e.url.clone();
    let row_ = row()
        .key(format!("event-{}", e.id))
        .role("button")
        .label(format!("{} {}", clock_of(e.start), e.title))
        .w_full()
        .px(4.0)
        .py(3.0)
        .gap(8.0)
        .center_y()
        .radius(k.radius.sm)
        .fill(if on_now { c.layer_02 } else { Color::TRANSPARENT })
        .child(text(clock_of(e.start)).font(k.ty.small_medium).color(if on_now { c.text_accent } else { c.text_muted }).w(38.0))
        .child(col().grow(1.0).shrink().w(0.0).child(title))
        .on_press(opens(url));
    let row_ = k.interactive(row_);
    if past { row_.opacity(0.45) } else { row_ }
}

/// "14:05".
fn clock_of(unix: i64) -> String {
    Local.timestamp_opt(unix, 0).single().map(|t| t.format("%H:%M").to_string()).unwrap_or_default()
}

impl State {
    /// The board's tickets as the arrow keys walk them: a list of keys per column (columns
    /// layout), or one list in order with folded sections left out (list layout).
    pub(crate) fn walk_order(&self) -> Vec<Vec<String>> {
        let sessions = self.board_sessions();
        let columns = board(&self.tickets, &self.prs, &sessions, &self.settings.columns);
        let keys = |cards: &[Card]| cards.iter().map(|c| c.ticket.key.clone()).collect::<Vec<_>>();
        match self.settings.board {
            BoardLayout::Columns => columns.iter().map(|(_, cards)| keys(cards)).filter(|k| !k.is_empty()).collect(),
            BoardLayout::List => vec![columns.iter().filter(|(c, _)| !self.settings.folded.contains(c)).flat_map(|(_, cards)| keys(cards)).collect()],
        }
    }

    /// Moves the selection a card along (`dy`) or a column across (`dx`), opening its detail.
    /// With nothing shown, any arrow shows the first card.
    pub fn step_selection(&mut self, dx: i32, dy: i32) -> bool {
        let order = self.walk_order();
        let current = self.selected.as_deref().filter(|_| self.inspector.is_open());
        let at = current.and_then(|key| order.iter().enumerate().find_map(|(c, keys)| keys.iter().position(|k| k == key).map(|r| (c, r))));
        let next = match at {
            None => order.first().and_then(|keys| keys.first()),
            Some((c, r)) => {
                let c = (c as i32 + dx).clamp(0, order.len() as i32 - 1) as usize;
                let keys = &order[c];
                let r = if dx != 0 { r.min(keys.len() - 1) } else { (r as i32 + dy).clamp(0, keys.len() as i32 - 1) as usize };
                keys.get(r)
            }
        };
        let Some(key) = next.cloned() else { return false };
        if current != Some(key.as_str()) {
            self.select(&key);
        }
        true
    }
}

/// When a sync was: "14:05" today, "Mon 14:05" this week, "3 Nov 14:05" before.
pub(crate) fn synced_at(unix: i64, now: i64) -> String {
    let (Some(at), Some(today)) = (Local.timestamp_opt(unix, 0).single(), Local.timestamp_opt(now, 0).single()) else { return String::new() };
    let days = (today.date_naive() - at.date_naive()).num_days();
    match days {
        0 => at.format("%H:%M").to_string(),
        1..=6 => at.format("%a %H:%M").to_string(),
        _ => at.format("%-d %b %H:%M").to_string(),
    }
}

/// "14:00–14:30".
fn time_range(e: &CalEvent) -> String {
    format!("{}–{}", clock_of(e.start), clock_of(e.end))
}

fn toolbar(s: &State, k: &Kit, layer: &mut Vec<El>) -> Toolbar {
    let c = &k.c;
    let busy = s.jira.syncing || s.jira.signing_in || s.github.syncing || s.calendar.syncing;
    // Gives way first when the toolbar is narrow (zoomed in): the sync time truncates.
    let mut status = row().key("sync-status").center_y().gap(10.0).shrink().min_w(0.0);

    for (src, st) in [(Source::GitHub, &s.github), (Source::Jira, &s.jira)] {
        if let Some(err) = &st.error {
            let red = red(k);
            let line = format!("{}: {err}", src.name());
            // Truncated here; the whole of it on hover.
            status = status.child(text(line.clone()).font(k.ty.small).color(red).truncate().max_w(360.0).key(format!("{}-error", src.store_key())).help(line));
        }
    }
    if s.jira.signing_in {
        status = status.child(text("Finish signing in to Jira in your browser").font(k.ty.small).color(c.text_muted));
    } else if s.jira.needs_sign_in || s.jira.error.is_some() {
        let label = if s.jira.needs_sign_in { "Connect Jira" } else { "Reconnect Jira" };
        status = status.child(button(label).on_press(|s: &mut State| s.send(Command::SignIn(Source::Jira))).build(k).key("jira-sign-in"));
    }
    // When each source last synced, as the sync button's tooltip. The older of Jira's and
    // GitHub's leads, so it never claims a source is fresher than it is.
    let mut tip = if busy { "Syncing…".to_owned() } else { "Sync now".to_owned() };
    if let Some(at) = [s.jira.last_ok, s.github.last_ok].into_iter().flatten().min() {
        tip.push_str(&format!("\nSynced {}", synced_at(at, s.now)));
        for (src, st) in [(Source::Jira, &s.jira), (Source::GitHub, &s.github), (Source::Calendar, &s.calendar)] {
            if src != Source::Calendar || s.settings.calendar {
                let when = st.last_ok.map_or_else(|| "not yet".to_owned(), |t| synced_at(t, s.now));
                tip.push_str(&format!("\n{}: {when}", src.name()));
            }
        }
    }
    // Syncing, the button gives way to a spinner of its size.
    let sync = if busy {
        el().key("sync").w(24.0).h(24.0).center().role("progressbar").label("Syncing").help(tip).child(Spinner::new().size(14.0).build(k))
    } else {
        IconButton::new(&SYNC)
            .variant(IconButtonVariant::GhostMuted)
            .label("Sync")
            .help(tip)
            .shortcut("⌘R")
            .on_press(|s: &mut State| s.send(Command::Sync))
            .build(k)
            .key("sync")
    };
    let settings = IconButton::new(&SETTINGS)
        .variant(IconButtonVariant::GhostMuted)
        .label("Settings")
        .help("Settings (⌘,)")
        .on_press(|s: &mut State| s.open_settings())
        .build(k)
        .key("open-settings");
    // The status sits in the leading slot, after the switches. With a centre slot the toolbar
    // keeps the centre clear of the sides and shrinks it first, so the sides take their content's
    // width. Icon-only segments: the layout's name is each one's tooltip and accessible name.
    let tight = square_segments(k);
    let mut layout = SegmentedControl::new(&BoardLayout::ALL.map(|_| ""), BoardLayout::ALL.iter().position(|l| *l == s.settings.board))
        .label("Board layout")
        .icons(&BoardLayout::ALL.map(|l| Some(layout_icon(l))));
    for (i, l) in BoardLayout::ALL.iter().enumerate() {
        layout = layout.help(i, l.label());
    }
    let layout = layout
        .fit()
        .on_pick(|s: &mut State, i, _| s.update_settings(|st| st.board = BoardLayout::ALL[i]))
        .build(&tight)
        .key("board-layout");
    // `pl` keeps the switch clear of the traffic lights.
    let leading = row()
        .shrink()
        .min_w(0.0)
        .pl(10.0)
        .center_y()
        .gap(16.0)
        .on_layout(|s: &mut State, r| s.update_room.lead_end = r[0] + r[2])
        .child(layout)
        .child(status);
    let trailing = row().center_y().gap(10.0).on_layout(|s: &mut State, r| s.update_room.trail_start = r[0]).child(sync);
    // The update button sits in the middle of the window, whether the detail is open or not. The
    // toolbar spans the board's panel only, and its centre slot can't reach past it, so the
    // button is an overlay across the window at the toolbar's height (presses on the row's blank
    // space reach the toolbar under it). With nothing to say, it names the running build while
    // hovered, and only where it fits between the toolbar's controls (`update::Room::fits`).
    let mut slot = row()
        .key("update-slot")
        .pin(Some(0.0), Some(FRAME_INSET), Some(0.0), None)
        .h(rune_kit::shell::toolbar_height(k))
        .center()
        .on_layout(|s: &mut State, r| s.update_room.middle = r[0] + r[2] / 2.0);
    if let Some(update) = crate::update::toolbar_button(s, k, layer) {
        slot = slot.child(update);
    }
    layer.insert(0, slot);
    Toolbar::new().leading(leading).trailing(trailing.child(settings))
}

/// The window's frame around the board's panel (`SplitView::frame_inset`). An open detail pane
/// takes the frame's right edge into its width, so the panel narrows by its width less this.
pub(crate) const FRAME_INSET: f32 = 8.0;

/// `k` for a segmented control of icons alone: each segment's side padding takes its 14pt icon
/// to the control's height, so the segments are squares.
pub(crate) fn square_segments(k: &Kit) -> Kit {
    let m = SegmentedMetrics::kit(k);
    let mut tight = k.clone();
    tight.metrics.segmented = Some(SegmentedMetrics { padding_x: (m.height - 14.0) / 2.0, ..m });
    tight
}

fn layout_icon(l: BoardLayout) -> &'static Icon {
    match l {
        BoardLayout::Columns => &LAYOUT_COLUMNS,
        BoardLayout::List => &LAYOUT_LIST,
    }
}

/// A status column, ending `room` above the board's bottom (the widget's, `under_widget`).
fn column(s: &State, col_: Column, cards: &[Card], room: f32, k: &Kit) -> El {
    let c = &k.c;
    let header = row()
        .w_full()
        .center_y()
        .justify_between()
        .px(4.0)
        .child(text(col_.title()).font(k.ty.ui_medium).color(c.text_base).role("heading"))
        .child(text(cards.len().to_string()).font(k.ty.small).color(c.text_faint));

    let mut list =
        col().key(format!("{}-list", col_.key())).w_full().grow(1.0).shrink().gap(8.0).scroll(ScrollSpec { stick_bottom: false });
    if cards.is_empty() {
        list = list.child(if first_sync(s) { loading("Loading", k) } else { empty(empty_text(col_), k) });
    }
    for card in cards {
        let selected = s.shows_selected(&card.ticket.key);
        list = list.child(ticket_card(card, selected, k));
    }
    col().key(col_.key()).w(0.0).grow(1.0).min_w(COLUMN_MIN).h_full().pb(room).gap(10.0).child(header).child(list)
}

fn empty_text(col_: Column) -> &'static str {
    match col_ {
        Column::NeedsMe => "Nothing needs you",
        Column::Release => "Nothing awaiting release",
        _ => "Nothing here",
    }
}

/// Nothing has come from Jira yet and nothing's wrong: the board is loading, not empty.
fn first_sync(s: &State) -> bool {
    s.tickets.is_empty() && s.jira.last_ok.is_none() && s.jira.error.is_none() && !s.jira.needs_sign_in
}

/// A spinner and what's under way, in an empty column's place.
pub(crate) fn loading(msg: &str, k: &Kit) -> El {
    row().w_full().py(18.0).gap(8.0).center().radius(k.radius.md).border(1.0, k.c.border_muted).child(Spinner::new().size(14.0).build(k)).child(
        text(msg.to_owned()).font(k.ty.small).color(k.c.text_faint),
    )
}

fn empty(msg: &str, k: &Kit) -> El {
    el().w_full().py(18.0).center().radius(k.radius.md).border(1.0, k.c.border_muted).child(
        text(msg.to_owned()).font(k.ty.small).color(k.c.text_faint),
    )
}

/// A column as a section of the list layout: a header that folds it, then a row per ticket.
/// An empty section is its header alone.
fn list_section(s: &State, col_: Column, cards: &[Card], k: &Kit) -> El {
    let c = &k.c;
    let empty = cards.is_empty();
    let folded = s.settings.folded.contains(&col_);
    let caret = if folded || empty { &glyphs::CARET_RIGHT } else { &glyphs::TRIANGLE_DOWN };
    let mut header = row()
        .key(format!("{}-header", col_.key()))
        .center_y()
        .gap(6.0)
        .px(4.0)
        .py(2.0)
        .radius(k.radius.sm)
        .child(icon(caret, 12.0).color(c.text_faint))
        .child(text(col_.title()).font(k.ty.ui_medium).color(if empty { c.text_faint } else { c.text_base }))
        .child(text(cards.len().to_string()).font(k.ty.small).color(c.text_faint));
    if !empty {
        header = k.interactive(
            header
                .role("button")
                .label(format!("{} {}", if folded { "Show" } else { "Hide" }, col_.title()))
                .on_press(move |s: &mut State| s.toggle_fold(col_)),
        );
    }
    let section = col().key(col_.key()).w_full().gap(6.0).child(header);
    if empty || folded {
        return section;
    }
    let mut list =
        col().key(format!("{}-list", col_.key())).w_full().radius(k.radius.md).border(1.0, c.border_muted).fill(c.layer_01).clip_rounded(k.radius.md);
    for (i, card) in cards.iter().enumerate() {
        if i > 0 {
            list = list.child(Divider::horizontal().build(k));
        }
        list = list.child(ticket_row(card, s.shows_selected(&card.ticket.key), k));
    }
    section.child(list)
}

/// Width of the issue type and key at the start of each list row, so summaries line up.
const ROW_KEY_W: f32 = 112.0;
/// Pull requests on a list row before "+N more".
const ROW_PRS: usize = 2;
/// How far the selected list row's outline sits in from the row's edges.
const ROW_RING_INSET: f32 = 2.0;

/// A ticket in the list layout: type and key, then the summary over a line of what needs me,
/// status, pull requests and active sessions.
fn ticket_row(card: &Card, selected: bool, k: &Kit) -> El {
    let c = &k.c;
    let t = card.ticket;
    let key = type_and_key(t, k).w(ROW_KEY_W);
    let parts = Parts::of(card, ROW_PRS, 1, k);

    let head = row()
        .w_full()
        .center_y()
        .gap(8.0)
        .child(text(t.summary.clone()).font(k.ty.ui).color(c.text_base).truncate().grow(1.0).shrink().w(0.0))
        .children(parts.badges);

    let mut meta = row().w_full().center_y().gap(12.0).clip_soft(0.0);
    if let Some(why) = parts.needs {
        meta = meta.child(text(why).font(k.ty.small_medium).color(red(k)).truncate().shrink().min_w(0.0));
    }
    meta = meta.child(text(card.about()).font(k.ty.small).color(c.text_faint).truncate().shrink().min_w(0.0));
    for pr in parts.prs {
        meta = meta.child(
            row().center_y().gap(6.0).child(text(format!("#{}", pr.number)).font(k.ty.small_medium).color(c.text_muted)).child(pr_state(pr, k)),
        );
    }
    for sess in parts.sessions {
        meta = meta.child(
            row()
                .center_y()
                .gap(6.0)
                .child(state_dot(sess.state, k))
                .child(text(sess.state_label()).font(k.ty.small).color(session_color(sess.state, k))),
        );
    }
    meta = meta.children(more(parts.more_prs + parts.more_sessions, k));

    let id = t.key.clone();
    let mut body = row()
        .key(t.key.clone())
        .role("button")
        .label(format!("{} {}", t.key, t.summary))
        .w_full()
        .items_start()
        .gap(8.0)
        .px(12.0)
        .py(8.0)
        .fill(if selected { c.layer_02 } else { Color::TRANSPARENT })
        .child(el().pt(2.0).child(key))
        .child(col().grow(1.0).shrink().w(0.0).gap(3.0).child(head).child(meta))
        .on_press(move |s: &mut State| s.press_ticket(&id));
    // An accent outline marks the selection, as on a card.
    // The outline is inset: on the row's own edges the list's border, drawn over its rows, hides it.
    if selected {
        body = body.child(
            el().pin(Some(ROW_RING_INSET), Some(ROW_RING_INSET), Some(ROW_RING_INSET), Some(ROW_RING_INSET))
                .radius(k.radius.md)
                .border(1.5, c.bg_accent),
        );
    }
    let body = k.interactive(body);
    if is_done(t) { body.opacity(0.5) } else { body }
}

/// What a ticket shows on the board, as a card (`ticket_card`) or a list row (`ticket_row`): only
/// the layout differs, and how many pull requests and sessions fit before "+N more".
struct Parts<'a> {
    /// Where its sessions work (`place`), then Blocked when it's flagged.
    badges: Vec<El>,
    /// What needs me (`needs_summary`), leaving out what the pull requests shown say.
    needs: Option<String>,
    /// The pull requests and sessions shown, and how many of each don't fit.
    prs: Vec<&'a PullRequest>,
    more_prs: usize,
    sessions: Vec<&'a Session>,
    more_sessions: usize,
}

impl<'a> Parts<'a> {
    fn of(card: &Card<'a>, prs: usize, sessions: usize, k: &Kit) -> Parts<'a> {
        // Where its sessions work, each place once.
        let mut places: Vec<&Session> = Vec::new();
        for sess in &card.sessions {
            if !places.iter().any(|p| p.project == sess.project && p.worktree == sess.worktree) {
                places.push(sess);
            }
        }
        let mut badges: Vec<El> = places.into_iter().map(|sess| place(sess, k)).collect();
        if card.ticket.flagged {
            badges.push(blocked_badge(k));
        }
        let (mut all_prs, mut all_sessions) = (card.prs_shown(), card.sessions_shown());
        let more_prs = all_prs.len().saturating_sub(prs);
        let more_sessions = all_sessions.len().saturating_sub(sessions);
        all_prs.truncate(prs);
        all_sessions.truncate(sessions);
        Parts { badges, needs: needs_summary(card, &all_prs), prs: all_prs, more_prs, sessions: all_sessions, more_sessions }
    }
}

/// "+N more", for what didn't fit; None for 0.
fn more(n: usize, k: &Kit) -> Option<El> {
    (n > 0).then(|| text(format!("+{n} more")).font(k.ty.small).color(k.c.text_faint))
}

/// The issue type's icon and the key, at the start of a card or a list row.
fn type_and_key(t: &Ticket, k: &Kit) -> El {
    let mut key = row().center_y().gap(6.0);
    if let Some(ty) = &t.issue_type {
        key = key.child(type_icon(ty, 14.0));
    }
    key.child(text(t.key.clone()).font(k.ty.small_medium).color(k.c.text_muted).truncate().shrink().min_w(0.0))
}

/// The clickable shell every card shares.
fn card_shell(id: &str, label: String, selected: bool, k: &Kit) -> El {
    let c = &k.c;
    let id_ = id.to_string();
    let body = col()
        .key(id.to_string())
        .role("button")
        .label(label)
        .w_full()
        .padding(10.0)
        .gap(6.0)
        .radius(k.radius.md)
        .fill(if selected { c.layer_02 } else { c.layer_01 })
        .border(if selected { 1.5 } else { 1.0 }, if selected { c.bg_accent } else { c.border_muted })
        .on_press(move |s: &mut State| s.press_ticket(&id_));
    k.interactive(body)
}

fn ticket_card(card: &Card, selected: bool, k: &Kit) -> El {
    let c = &k.c;
    let t = card.ticket;
    let parts = Parts::of(card, CARD_PRS, CARD_SESSIONS, k);
    let mut top = row().w_full().center_y().justify_between().gap(6.0).child(type_and_key(t, k));
    if !parts.badges.is_empty() {
        top = top.child(row().center_y().gap(8.0).shrink().min_w(0.0).children(parts.badges));
    }
    let mut body = card_shell(&t.key, format!("{} {}", t.key, t.summary), selected, k).child(top);
    if let Some(why) = parts.needs {
        body = body.child(text(why).font(k.ty.small_medium).color(red(k)).wrap());
    }
    body = body
        .child(text(t.summary.clone()).font(k.ty.ui).color(c.text_base).wrap().max_lines(3))
        .child(text(card.about()).font(k.ty.small).color(c.text_faint).truncate());
    if !parts.prs.is_empty() {
        let list = col().w_full().gap(4.0).pt(2.0).children(parts.prs.iter().map(|pr| pr_line(pr, k))).children(more(parts.more_prs, k));
        body = body.child(Divider::horizontal().build(k)).child(list);
    }
    if !parts.sessions.is_empty() {
        let list = col().w_full().gap(4.0).pt(2.0).children(parts.sessions.iter().map(|sess| session_line(sess, k))).children(more(parts.more_sessions, k));
        body = body.child(Divider::horizontal().build(k)).child(list);
    }
    if is_done(t) { body.opacity(0.5) } else { body }
}

/// "#8994 CI failing, changes requested · #9002 review requested", or None when nothing needs me.
/// Leaves out what a pull request's line below (`shown`) already says in words (`pr_state`).
fn needs_summary(card: &Card, shown: &[&PullRequest]) -> Option<String> {
    // Pull request reasons grouped per PR, sessions one each, in the order they came.
    let mut parts: Vec<(String, Vec<String>)> = Vec::new();
    for need in &card.needs {
        match need {
            Need::Pr(pr, reason) => {
                let stated = matches!(reason, Reason::ChangesRequested | Reason::Conflicts);
                if stated && shown.iter().any(|s| s.number == pr.number && s.repo == pr.repo) {
                    continue;
                }
                let head = format!("#{}", pr.number);
                match parts.iter_mut().find(|(h, _)| *h == head) {
                    Some((_, rs)) => rs.push(reason.label().to_lowercase()),
                    None => parts.push((head, vec![reason.label().to_string()])),
                }
            }
            Need::Session(sess) => parts.push(("Agent".to_owned(), vec![sess.state.label().to_lowercase()])),
        }
    }
    (!parts.is_empty()).then(|| parts.into_iter().map(|(h, rs)| format!("{h} {}", rs.join(", "))).collect::<Vec<_>>().join(" · "))
}

/// One attached pull request on a ticket card: number, then its state.
fn pr_line(pr: &PullRequest, k: &Kit) -> El {
    row()
        .w_full()
        .flex_wrap()
        .center_y()
        .gap(6.0)
        .child(text(format!("#{}", pr.number)).font(k.ty.small_medium).color(k.c.text_muted))
        .child(pr_state(pr, k))
}

/// Feature env, then state: a pull request's line where its number is already shown.
fn env_and_state(pr: &PullRequest, k: &Kit) -> El {
    let mut r = row().w_full().center_y().gap(6.0);
    if let Some(env) = feature_env(pr) {
        r = r.child(env_badge(env, k));
    }
    r.child(pr_state(pr, k))
}

/// A feature env's name, as a small tag.
fn env_badge(env: String, k: &Kit) -> El {
    el().px(5.0).py(1.0).radius(4.0).border(1.0, k.c.border_muted).child(text(env).font(k.ty.small).color(k.c.text_muted))
}

/// A button per feature env, Enroly's mark, that opens its admin site (named on hover), with a
/// copy of its URL beside it.
fn feature_env_links(s: &State, envs: &[String], k: &Kit) -> Vec<El> {
    envs.iter()
        .map(|env| {
            let url = feature_env_url(env);
            let open = outline_icon_link(&ENROLY_MARK, &format!("Open {env}"), &url, &format!("open-env-{env}"), k);
            let copy = copy_button(s, &format!("copy-env-{env}"), &format!("Copy {env}'s admin URL"), url, k);
            row().center_y().gap(2.0).child(open).child(copy)
        })
        .collect()
}

/// An icon button that opens `url`, outlined as an Outline text button is (Ghost with a ring),
/// so it sits beside one. `label` is its name and tooltip.
fn outline_icon_link(i: &'static Icon, label: &str, url: &str, key: &str, k: &Kit) -> El {
    IconButton::new(i)
        .variant(IconButtonVariant::Ghost)
        .label(label.to_owned())
        .help(label.to_owned())
        .on_press(opens(url.to_owned()))
        .build(k)
        .border(1.0, k.c.border_muted)
        .key(key.to_owned())
}

/// CI dot, review decision, and conflicts / draft / merged, on one line.
/// Changes requested, else approvals against what the repo requires ("1/2 approvals": green
/// once met, amber part way, red with none), else GitHub's decision when the requirement isn't
/// known.
fn review_state(pr: &PullRequest, k: &Kit) -> (String, Color) {
    let c = &k.c;
    if pr.review == Review::ChangesRequested {
        return ("Changes requested".into(), red(k));
    }
    if pr.required_approvals > 0 {
        let (got, need) = (pr.approvals, pr.required_approvals);
        let color = if got >= need { green(k) } else if got > 0 { amber(k) } else { red(k) };
        let noun = if need == 1 { "approval" } else { "approvals" };
        return (format!("{got}/{need} {noun}"), color);
    }
    match pr.review {
        Review::Approved => ("Approved".into(), green(k)),
        Review::Required => ("Review required".into(), c.text_faint),
        _ => (String::new(), c.text_faint),
    }
}

fn pr_state(pr: &PullRequest, k: &Kit) -> El {
    let c = &k.c;
    let red = red(k);
    let mut r = row().flex_wrap().shrink().center_y().gap(6.0);
    if pr.merged {
        return r.child(text("Merged").font(k.ty.small).color(purple(k)));
    }
    let (ci_color, ci_label) = match pr.ci {
        Ci::Passing => (green(k), "CI passing"),
        Ci::Failing => (red, "CI failing"),
        Ci::Pending => (amber(k), "CI running"),
        Ci::None => (c.text_faint, "No CI"),
    };
    r = r.child(el().size(7.0, 7.0).radius(3.5).fill(ci_color).label(ci_label));
    let (review, review_color) = review_state(pr, k);
    let mut parts: Vec<(String, Color)> = Vec::new();
    if pr.draft {
        parts.push(("Draft".into(), c.text_faint));
    }
    if !review.is_empty() {
        parts.push((review, review_color));
    }
    if pr.conflicts {
        parts.push(("Conflicts".into(), red));
    }
    for (i, (label, color)) in parts.into_iter().enumerate() {
        if i > 0 {
            r = r.child(text("·").font(k.ty.small).color(c.text_faint));
        }
        r = r.child(text(label).font(k.ty.small).color(color));
    }
    r
}

fn blocked_badge(k: &Kit) -> El {
    let (bg, fg) = (red_fill(k), red(k));
    el().px(6.0).py(1.0).radius(4.0).fill(bg).child(text("Blocked").font(k.ty.small_medium).color(fg))
}

fn field(label: &str, value: String, k: &Kit) -> El {
    col()
        .gap(2.0)
        .child(text(label.to_owned()).font(k.ty.small).color(k.c.text_faint))
        .child(text(value).font(k.ty.ui).color(k.c.text_base).wrap())
}

fn detail_head(title: String, flagged: bool, k: &Kit) -> El {
    let mut head = row().w_full().center_y().gap(8.0).child(text(title).font(k.ty.ui_medium).color(k.c.text_muted));
    if flagged {
        head = head.child(blocked_badge(k));
    }
    let close = IconButton::new(&glyphs::CLOSE)
        .variant(IconButtonVariant::GhostMuted)
        .label("Close details")
        .on_press(|s: &mut State| s.close_chat())
        .build(k)
        .key("close-detail");
    head.child(el().grow(1.0)).child(close)
}

pub(crate) fn open_button(label: &str, url: &str, key: &str, k: &Kit) -> El {
    button(label).on_press(opens(url.to_owned())).build(k).key(key.to_string())
}

/// An icon button that copies `text`, keyed `key`: a check for a moment once it's copied.
fn copy_button(s: &State, key: &str, label: &str, text: String, k: &Kit) -> El {
    let copied = s.copied.as_ref().is_some_and(|(c, _)| c == key);
    let key_ = key.to_owned();
    IconButton::new(if copied { &glyphs::CHECK } else { &LINK })
        .variant(IconButtonVariant::GhostMuted)
        .label(label.to_owned())
        .help(if copied { "Copied" } else { "Copy link" })
        .on_press(move |_: &mut State, tx: &mut rune::Tx| {
            let key = key_.clone();
            tx.copy_then(text.clone(), move |s: &mut State, res, _| {
                if res.is_ok() {
                    s.copied = Some((key.clone(), std::time::Instant::now()));
                    s.sound(crate::sounds::Sound::Copy);
                }
            });
        })
        .build(k)
        .key(key.to_owned())
}

/// A press handler that opens `url` in the browser.
pub(crate) fn opens(url: String) -> impl Fn(&mut State, &mut rune::Tx) + 'static {
    move |_: &mut State, tx: &mut rune::Tx| {
        let _ = tx.open_url(&url);
    }
}

/// The side pane on a ticket: its detail, then its sessions' tabs and the shown one's chat
/// filling the rest down to the window's bottom. The detail scrolls when the chat would get less
/// than `CHAT_MIN_H`.
fn ticket_detail(s: &State, t: &Ticket, k: &Kit, layer: &mut Vec<El>) -> El {
    let mut pane = col().key("detail").w_full().h_full().child(ticket_info(s, t, k));
    if !s.settings.opencode {
        return pane;
    }
    if let Some(tabs) = crate::agent::tabs(s, &t.key, k) {
        pane = pane.child(tabs);
    }
    if s.pane_chat().is_some() {
        // Square on top, where the session tabs' strip meets it.
        let r = k.radius.lg;
        let chat = chat_card(col().key("detail-chat").grow(1.0).min_h(CHAT_MIN_H), [0.0, 0.0, r, r], k);
        pane = pane.child(chat.child(crate::chat::chat_pane(s, k, true, layer)));
    }
    pane
}

/// The side pane's chat as a card in the window's frame, as the board's panel is: inset by
/// `FRAME_INSET` from the board, the window's edges and its bottom, in the chat's ground. Flush,
/// the board's rounded corners left notches against it. `corners` are top-left, top-right,
/// bottom-right, bottom-left.
fn chat_card(chat: El, corners: [f32; 4], k: &Kit) -> El {
    chat.self_stretch().min_w(0.0).mx(FRAME_INSET).mb(FRAME_INSET).fill(crate::chat::palette(k).bg_base).corners(corners).clip_corners(corners)
}

/// The side pane with the review beside it (`review/`), while it's open: the pane's own content
/// (the ticket's detail and chat, or a standalone chat) on the left, the review on the right as
/// a card of its own, with a divider between them that moves the review's width.
fn with_review(s: &State, k: &Kit, pane: El) -> El {
    // The pane beside the chat: its review or one of its terminals (`terminal.rs`).
    let Some(sid) = s.panel_session().filter(|sid| s.panel_open() && s.inspector.is_open() && s.panel_tab(sid).is_some()) else { return pane };
    let r = k.radius.lg;
    let review = el()
        .key("review-card")
        .w_full()
        .h_full()
        .min_w(0.0)
        .pr(FRAME_INSET)
        .pb(FRAME_INSET)
        .child(crate::terminal::panel(s, k, sid).corners([r; 4]).clip_corners([r; 4]));
    let split = rune_kit::SplitPane::horizontal(s.review_ratio(), pane, review)
        .key("review-split")
        .min_sizes(crate::review::CHAT_MIN_W, crate::review::MIN_W)
        .divider_color(Color::TRANSPARENT)
        .label("Resize the review")
        .on_change(|s: &mut State, ratio: f32| s.set_review_ratio(ratio))
        .build(k);
    el().key("review-split-host").w_full().h_full().on_layout(|s: &mut State, r| s.review.split_w = r[2]).child(split)
}

/// The least height the chat under a ticket's detail keeps.
const CHAT_MIN_H: f32 = 320.0;

/// The ticket's own part of the side pane: key, summary, status and assignee, its actions,
/// feature envs and pull requests.
fn ticket_info(s: &State, t: &Ticket, k: &Kit) -> El {
    let c = &k.c;
    let pane = col()
        .key("detail-info")
        .w_full()
        .shrink()
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .padding(16.0)
        .pb(12.0)
        .gap(14.0)
        .child(detail_head(t.key.clone(), t.flagged, k))
        .child(text(t.summary.clone()).font(k.ty.body_medium).color(c.text_base).wrap());
    let fields = row()
        .gap(32.0)
        .child(field("Status", t.status.clone(), k))
        .child(field("Assignee", t.assignee.clone().unwrap_or_else(|| "Unassigned".into()), k));
    let prs: Vec<&PullRequest> = s.prs.iter().filter(|p| p.ticket_keys.contains(&t.key)).collect();
    let mut actions = row().center_y().flex_wrap().gap(8.0).child(outline_icon_link(&JIRA_MARK, "Open in Jira", &t.url, "open-in-jira", k));
    if s.settings.opencode {
        actions = actions.child(crate::agent::start_button(&t.key, k));
    }
    actions = actions.children(feature_env_links(s, &feature_envs(prs.iter().copied()), k));
    // What the ticket's sessions' terminals serve, while it answers (`terminal.rs`).
    let mut ports: Vec<u16> = s.agents.sessions.iter().filter(|a| a.ticket() == Some(t.key.as_str())).flat_map(|a| s.serving(&a.id).iter().copied()).collect();
    ports.dedup();
    actions = actions.children(ports.into_iter().map(|p| crate::terminal::port_link(p, k)));
    // Status, assignee and actions on the left; the pull requests take the room to their right.
    let mut summary = row().w_full().items_start().gap(24.0).child(col().gap(14.0).child(fields).child(actions));
    if !prs.is_empty() {
        summary = summary.child(detail_prs(s, &prs, k).grow(1.0).shrink().w(0.0));
    }
    pane.child(summary)
}

/// The ticket's pull requests in its detail: a row each that opens it on GitHub.
fn detail_prs(s: &State, prs: &[&PullRequest], k: &Kit) -> El {
    let c = &k.c;
    let mut list = col().gap(6.0).child(text("Pull requests").font(k.ty.small).color(c.text_faint).role("heading"));
    for pr in prs {
        let url = pr.url.clone();
        let eye = crate::pr_watch::eye(s, pr, k);
        let mut state = env_and_state(pr, k);
        if let Some(words) = eye.as_ref().and_then(|(_, w)| w.clone()) {
            state = state.flex_wrap().child(text("·").font(k.ty.small).color(c.text_faint)).child(words);
        }
        let info = col()
            .grow(1.0)
            .shrink()
            .w(0.0)
            .gap(4.0)
            .child(text(format!("#{} {}", pr.number, pr.title)).font(k.ty.ui).color(c.text_base).wrap().max_lines(2))
            .child(state);
        // The row is the one control: an icon says where it goes.
        let row_ = row()
            .key(format!("detail-pr-{}", pr.id))
            .role("link")
            .label(format!("Open #{} {} on GitHub", pr.number, pr.title))
            .help("Open on GitHub")
            .w_full()
            .items_start()
            .padding(8.0)
            .gap(6.0)
            .radius(k.radius.sm)
            .border(1.0, c.border_muted)
            .child(info)
            .children(eye.map(|(button, _)| button.my(-6.0)))
            .child(icon(&OPEN_EXTERNAL, 14.0).color(c.text_faint).a11y_hidden())
            .on_press(opens(url));
        list = list.child(k.interactive(row_));
    }
    list
}

/// Sample tickets for headless scenes and tests.
pub fn fixtures() -> Vec<Ticket> {
    let t = |key: &str, summary: &str, status: &str, cat: &str, kind: &str, flagged: bool| Ticket {
        key: key.into(),
        summary: summary.into(),
        status: status.into(),
        status_category: cat.into(),
        issue_type: Some(kind.into()),
        priority: None,
        flagged,
        updated: Some("2026-11-27T11:59:17Z".into()),
        url: format!("https://lumen.atlassian.net/browse/{key}"),
        assignee: Some("Sam Rivera".into()),
        mine: true,
        description: None,
    };
    let mut involved = t("LUM-939", "Bulk tag removal times out for large guest lists", "Awaiting Release", "In Progress", "Bug", false);
    involved.assignee = Some("Priya Shah".into());
    involved.mine = false;
    vec![
        t("LUM-890", "Retry the calendar import when the provider times out", "To Do", "To Do", "Story", false),
        t("LUM-882", "Document the timezone precedence rules", "Awaiting discovery", "To Do", "Task", false),
        t("LUM-248", "Send booking reminders 24 hours ahead instead of 48", "In Progress", "In Progress", "Story", false),
        t("LUM-880", "Invoice preview renders blank for multi-room bookings", "In Progress", "In Progress", "Bug", true),
        t("LUM-268", "Tag catalog: hide archived tags from the bulk-apply menu", "Code Review", "In Progress", "Story", false),
        t("LUM-871", "CSV export misses the cancellation date column", "Awaiting Testing", "In Progress", "Bug", false),
        t("LUM-190", "Confirmation emails respect the venue's locale", "Awaiting Release", "In Progress", "Story", false),
        involved,
        t("LUM-938", "Fix typo in deposit reminder email", "Released", "Done", "Bug", false),
    ]
}

/// "Now" for headless scenes: 27 Nov 2026, 10:40 UTC.
pub const FIXTURE_NOW: i64 = 1_795_782_000;

/// Sample calendar events around `FIXTURE_NOW`.
pub fn event_fixtures() -> Vec<CalEvent> {
    let at = |mins: i64| FIXTURE_NOW + mins * 60;
    let e = |id: &str, title: &str, start: i64, end: i64, join: Option<&str>| CalEvent {
        id: id.into(),
        title: title.into(),
        start,
        end,
        all_day: false,
        join_url: join.map(String::from),
        url: format!("https://calendar.google.com/event?eid={id}"),
        declined: false,
    };
    let mut declined = e("lunch-talk", "Lunch & learn: CDK patterns", at(140), at(200), None);
    declined.declined = true;
    let mut all_day = e("release", "Release freeze", at(-640), at(800), None);
    all_day.all_day = true;
    vec![
        all_day,
        e("standup", "Team standup", at(-70), at(-55), Some("https://meet.google.com/abc-defg-hij")),
        e("refinement", "Backlog refinement", at(12), at(80), Some("https://meet.google.com/xyz-abcd-efg")),
        declined,
        e("one-to-one", "1:1 with Jordan", at(260), at(290), Some("https://zoom.us/j/123")),
        e("demo", "Sprint demo", at(350), at(410), None),
    ]
}

/// Sample Atlassian sites for headless scenes.
pub fn site_fixtures() -> Vec<crate::sources::jira::Site> {
    let site = |name: &str| crate::sources::jira::Site {
        url: format!("https://{name}.atlassian.net"),
        name: name.into(),
        cloud_id: name.into(),
    };
    vec![site("lumen"), site("lumen-sandbox")]
}

/// Sample pull requests for headless scenes and tests.
pub fn pr_fixtures() -> Vec<PullRequest> {
    let p = |number: u64, title: &str, ci: Ci, review: Review| PullRequest {
        id: format!("lumen-labs/lumen#{number}"),
        repo: "lumen-labs/lumen".into(),
        number,
        title: title.into(),
        url: format!("https://github.com/lumen-labs/lumen/pull/{number}"),
        branch: format!("feature/sam{}", number % 7),
        author: "samrivera".into(),
        mine: true,
        draft: false,
        merged: false,
        approvals: match review {
            Review::Approved => 2,
            _ => 0,
        },
        review,
        base: "master".into(),
        required_approvals: 2,
        ci,
        failing_checks: Vec::new(),
        head: String::new(),
        conflicts: false,
        coderabbit: Some("SUCCESS".into()),
        review_requested: false,
        ticket_keys: crate::model::ticket_keys(title, "LUM"),
        updated: "2026-11-27T11:30:00Z".into(),
    };
    let mut failing = p(8994, "LUM-248: send booking reminders a day ahead", Ci::Failing, Review::Required);
    failing.conflicts = true;
    let mut requested = p(9002, "LUM-939: page the bulk tag removal", Ci::Passing, Review::Required);
    requested.mine = false;
    requested.author = "jamie-lee".into();
    requested.review_requested = true;
    requested.approvals = 1;
    let mut merged = p(8930, "LUM-190: confirmation emails read the venue locale", Ci::Passing, Review::Approved);
    merged.merged = true;
    let mut draft = p(8999, "Spike: cache venue lookups", Ci::Pending, Review::None);
    draft.draft = true;
    vec![
        failing,
        p(8985, "LUM-268: hide archived tags in bulk apply", Ci::Passing, Review::Approved),
        requested,
        merged,
        PullRequest { approvals: 1, ..p(8777, "Run migrations in release phases", Ci::Passing, Review::Required) },
        draft,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_columns_under_the_widget_are_the_ones_it_reaches() {
        // Wide: the first column alone (16 in, 370 wide, against the widget's 260).
        assert!(under_widget(1950.0, 0, 5));
        assert!(!under_widget(1950.0, 1, 5));
        // Beside the side pane: two columns, 174 wide.
        assert!(under_widget(952.0, 1, 5));
        assert!(!under_widget(952.0, 2, 5));
        // Not laid out yet: the first.
        assert!(under_widget(0.0, 0, 5) && !under_widget(0.0, 1, 5));
    }
}
