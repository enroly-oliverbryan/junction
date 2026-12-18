//! The review pane as OpenCode Desktop draws its Review tab (`plugins/review/panel.js`): a
//! toolbar (the file list's toggle, the change source, the totals and the file's place among
//! them; the file arrows, Open in, Show all lines / Hide unchanged lines, Unified / Split, and
//! a close), the file list (a filter over the change tree, each file's change letter), and the
//! picked file's diff, whose lines take comments.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::path::Path;

use opencode_code_view::{DiffViewer, ExpandMode};
use opencode_feature_annotations::line_comments;
use opencode_feature_review::{self as engine, ChangeMode, SessionReview};
use opencode_ui::palette::Pal;
use opencode_ui::panel_chrome as chrome;
use rune::{Color, Cx, El, Icon, ScrollSpec, TextStyle, Tx, col, el, icon, row, text};
use rune_kit::diff::DiffMode;
use rune_kit::glyphs;
use rune_kit::{IconButton, IconButtonVariant, Kit};
use rune_theme_opencode::tree_icons;

use crate::State;

const BAR_H: f32 = 44.0;
/// The file list's width until dragged (`Settings::review_tree_width`; a double press on its
/// divider puts it back), and the least it and the diff beside it keep.
const TREE_W: f32 = 248.0;
const TREE_MIN_W: f32 = 160.0;
const DIFF_MIN_W: f32 = 240.0;
const UI: TextStyle = TextStyle::new(13.0, 440.0).lh(16.0).tracking(-0.04);
const UI_MEDIUM: TextStyle = TextStyle::new(13.0, 530.0).lh(16.0).tracking(-0.04);
const COUNT: TextStyle = TextStyle::new(11.0, 440.0).lh(13.0).tracking(0.05).features("'tnum' 1");

/// Desktop's review mark (`review`): a page with a diff's lines.
pub static REVIEW: Icon = Icon {
    name: "junction-review",
    view: 16.0,
    body: r#"<path d="M3.5 1.5H10L12.5 4V14.5H3.5V1.5Z" stroke="currentColor" stroke-linejoin="round" fill="none"/><path d="M8 5V9M6 7H10M6 11.5H10" stroke="currentColor" stroke-linecap="round" fill="none"/>"#,
};
static ARROW_LEFT: Icon = Icon {
    name: "review-arrow-left",
    view: 16.0,
    body: r#"<g transform="rotate(270 8 8)"><path d="M8 12.5V3.5M11.5 7L8 3.5L4.5 7" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" fill="none"/></g>"#,
};
static ARROW_RIGHT: Icon = Icon {
    name: "review-arrow-right",
    view: 16.0,
    body: r#"<g transform="rotate(90 8 8)"><path d="M8 12.5V3.5M11.5 7L8 3.5L4.5 7" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" fill="none"/></g>"#,
};
static UNIFIED: Icon = Icon {
    name: "review-unified",
    view: 16.0,
    body: r#"<path d="M14.5 13.5H1.5V2.5H14.5V13.5Z" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" fill="none"/><rect opacity="0.5" x="3" y="4" width="10" height="3" fill="currentColor"/><rect opacity="0.5" x="3" y="9" width="10" height="3" fill="currentColor"/>"#,
};
static SPLIT: Icon = Icon {
    name: "review-split",
    view: 16.0,
    body: r#"<path d="M14.5 13.5H1.5V2.5H14.5V13.5Z" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" fill="none"/><rect opacity="0.5" x="3" y="4" width="4" height="8" fill="currentColor"/><rect opacity="0.5" x="9" y="4" width="4" height="8" fill="currentColor"/>"#,
};
static EXPAND_LINES: Icon = Icon {
    name: "review-expand-lines",
    view: 16.0,
    body: r#"<path d="M10.5 4.5L8 2L5.5 4.5M10.5 11.5L8 14L5.5 11.5" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" fill="none"/><path d="M2.5 8H13.5" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
static COLLAPSE_LINES: Icon = Icon {
    name: "review-collapse-lines",
    view: 16.0,
    body: r#"<path d="M5.5 2.5L8 5L10.5 2.5M5.5 13.5L8 11L10.5 13.5" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" fill="none"/><path d="M2.5 8H13.5" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// Wrap lines: a line running on under itself.
static WRAP: Icon = Icon {
    name: "review-wrap",
    view: 16.0,
    body: r#"<path d="M2.5 3.5H13.5M2.5 8H11.25C12.4926 8 13.5 9.00736 13.5 10.25C13.5 11.4926 12.4926 12.5 11.25 12.5H8.5M2.5 12.5H5.5" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" fill="none"/><path d="M10 11L8.5 12.5L10 14" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// The chat header's button that opens and closes the review.
pub fn toggle(s: &State, k: &Kit) -> El {
    let open = s.review_open();
    let label = if open { "Close review" } else { "Review changes" };
    IconButton::new(&REVIEW)
        .label(label)
        .help(format!("{label}  ⌃⌘R"))
        .on_press(|s: &mut State| s.toggle_review())
        .build(k)
        .key("review-toggle")
}

/// The review of session `sid`, beside the chat.
pub fn pane(s: &State, k: &Kit, sid: &str) -> El {
    let p = &*crate::chat::palette(k);
    let sr = s.review.pane.sessions.get(sid);
    // One suggested commit's files, while the review shows it alone.
    let only = s.review_files();
    let order = sr.map(|sr| order(sr, only.as_ref())).unwrap_or_default();
    let active = sr.and_then(|sr| sr.active_path.clone());
    let diff = main(s, p, sid, sr, only.is_some() && order.is_empty());
    let body = if s.settings.review_tree {
        let split = rune_kit::SplitPane::horizontal(tree_ratio(s), file_list(s, p, sid, sr, active.as_deref(), only.as_ref()), diff)
            .key("review-files-split")
            .min_sizes(TREE_MIN_W, DIFF_MIN_W)
            .divider_color(p.border)
            .label("Resize the file list")
            .on_change(set_tree_ratio)
            .on_double_press(|s: &mut State| s.update_settings(|st| st.review_tree_width = None))
            .build(k);
        el().key("review-body").w_full().grow(1.0).min_h(0.0).on_layout(|s: &mut State, r| s.review.body_w = r[2]).child(split)
    } else {
        row().key("review-body").w_full().grow(1.0).min_h(0.0).items_stretch().child(diff)
    };
    let commits = commits_bar(s, k, p, sid).map(|bar| col().w_full().child(bar).child(el().w_full().h(1.0).fill(p.border)));
    col()
        .key("review")
        .w_full()
        .h_full()
        .min_w(0.0)
        .fill(p.bg_base)
        .child(toolbar(s, k, p, sid, sr, &order, active.as_deref(), only.as_ref()))
        .child(el().w_full().h(1.0).fill(p.border))
        .children(commits)
        .child(body)
}

/// The session's suggested commits, under the toolbar while it has any: All changes, then a
/// pill per commit, which shows its files' changes alone so it can be reviewed by itself; and
/// while one shows, a button opening its files in the editor from Settings.
fn commits_bar(s: &State, k: &Kit, p: &Pal, sid: &str) -> Option<El> {
    let commits: Vec<&crate::model::CommitSuggestion> = s.commits_for(sid).collect();
    if commits.is_empty() {
        return None;
    }
    let scope = s.review_scope().map(|c| c.id);
    let pill = |key: String, label: String, help: String, on: bool, pick: Option<i64>| {
        let mut b = el()
            .key(key)
            .h(26.0)
            .px(10.0)
            .radius(13.0)
            .center()
            .max_w(260.0)
            .fill(if on { p.layer2 } else { Color::TRANSPARENT })
            .border(1.0, if on { p.q.border_strong } else { p.border })
            .role("button")
            .checked(on)
            .label(label.clone())
            .help(help)
            .child(text(label).font(UI).color(if on { p.text } else { p.muted }).truncate());
        // Commits' subjects give way in a narrow review; All changes keeps its words.
        if pick.is_some() {
            b = b.shrink().min_w(0.0);
        }
        if !on {
            b = b.hover(p.hover).on_press(move |s: &mut State, tx: &mut Tx| s.review_commit(pick, tx));
        }
        b
    };
    let mut bar = row()
        .key("review-commits")
        .w_full()
        .min_w(0.0)
        .h(40.0)
        .px(8.0)
        .gap(6.0)
        .center_y()
        .clip_x()
        .child(text("Commits").font(COUNT).color(p.faint).mr(2.0))
        .child(pill("review-commit-all".into(), "All changes".into(), "Every uncommitted change".into(), scope.is_none(), None));
    for c in &commits {
        let n = c.files.len();
        let help = format!("Review this suggested commit alone: {n} file{}", if n == 1 { "" } else { "s" });
        bar = bar.child(pill(format!("review-commit-{}", c.id), crate::commits::subject(&c.message).to_owned(), help, scope == Some(c.id), Some(c.id)));
    }
    bar = bar.child(el().grow(1.0).min_w(0.0));
    if let Some(id) = scope {
        // Leaving Junction: the commit's files in the editor, as Open diff did before.
        let label = crate::editor::open_in_label(s.settings.editor.as_deref());
        let open = match crate::editor::mark(s.settings.editor.as_deref(), k.dark) {
            Some(mark) => IconButton::new(mark).label(label.clone()).help(format!("{label}: this commit's files")).on_press(move |s: &mut State| s.open_diff(id)).build(k),
            None => crate::view::button(label).help("Open this commit's files in the editor").on_press(move |s: &mut State| s.open_diff(id)).build(k),
        };
        bar = bar.child(open.key("review-commit-open-in"));
    }
    Some(bar)
}

/// The changes, or why there are none to show.
fn main(s: &State, p: &Pal, sid: &str, sr: Option<&SessionReview>, scope_empty: bool) -> El {
    let main = col().key("review-main").grow(1.0).shrink().min_w(0.0).h_full();
    let Some(sr) = sr else { return main.child(message(p, "review-loading", "Loading changes…", None)) };
    if scope_empty && sr.load.ready() {
        return main.child(message(p, "review-commit-empty", "Nothing left in this commit", Some("Its files have no uncommitted changes now: it may have been committed already.".into())));
    }
    let files = sr.meta.len();
    if files == 0 {
        if let Some(why) = sr.load.failed() {
            let sid = sid.to_owned();
            let retry = el()
                .key("review-retry")
                .h(28.0)
                .px(10.0)
                .radius(6.0)
                .center()
                .fill(p.layer2)
                .hover(p.hover)
                .role("button")
                .label("Try again")
                .child(text("Try again").font(UI_MEDIUM).color(p.text))
                .on_press(move |s: &mut State| engine::refresh(s, &sid));
            return main.child(message(p, "review-failed", "Couldn't read the changes", Some(why.to_owned())).child(retry));
        }
        if !sr.load.ready() {
            return main.child(message(p, "review-loading", "Loading changes…", None));
        }
        if sr.load.no_git() {
            return main.child(message(p, "review-no-git", "Not a git repository", Some("This session's folder isn't under version control, so there are no changes to review.".into())));
        }
        return main.child(message(p, "review-empty", "No file changes yet", Some(sr.mode.empty_label().to_owned())));
    }
    let (get, get_mut) = (sid.to_owned(), sid.to_owned());
    let viewer = DiffViewer::new(
        format!("review-diff-{sid}"),
        move |s: &State| s.review.pane.sessions.get(&get).map_or(&s.review.pane.empty_diffs, |r| &r.diffs),
        move |s: &mut State| {
            let review = &mut s.review.pane;
            match review.sessions.get_mut(&get_mut) {
                Some(r) => &mut r.diffs,
                None => &mut review.empty_diffs,
            }
        },
    )
    // Its own rail draws the box by scroll position and the marks by row, which wrapped lines
    // set apart: the review draws one in rows only (`rail.rs`).
    .overview(false)
    .on_fetch_text(|s: &mut State, f: usize| engine::request_file_text(s, f))
    .notes(super::notes(sid))
    .build(s, p);
    let pane_sid = sid.to_owned();
    main.child(
        col()
            .key(format!("review-diff-pane-{sid}"))
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            // Narrower than a split diff reads, the diff goes unified without changing the setting.
            .on_layout_tx(move |s: &mut State, r: [f32; 4], tx: &mut Tx| {
                if engine::set_pane_width(s, &pane_sid, r[2], false) {
                    tx.instant();
                } else {
                    tx.live_only();
                }
            })
            .child(row().w_full().grow(1.0).min_h(0.0).items_stretch().child(viewer.grow(1.0).min_w(0.0)).children(super::rail::rail(s, p, sid))),
    )
}

/// Desktop's empty Review: a title and a line under it, centred.
fn message(p: &Pal, key: &'static str, title: &str, detail: Option<String>) -> El {
    col()
        .key(key)
        .w_full()
        .grow(1.0)
        .center()
        .gap(8.0)
        .padding(24.0)
        .pb(120.0)
        .child(icon(&REVIEW, 20.0).color(p.icon_muted).mb(4.0))
        .child(text(title.to_owned()).font(UI_MEDIUM).color(p.text).wrap())
        .children(detail.map(|d| text(d).font(TextStyle::new(13.0, 440.0).lh(20.0)).color(p.muted).wrap().max_w(320.0)))
}

/// The toolbar: the file list's toggle, the source, the totals and the file's place; the file
/// arrows, Open in, the line folding, the layout, and a close.
#[allow(clippy::too_many_arguments)]
fn toolbar(s: &State, k: &Kit, p: &Pal, sid: &str, sr: Option<&SessionReview>, order: &[String], active: Option<&str>, only: Option<&HashSet<String>>) -> El {
    // A narrow review leaves out the totals and the file's place, then the line folding.
    let width = s.review_width();
    let (compact, tight) = (width < 760.0, width < 660.0);
    let tree_open = s.settings.review_tree;
    let tree = el()
        .key("review-tree-toggle")
        .size(32.0, 28.0)
        .radius(6.0)
        .center()
        .fill(if tree_open { p.layer2 } else { Color::TRANSPARENT })
        .hover(if tree_open { p.layer2 } else { p.hover })
        .role("button")
        .label(if tree_open { "Hide the file list" } else { "Show the file list" })
        .help(if tree_open { "Hide the file list" } else { "Show the file list" })
        .child(icon(&chrome::FILETREE, 16.0).color(p.icon))
        .on_press(|s: &mut State| {
            let open = !s.settings.review_tree;
            s.update_settings(|st| st.review_tree = open);
        });
    let mut start = row().key("review-toolbar-start").gap(8.0).center_y().shrink().min_w(0.0).clip_x().child(tree);
    if let Some(sr) = sr {
        start = start.child(sources(s, p, sid, sr));
        let (added, removed) = sr.meta.iter().filter(|m| only.is_none_or(|o| o.contains(&m.path))).fold((0, 0), |(a, d), m| (a + m.additions, d + m.deletions));
        if added + removed > 0 && !compact {
            start = start.child(counts(p, added, removed));
        }
        if !order.is_empty() && !compact {
            let at = active.and_then(|a| order.iter().position(|o| o == a)).map_or(1, |i| i + 1);
            start = start.child(text(format!("{at}/{}", order.len())).font(COUNT).color(p.faint));
        }
    }
    let index = active.and_then(|a| order.iter().position(|o| o == a));
    let step = |by: isize| -> Option<String> {
        if order.is_empty() {
            return None;
        }
        let at = index.unwrap_or(0) as isize;
        let n = order.len() as isize;
        Some(order[(((at + by) % n + n) % n) as usize].clone())
    };
    let arrows = row()
        .gap(2.0)
        .child(arrow(p, sid, "review-prev-file", &ARROW_LEFT, "Previous file", step(-1)))
        .child(arrow(p, sid, "review-next-file", &ARROW_RIGHT, "Next file", step(1)));
    let mut end = row().key("review-toolbar-end").gap(8.0).center_y().child(arrows);
    if let Some(path) = active {
        let (sid, path) = (sid.to_owned(), path.to_owned());
        let label = crate::editor::open_in_label(s.settings.editor.as_deref());
        end = end.child(
            IconButton::new(crate::editor::mark(s.settings.editor.as_deref(), k.dark).unwrap_or(&glyphs::FILE_CODE))
                .label(label.clone())
                .help(format!("{label}: this file"))
                .on_press(move |s: &mut State| open_in_editor(s, &sid, &path))
                .build(k)
                .key("review-open-in"),
        );
    }
    let expand = s.review.pane.expand_mode;
    end = end.children((!tight).then(|| segmented(
        p,
        "review-expand",
        [
            ("review-expand-all", &EXPAND_LINES, "Show all lines", expand == ExpandMode::Expand, ExpandMode::Expand),
            ("review-collapse-unchanged", &COLLAPSE_LINES, "Hide unchanged lines", expand == ExpandMode::Collapse, ExpandMode::Collapse),
        ],
        super::set_expand,
    )));
    let wrap = s.settings.review_wrap;
    let wrap_help = if wrap { "Don't wrap long lines" } else { "Wrap long lines" };
    end = end.child(
        el()
            .key("review-wrap")
            .size(32.0, 28.0)
            .radius(6.0)
            .center()
            .fill(if wrap { p.layer2 } else { Color::TRANSPARENT })
            .hover(if wrap { p.layer2 } else { p.hover })
            .role("button")
            .checked(wrap)
            .label("Wrap long lines")
            .help(wrap_help)
            .child(icon(&WRAP, 16.0).color(if wrap { p.icon } else { p.icon_muted }))
            .on_press(move |s: &mut State, tx: &mut Tx| {
                tx.instant();
                super::set_wrap(s, !wrap);
            }),
    );
    let style = s.review.pane.diff_mode;
    end = end.child(segmented(
        p,
        "review-style",
        [
            ("review-style-unified", &UNIFIED, "Unified diff", style == DiffMode::Unified, DiffMode::Unified),
            ("review-style-split", &SPLIT, "Split diff", style == DiffMode::Split, DiffMode::Split),
        ],
        super::set_style,
    ));
    let close = IconButton::new(&glyphs::CLOSE)
        .variant(IconButtonVariant::GhostMuted)
        .label("Close review")
        .help("Close review  ⌃⌘R")
        .on_press(|s: &mut State| s.toggle_review())
        .build(k)
        .key("review-close");
    row()
        .key("review-toolbar")
        .w_full()
        .min_w(0.0)
        .h(BAR_H)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .clip_x()
        .child(start)
        .child(el().grow(1.0).min_w(0.0))
        .child(end)
        .child(close)
}

/// The change source: the folder's uncommitted changes, the branch's against the default
/// branch (while it's on another), or the last turn's.
fn sources(_s: &State, p: &Pal, sid: &str, sr: &SessionReview) -> El {
    let branch = matches!((&sr.branch_current, &sr.branch_default), (Some(c), Some(d)) if !c.is_empty() && !d.is_empty() && c != d);
    let modes: &[ChangeMode] = if branch { &[ChangeMode::Git, ChangeMode::Branch, ChangeMode::Turn] } else { &[ChangeMode::Git, ChangeMode::Turn] };
    let mut track = row().key("review-source").h(28.0).center_y().radius(6.0).fill(p.layer1).box_shadow(Pal::ring_out(p.border));
    for &mode in modes {
        let on = sr.mode == mode;
        let (label, help) = match mode {
            ChangeMode::Git => ("Uncommitted", "The folder's uncommitted changes".to_owned()),
            ChangeMode::Branch => ("Branch", format!("{} against {}", sr.branch_current.as_deref().unwrap_or_default(), sr.branch_default.as_deref().unwrap_or_default())),
            ChangeMode::Turn => ("Last turn", "What the agent's last turn changed".to_owned()),
        };
        let mut b = el()
            .key(format!("review-source-{}", mode.name()))
            .h(28.0)
            .px(10.0)
            .radius(6.0)
            .center()
            .fill(if on { p.bg_base } else { Color::TRANSPARENT })
            .box_shadow(Pal::ring_out(if on { p.q.border_strong } else { Color::TRANSPARENT }))
            .role("button")
            .checked(on)
            .label(label)
            .help(help)
            .child(text(label).font(UI).color(if on { p.text } else { p.muted }));
        if !on {
            let sid = sid.to_owned();
            b = b.hover(p.hover).on_press(move |s: &mut State| super::set_source(s, &sid, mode));
        }
        track = track.child(b);
    }
    track
}

/// `DiffChanges`: `+N` and `-M`.
fn counts(p: &Pal, added: u32, removed: u32) -> El {
    row()
        .key("review-stats")
        .gap(6.0)
        .center_y()
        .child(text(format!("+{added}")).font(COUNT).color(p.success))
        .child(text(format!("-{removed}")).font(COUNT).color(p.danger))
}

/// A file arrow, quiet and inert without changes.
fn arrow(p: &Pal, sid: &str, key: &'static str, glyph: &'static Icon, help: &'static str, go: Option<String>) -> El {
    let b = el().key(key).size(30.0, 28.0).radius(6.0).center().role("button").label(help).help(help);
    match go {
        Some(path) => {
            let sid = sid.to_owned();
            b.hover(p.hover).child(icon(glyph, 16.0).color(p.icon)).on_press(move |s: &mut State, tx: &mut Tx| show_file(s, &sid, &path, tx))
        }
        None => b.child(icon(glyph, 16.0).color(p.icon.alpha(p.icon.a * 0.35))).inert(),
    }
}

/// `segmented-control-v2`: a track of icon buttons, the picked one raised.
fn segmented<T: Copy + 'static>(p: &Pal, key: &'static str, items: [(&'static str, &'static Icon, &'static str, bool, T); 2], pick: fn(&mut State, T)) -> El {
    let mut track = row().key(key).h(28.0).center_y().radius(6.0).fill(p.layer1).box_shadow(Pal::ring_out(p.border));
    for (k, glyph, help, on, value) in items {
        let mut b = el()
            .key(k)
            .size(36.0, 28.0)
            .radius(6.0)
            .center()
            .fill(if on { p.bg_base } else { Color::TRANSPARENT })
            .box_shadow(Pal::ring_out(if on { p.q.border_strong } else { Color::TRANSPARENT }))
            .role("button")
            .checked(on)
            .label(help)
            .help(help)
            .child(icon(glyph, 16.0).color(if on { p.icon } else { p.icon_muted }));
        if !on {
            b = b.hover(p.hover).on_press(move |s: &mut State, tx: &mut Tx| {
                tx.instant();
                pick(s, value);
            });
        }
        track = track.child(b);
    }
    track
}

/// The file list: a filter over the change tree, or the files it matches.
fn file_list(s: &State, p: &Pal, sid: &str, sr: Option<&SessionReview>, active: Option<&str>, only: Option<&HashSet<String>>) -> El {
    let filter = chrome::filter_field(
        p,
        "review-filter",
        &s.review.filter,
        "review-filter-frame",
        "Filter files",
        |s: &mut State| &mut s.review.filter,
        // Enter shows the first file that matches.
        |s: &mut State, tx: &mut Tx| {
            let Some(sid) = s.review_session().map(str::to_owned) else { return };
            let query = s.review.filter.text.trim().to_owned();
            if let Some(first) = s.review.pane.sessions.get(&sid).map(|sr| matches(sr, &query, s.review_files().as_ref())).and_then(|m| m.into_iter().next()) {
                show_file(s, &sid, &first, tx);
            }
        },
        |s: &mut State, _: &mut Tx| s.review.filter = rune::TextEdit::new(""),
        false,
        |_: &mut State, _: &rune::KeyEvent, _: &mut Tx| false,
    );
    let query = s.review.filter.text.trim();
    let rows = match sr {
        None => col().child(text("Loading…").font(UI).color(p.muted).px(16.0).pt(8.0)),
        Some(sr) if sr.meta.is_empty() => col().child(text(if sr.load.ready() { "No changes" } else { "Loading…" }).font(UI).color(p.muted).px(16.0).pt(8.0)),
        Some(sr) if !query.is_empty() => filtered(p, sid, sr, query, active, only),
        Some(sr) => tree(p, sid, sr, active, only),
    };
    col()
        .key("review-files")
        .w_full()
        .h_full()
        .min_w(0.0)
        .pt(8.0)
        .child(filter)
        .child(rows.key("review-file-rows").w_full().grow(1.0).min_h(0.0).px(4.0).pb(8.0).scroll(ScrollSpec { stick_bottom: false }))
}

/// The review's body as last laid out, less the divider; the review's width before its first
/// layout.
fn body_span(s: &State) -> f32 {
    let w = if s.review.body_w > 0.0 { s.review.body_w } else { s.review_width() };
    (w - 1.0).max(1.0)
}

/// The file list's share of the review's body.
fn tree_ratio(s: &State) -> f32 {
    (s.settings.review_tree_width.unwrap_or(TREE_W) / body_span(s)).clamp(0.0, 1.0)
}

/// The divider beside the file list moved to `ratio` of the body: the file list keeps that
/// width as the review widens or narrows.
fn set_tree_ratio(s: &mut State, ratio: f32) {
    let w = (ratio * body_span(s)).round();
    if s.settings.review_tree_width != Some(w) {
        s.update_settings(|st| st.review_tree_width = Some(w));
    }
}

/// The change tree: folders open until shut, each file its change letter.
fn tree(p: &Pal, sid: &str, sr: &SessionReview, active: Option<&str>, only: Option<&HashSet<String>>) -> El {
    let mut list = col().role("tree").label("Changed files");
    for i in 0..sr.tree.visible_len() {
        let Some((node, tr)) = sr.tree.row(i) else { continue };
        let (id, dir) = (tr.id.to_owned(), node.dir);
        // A suggested commit shown alone: its files and the folders they're in.
        if let Some(only) = only {
            let keep = if dir { only.iter().any(|f| f.starts_with(&format!("{id}/"))) } else { only.contains(&id) };
            if !keep {
                continue;
            }
        }
        let glyph = (!dir).then(|| tree_icons::file(node.name.as_str()));
        let on = active == Some(tr.id);
        let mut r = chrome::tree_row_in(p, node.name.as_str(), tr.depth, dir.then(|| sr.tree.is_expanded(tr.id)), glyph, on, chrome::PIERRE).key(format!("rt:{id}"));
        let sid = sid.to_owned();
        if dir {
            r = r.on_press(move |s: &mut State, tx: &mut Tx| {
                tx.instant();
                let open = s.review.pane.sessions.get(&sid).is_some_and(|sr| sr.tree.is_expanded(&id));
                engine::expand_folder(s, &sid, &id, !open);
            });
        } else {
            if let Some(m) = node.data.as_ref() {
                r = r.child(chrome::change_letter(p, m.status).ml(6.0));
            }
            r = r.on_press(move |s: &mut State, tx: &mut Tx| show_file(s, &sid, &id, tx));
        }
        list = list.child(r);
    }
    list
}

/// The files the filter matches, each with its folder and counts.
fn filtered(p: &Pal, sid: &str, sr: &SessionReview, query: &str, active: Option<&str>, only: Option<&HashSet<String>>) -> El {
    let found = matches(sr, query, only);
    if found.is_empty() {
        return col().child(text("No matches").font(UI).color(p.muted).px(12.0).pt(8.0));
    }
    let mut list = col().role("listbox");
    for path in found {
        let on = active == Some(path.as_str());
        let (dir, name) = opencode_kit::path::split(&path);
        let t = tree_icons::file(name);
        let meta = sr.meta.iter().find(|m| m.path == path);
        let sid = sid.to_owned();
        let mut r = row()
            .key(format!("rf:{path}"))
            .w_full()
            .h(28.0)
            .px(6.0)
            .gap(5.0)
            .center_y()
            .radius(5.0)
            .fill(if on { p.pressed } else { Color::TRANSPARENT })
            .hover(p.hover)
            .role("option")
            .label(path.clone())
            .child(icon(t.icon(), 16.0).color(if on { t.color(p.dark) } else { p.icon_muted }))
            .child(text(name.to_owned()).font(chrome::PIERRE).color(p.text).shrink().min_w(0.0).truncate_fade())
            .child(text(dir.to_owned()).font(chrome::PIERRE).color(p.faint).grow(1.0).shrink().min_w(0.0).truncate_fade());
        if let Some(m) = meta {
            r = r.child(counts(p, m.additions, m.deletions));
        }
        let go = path.clone();
        list = list.child(r.on_press(move |s: &mut State, tx: &mut Tx| show_file(s, &sid, &go, tx)));
    }
    list
}

/// The changed files whose path holds `query`, in the tree's order.
fn matches(sr: &SessionReview, query: &str, only: Option<&HashSet<String>>) -> Vec<String> {
    let all: Vec<String> = order(sr, only);
    engine::data::filter_review_files(&all, query)
}

/// The changed files in the tree's order: folders before files at each level, by name; only
/// those in `only` when given (a suggested commit's).
pub(crate) fn order(sr: &SessionReview, only: Option<&HashSet<String>>) -> Vec<String> {
    let mut paths: Vec<String> = sr.meta.iter().filter(|m| only.is_none_or(|o| o.contains(&m.path))).map(|m| m.path.clone()).collect();
    paths.sort_by(|a, b| tree_order(a, b));
    paths
}

fn tree_order(a: &str, b: &str) -> Ordering {
    let (pa, pb): (Vec<&str>, Vec<&str>) = (a.split('/').collect(), b.split('/').collect());
    for i in 0..pa.len().min(pb.len()) {
        if pa[i] == pb[i] {
            continue;
        }
        let (a_dir, b_dir) = (i + 1 < pa.len(), i + 1 < pb.len());
        if a_dir != b_dir {
            return if a_dir { Ordering::Less } else { Ordering::Greater };
        }
        return pa[i].to_lowercase().cmp(&pb[i].to_lowercase()).then(pa[i].cmp(pb[i]));
    }
    pa.len().cmp(&pb.len())
}

/// Shows `path` in session `sid`'s diff.
pub(crate) fn show_file(s: &mut State, sid: &str, path: &str, tx: &mut Tx) {
    tx.instant();
    if let Some(sr) = s.review.pane.sessions.get_mut(sid) {
        sr.show(path);
    }
    engine::request_missing_file_texts(s, sid);
}

/// Opens `path` of session `sid`'s folder in the editor from Settings, at the diff's selected
/// line when there is one.
pub(crate) fn open_in_editor(s: &mut State, sid: &str, path: &str) {
    let Some(dir) = opencode_feature_review::ReviewHost::session_directory(s, sid) else { return };
    let line = s.review.pane.sessions.get(sid).and_then(|sr| opencode_feature_annotations::line_comments::host::diff_doc_selection(&sr.diffs)).map(|r| r.ordered().0);
    let target = crate::editor::Target { path: Path::new(dir).join(path), line, column: None };
    crate::editor::open(&target, s.settings.editor.as_deref());
}

/// The Comment button over lines selected in the diff, and the window as it measures it.
pub fn overlays(s: &State, p: &Pal, cx: &mut Cx<State>) -> Vec<El> {
    use line_comments::selection::State as Sel;
    if s.review_session().is_none() || matches!(s.review.comments.selection, Sel::Idle) {
        return Vec::new();
    }
    // The button keeps inside the window, which it measures as OpenCode Desktop's `zoomed` root:
    // laid in as a selection starts, so it's measured by the time the button shows.
    let window = el().key("zoomed").absolute(0.0, 0.0).w_full().h_full();
    std::iter::once(window).chain(line_comments::selection::toolbar(s, p, cx)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_go_in_the_trees_order() {
        let mut paths = vec!["b.ts", "src/z.ts", "a.ts", "src/lib/x.ts", "README.md"];
        paths.sort_by(|a, b| tree_order(a, b));
        assert_eq!(paths, ["src/lib/x.ts", "src/z.ts", "a.ts", "b.ts", "README.md"]);
    }
}
