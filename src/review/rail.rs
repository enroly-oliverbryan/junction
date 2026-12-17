//! The review diff's overview rail along its right edge: where the file changed (added, removed,
//! or both, as opencode-code-view's rail marks them), where comments are, and a box over the rows
//! on screen; a press or drag on it scrolls the diff there.
//!
//! opencode-code-view's own rail places its marks by row but its box by scroll position, so
//! with wrapped lines (rows taller than one line) the two disagree and the marks drift away from
//! the changes. Here both are in rows: the box is the diff's visible rows (`DiffState::visible_rows`),
//! so a mark is under the box exactly when its change is on screen, wrapped or not.

use opencode_code_view::DiffDocState;
use opencode_code_view::diff::overview::jump_to_row;
use opencode_feature_annotations::line_comments::LineCommentsHost;
use opencode_ui::palette::Pal;
use rune::{Color, Drag, El, Phase, Tx, col, el};
use rune_kit::diff::{LineKind, Side};

use crate::State;

pub const RAIL_W: f32 = 14.0;
/// Diffs shorter than this fit without a rail, as opencode-code-view's.
const MIN_ROWS: usize = 24;
/// The least height a mark or the box is drawn at.
const MIN_MARK_H: f32 = 2.0;
const MIN_BOX_H: f32 = 16.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Added,
    Removed,
    Mixed,
}

/// A run of changed lines: its first and last rows and what it does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mark {
    pub rows: (usize, usize),
    pub kind: Kind,
}

/// The shown files' runs of changed lines, by the rows they're drawn on: each hunk's changed
/// lines between context lines, as opencode-code-view's rail groups them.
pub fn marks(doc: &DiffDocState) -> Vec<Mark> {
    let st = &doc.state;
    let files = doc.files();
    let shown = match st.only() {
        Some(f) => f..(f + 1).min(files.len()),
        None => 0..files.len(),
    };
    let mut out = Vec::new();
    for f in shown {
        if st.collapsed(f) {
            continue;
        }
        for hunk in &files[f].hunks {
            let mut run: Option<(usize, usize, bool, bool)> = None;
            let mut flush = |run: &mut Option<(usize, usize, bool, bool)>| {
                if let Some((lo, hi, add, del)) = run.take() {
                    let kind = match (add, del) {
                        (true, true) => Kind::Mixed,
                        (true, false) => Kind::Added,
                        _ => Kind::Removed,
                    };
                    out.push(Mark { rows: (lo, hi), kind });
                }
            };
            for line in &hunk.lines {
                let at = match line.kind {
                    LineKind::Context => {
                        flush(&mut run);
                        continue;
                    }
                    LineKind::Added => line.new.and_then(|n| st.row_of_line(f, Side::New, n)),
                    LineKind::Removed => line.old.and_then(|n| st.row_of_line(f, Side::Old, n)),
                };
                let Some(row) = at else { continue };
                let (add, del) = (line.kind == LineKind::Added, line.kind == LineKind::Removed);
                run = Some(match run {
                    Some((lo, hi, a, d)) => (lo.min(row), hi.max(row), a || add, d || del),
                    None => (row, row, add, del),
                });
            }
            flush(&mut run);
        }
    }
    out
}

/// `rows` of `total` along a rail `h` tall: its top and height, at least `min` tall and inside.
fn span(rows: (usize, usize), total: usize, h: f32, min: f32) -> (f32, f32) {
    let per = h / total.max(1) as f32;
    let top = rows.0 as f32 * per;
    let height = ((rows.1 + 1 - rows.0) as f32 * per).max(min);
    (top.min((h - height).max(0.0)), height)
}

/// The rail for session `sid`'s diff, beside it; none for a short diff.
pub fn rail(s: &State, p: &Pal, sid: &str) -> Option<El> {
    let sr = s.review.pane.sessions.get(sid)?;
    let doc = &sr.diffs;
    let total = doc.state.row_count();
    if total < MIN_ROWS {
        return None;
    }
    let h = s.review.rail_h;
    let mut layer = el().key("marks").absolute(0.0, 0.0).w(RAIL_W).h(h.max(0.0));
    if h > 1.0 {
        for (i, m) in marks(doc).into_iter().enumerate() {
            let (top, height) = span(m.rows, total, h, MIN_MARK_H);
            let bar = |key: String, x: f32, w: f32, c: Color| el().key(key).absolute(x, top).size(w, height).radius(1.0).fill(c);
            layer = match m.kind {
                Kind::Added => layer.child(bar(format!("m{i}"), 3.0, 8.0, p.success)),
                Kind::Removed => layer.child(bar(format!("m{i}"), 3.0, 8.0, p.danger)),
                Kind::Mixed => layer.child(bar(format!("m{i}d"), 3.0, 4.0, p.danger)).child(bar(format!("m{i}a"), 7.0, 4.0, p.success)),
            };
        }
        // The comments on the shown file, at the lines they're under.
        let comments = s.line_comments().session(&s.active_server(), sid).into_iter().flat_map(|c| c.list.iter());
        for (i, c) in comments.enumerate() {
            let Some(f) = doc.file_index(&c.file).filter(|f| doc.state.only().is_none_or(|o| o == *f)) else { continue };
            let Some(row) = doc.state.row_of_line(f, c.selection.anchor_side(), c.selection.anchor_line()) else { continue };
            let (top, _) = span((row, row), total, h, MIN_MARK_H);
            layer = layer.child(el().key(format!("c{i}")).absolute(1.0, top).size(12.0, 2.0).radius(1.0).fill(p.interactive));
        }
        let vis = doc.state.visible_rows();
        if !vis.is_empty() && !(vis.start == 0 && vis.end >= total) {
            let (top, height) = span((vis.start, vis.end.saturating_sub(1).max(vis.start)), total, h, MIN_BOX_H);
            layer = layer.child(
                el().key("box").absolute(1.0, top).size(RAIL_W - 2.0, height).radius(3.0).fill(p.text.alpha(0.08)).border(1.0, p.text.alpha(0.14)),
            );
        }
    }
    let (scroll_key, drag_sid) = (format!("review-diff-{sid}/scroll-scroll-area/scroll"), sid.to_owned());
    Some(
        col()
            .key("review-rail")
            .w(RAIL_W)
            .h_full()
            .fill(p.code_bg)
            .border_sides([0.0, 0.0, 0.0, 0.5], p.border_muted)
            .role("navigation")
            .label("Changes in this file")
            .wheel_scrolls(scroll_key)
            .on_layout(|s: &mut State, r| {
                if (s.review.rail_h - r[3]).abs() >= 0.5 {
                    s.review.rail_h = r[3];
                }
            })
            .on_drag(move |s: &mut State, d: &mut Drag, tx: &mut Tx| scrub(s, &drag_sid, d, tx))
            .child(layer),
    )
}

/// The diff takes its visible rows without asking for a redraw (rune-kit's `DiffView` keeps
/// them quietly as it scrolls): the rail's box follows them from `poll`. True when they moved.
pub fn follow(s: &mut State) -> bool {
    let Some(sid) = s.review_session() else { return false };
    let vis = s.review.pane.sessions.get(sid).map(|sr| sr.diffs.state.visible_rows());
    if vis == s.review.rail_rows {
        return false;
    }
    s.review.rail_rows = vis;
    true
}

/// A press or drag on the rail: the rows on screen centre on the pointer.
fn scrub(s: &mut State, sid: &str, d: &Drag, tx: &mut Tx) {
    if d.phase == Phase::Up || !d.y.is_finite() || d.h <= 1.0 {
        return;
    }
    let Some(sr) = s.review.pane.sessions.get_mut(sid) else { return };
    let doc = &mut sr.diffs;
    let total = doc.state.row_count();
    if total == 0 {
        return;
    }
    let shown = doc.state.visible_rows().len().max(1);
    let at = (d.y / d.h).clamp(0.0, 1.0) * total as f32;
    let top = (at - shown as f32 / 2.0).round().clamp(0.0, total.saturating_sub(shown) as f32) as usize;
    if doc.state.visible_rows().start != top {
        jump_to_row(doc, top, tx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_keep_inside_the_rail_and_a_least_height() {
        assert_eq!(span((0, 9), 100, 200.0, 2.0), (0.0, 20.0));
        assert_eq!(span((50, 50), 100, 200.0, 2.0), (100.0, 2.0));
        let (top, h) = span((99, 99), 100, 200.0, 16.0);
        assert_eq!((top, h), (184.0, 16.0), "a box at the end stays inside");
    }

    #[test]
    fn the_long_files_changes_are_marked_in_order() {
        let mut s = crate::init();
        crate::scene_review_long(&mut s);
        let sid = s.review_session().unwrap().to_owned();
        let doc = &s.review.pane.sessions[&sid].diffs;
        let m = marks(doc);
        assert!(m.len() >= 4, "{m:?}");
        assert!(m.windows(2).all(|w| w[0].rows.0 < w[1].rows.0));
        assert!(m.iter().any(|m| m.kind == Kind::Mixed) && m.iter().any(|m| m.kind == Kind::Added));
    }
}
