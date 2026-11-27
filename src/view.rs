//! The window: a toolbar with Sync, status columns across services, a Today side column, and a
//! detail pane that slides in for the selected card.
//! Under `rune dev`, edits to function bodies in this file patch live without restarting.

use chrono::{DateTime, Local, TimeZone, Utc};
use rune::{Color, Cx, El, ScrollSpec, col, el, oklch, row, text};
use rune_kit::shell::{SplitView, Toolbar};
use rune_kit::{Button, ButtonVariant, Divider, IconButton, IconButtonVariant, Kit, Spinner, glyphs};

use crate::State;
use crate::model::{Column, Ticket, is_done, tickets_in};
use crate::sync::Command;

const COLUMN_MIN: f32 = 150.0;
const TODAY_WIDTH: f32 = 220.0;

/// Every text button in the app starts here: Outline is the house style.
fn button(label: impl Into<String>) -> Button {
    Button::new(label).variant(ButtonVariant::Outline)
}

fn blocked_red() -> (Color, Color) {
    (oklch(0.36, 0.09, 25.0), oklch(0.82, 0.12, 25.0))
}

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    // Dark mode only (PLAN.md).
    let k = Kit::neutral(true);
    let c = &k.c;

    let board = Column::ALL.iter().fold(row().key("board").w_full().h_full().gap(12.0).padding(16.0), |r, &col| {
        r.child(column(s, col, &k))
    });
    let main = row()
        .w_full()
        .h_full()
        .fill(c.bg_base)
        .child(board.w(0.0).grow(1.0).shrink())
        .child(Divider::vertical().build(&k))
        .child(today(&k));

    let inspector = match s.selected_ticket() {
        Some(t) => detail(t, &k),
        None => col().key("detail-empty"),
    };

    SplitView::new(main)
        .inspector(&s.inspector, |s: &mut State| &mut s.inspector, inspector)
        .toolbar(toolbar(s, &k))
        .titlebar_inset(cx.titlebar_inset())
        .frame_inset(8.0)
        .toolbar_in_panel()
        .reduced_motion(cx.is_reduced_motion())
        .build(&k)
}

fn toolbar(s: &State, k: &Kit) -> Toolbar {
    let c = &k.c;
    let busy = s.jira.syncing || s.jira.signing_in;
    let mut status = row().key("sync-status").center_y().gap(10.0);
    if s.jira.signing_in {
        status = status.child(text("Finish signing in to Jira in your browser").font(k.ty.small).color(c.text_muted));
    } else if s.jira.needs_sign_in || s.jira.error.is_some() {
        if let Some(err) = &s.jira.error {
            let (_, red) = blocked_red();
            status = status.child(text(err.clone()).font(k.ty.small).color(red).truncate().max_w(420.0));
        }
        let label = if s.jira.needs_sign_in { "Connect Jira" } else { "Reconnect" };
        status = status.child(
            button(label)
                .on_press(|s: &mut State| s.send(Command::SignIn))
                .build(k)
                .key("jira-sign-in"),
        );
    }
    if let Some(at) = s.jira.last_ok {
        status = status.child(text(format!("Jira synced {}", clock(at))).font(k.ty.small).color(c.text_faint));
    }
    if busy {
        status = status.child(Spinner::new().size(14.0).build(k));
    }
    let sync = button(if busy { "Syncing" } else { "Sync" })
        .disabled(busy)
        .help("Refresh every source now")
        .shortcut("⌘R")
        .on_press(|s: &mut State| s.send(Command::Sync))
        .build(k)
        .key("sync")
        .label("Sync");
    Toolbar::new().trailing(status.child(sync))
}

fn column(s: &State, col_: Column, k: &Kit) -> El {
    let c = &k.c;
    let tickets = tickets_in(&s.tickets, col_);
    let header = row()
        .w_full()
        .center_y()
        .justify_between()
        .px(4.0)
        .child(text(col_.title()).font(k.ty.ui_medium).color(c.text_base))
        .child(text(tickets.len().to_string()).font(k.ty.small).color(c.text_faint));

    let mut list = col().key(format!("{}-list", col_.key())).w_full().grow(1.0).shrink().gap(8.0).scroll(ScrollSpec { stick_bottom: false });
    if tickets.is_empty() {
        list = list.child(empty(empty_text(col_), k));
    }
    for t in tickets {
        list = list.child(card(t, s.selected.as_deref() == Some(t.key.as_str()), k));
    }
    col().key(col_.key()).w(0.0).grow(1.0).min_w(COLUMN_MIN).h_full().gap(10.0).child(header).child(list)
}

fn empty_text(col_: Column) -> &'static str {
    match col_ {
        // PRs, sessions and Slack land here from M2 on.
        Column::NeedsMe => "Nothing needs you",
        Column::Release => "Nothing awaiting release",
        _ => "Nothing here",
    }
}

fn empty(msg: &str, k: &Kit) -> El {
    el().w_full().py(18.0).center().radius(k.radius.md).border(1.0, k.c.border_muted).child(
        text(msg.to_owned()).font(k.ty.small).color(k.c.text_faint),
    )
}

fn card(t: &Ticket, selected: bool, k: &Kit) -> El {
    let c = &k.c;
    let mut top = row().w_full().center_y().justify_between().gap(6.0).child(
        text(t.key.clone()).font(k.ty.small_medium).color(c.text_muted),
    );
    if t.flagged {
        top = top.child(blocked_badge(k));
    }
    let meta = [Some(t.status.as_str()), t.issue_type.as_deref()].into_iter().flatten().collect::<Vec<_>>().join(" · ");
    let key = t.key.clone();
    let body = col()
        .key(t.key.clone())
        .role("button")
        .label(format!("{} {}", t.key, t.summary))
        .w_full()
        .padding(10.0)
        .gap(6.0)
        .radius(k.radius.md)
        .fill(if selected { c.layer_02 } else { c.layer_01 })
        .border(1.0, if selected { c.border_strong } else { c.border_muted })
        .child(top)
        .child(text(t.summary.clone()).font(k.ty.ui).color(c.text_base).wrap().max_lines(3))
        .child(text(meta).font(k.ty.small).color(c.text_faint).truncate())
        .on_press(move |s: &mut State| s.select(&key));
    let body = k.interactive(body);
    if is_done(t) { body.opacity(0.5) } else { body }
}

fn blocked_badge(k: &Kit) -> El {
    let (bg, fg) = blocked_red();
    el().px(6.0).py(1.0).radius(4.0).fill(bg).child(text("Blocked").font(k.ty.small_medium).color(fg))
}

fn today(k: &Kit) -> El {
    let c = &k.c;
    col()
        .key("col-today")
        .w(TODAY_WIDTH)
        .h_full()
        .padding(16.0)
        .gap(10.0)
        .child(row().px(4.0).child(text("Today").font(k.ty.ui_medium).color(c.text_base)))
        .child(empty("Calendar not connected", k))
}

fn detail(t: &Ticket, k: &Kit) -> El {
    let c = &k.c;
    let field = |label: &str, value: String| {
        col()
            .gap(2.0)
            .child(text(label.to_owned()).font(k.ty.small).color(c.text_faint))
            .child(text(value).font(k.ty.ui).color(c.text_base))
    };
    let url = t.url.clone();
    let open = button("Open in Jira")
        .on_press_tx(move |_: &mut State, tx| {
            let _ = tx.open_url(&url);
        })
        .build(k)
        .key("open-in-jira");
    let mut head = row().w_full().center_y().gap(8.0).child(text(t.key.clone()).font(k.ty.ui_medium).color(c.text_muted));
    if t.flagged {
        head = head.child(blocked_badge(k));
    }
    let close = IconButton::new(&glyphs::CLOSE)
        .variant(IconButtonVariant::GhostMuted)
        .label("Close details")
        .on_press(|s: &mut State| s.inspector.set_open(false))
        .build(k)
        .key("close-detail");
    let head = head.child(el().grow(1.0)).child(close);
    col()
        .key("detail")
        .w_full()
        .padding(16.0)
        .gap(16.0)
        .child(head)
        .child(text(t.summary.clone()).font(k.ty.body_medium).color(c.text_base).wrap())
        .child(field("Status", t.status.clone()))
        .child(field("Type", t.issue_type.clone().unwrap_or_else(|| "-".into())))
        .child(field("Priority", t.priority.clone().unwrap_or_else(|| "-".into())))
        .child(field("Updated", t.updated.as_deref().map(relative).unwrap_or_else(|| "-".into())))
        .child(open)
}

/// "14:05" today, "27 Nov 14:05" otherwise.
fn clock(unix: i64) -> String {
    let Some(t) = Local.timestamp_opt(unix, 0).single() else { return "-".into() };
    if t.date_naive() == Local::now().date_naive() { t.format("%H:%M").to_string() } else { t.format("%-d %b %H:%M").to_string() }
}

fn relative(rfc3339: &str) -> String {
    let Ok(t) = DateTime::parse_from_rfc3339(rfc3339) else { return rfc3339.to_string() };
    let mins = (Utc::now() - t.with_timezone(&Utc)).num_minutes();
    match mins {
        m if m < 1 => "just now".into(),
        m if m < 60 => format!("{m}m ago"),
        m if m < 60 * 24 => format!("{}h ago", m / 60),
        m => format!("{}d ago", m / (60 * 24)),
    }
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
        url: format!("https://enroly.atlassian.net/browse/{key}"),
    };
    vec![
        t("ENROLY-6890", "Add retry to SITS student sync when the gateway times out", "To Do", "To Do", "Story", false),
        t("ENROLY-6882", "Document the risk region precedence rules", "Awaiting discovery", "To Do", "Task", false),
        t("ENROLY-6248", "Reduce visa status email cadence from 7 to 4 days", "In Progress", "In Progress", "Story", false),
        t("ENROLY-6880", "Offer letter preview renders blank for multi-course offers", "In Progress", "In Progress", "Bug", true),
        t("ENROLY-6268", "Tag catalog: hide archived tags from the bulk-apply menu", "Code Review", "In Progress", "Story", false),
        t("ENROLY-6871", "CAS export misses the passport expiry column", "Awaiting Testing", "In Progress", "Bug", false),
        t("ENROLY-6190", "Interview invitations respect risk-region config", "Awaiting Release", "In Progress", "Story", false),
        t("ENROLY-6938", "Fix typo in deposit reminder email", "Released", "Done", "Bug", false),
    ]
}
