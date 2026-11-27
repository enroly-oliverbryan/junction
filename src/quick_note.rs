//! The quick note box: a hidden, non-activating panel that a global shortcut shows at the mouse
//! cursor. Enter hands the note to the main window (which stores it) and hides the box; Escape or
//! clicking elsewhere hides it without saving. The app it was summoned over keeps focus after.

use rune::{
    AppHandle, Cx, DisplayTarget, El, Key, KeyEvent, OverlayPlacement, TextEdit, Tx, col, row, text, text_input,
};

use crate::State;
use crate::theme::{self, Theme};

pub const SIZE: (f32, f32) = (380.0, 52.0);
/// Offset from the pointer, so the box doesn't sit under it.
const OFFSET: (f32, f32) = (4.0, 8.0);
/// Gap kept between the box and a display edge.
const MARGIN: f32 = 8.0;

pub struct QuickNote {
    pub field: TextEdit,
    /// The main window's theme, pushed whenever it changes.
    pub theme: Option<Theme>,
    me: Option<AppHandle<QuickNote>>,
    main: Option<AppHandle<State>>,
}

impl QuickNote {
    pub fn new(me: Option<AppHandle<QuickNote>>, main: Option<AppHandle<State>>) -> Self {
        let mut field = TextEdit::new("");
        field.focused = true;
        QuickNote { field, theme: None, me, main }
    }

    pub fn dismiss(&mut self, tx: &mut Tx) {
        self.field.clear();
        self.field.focused = true;
        tx.close_window();
    }

    fn submit(&mut self, tx: &mut Tx) {
        let note = self.field.text.trim().to_owned();
        if !note.is_empty()
            && let Some(main) = &self.main
        {
            main.update(move |s: &mut State, _| s.add_note(&note));
        }
        self.dismiss(tx);
    }
}

/// The mouse cursor in top-down global points (origin at the primary display's top-left), the
/// space `DisplayTarget::Primary` + `OverlayPlacement::Rect` takes. Rune has no public query for
/// this, so read it from CoreGraphics (safe bindings, no Accessibility permission needed).
#[cfg(target_os = "macos")]
fn cursor_point() -> Option<(f32, f32)> {
    use objc2_core_graphics::CGEvent;
    let event = CGEvent::new(None)?;
    let p = CGEvent::location(Some(&event));
    Some((p.x as f32, p.y as f32))
}

#[cfg(not(target_os = "macos"))]
fn cursor_point() -> Option<(f32, f32)> {
    None
}

/// Top-left of the box: just below-right of the cursor, kept inside the display the cursor is on.
/// `displays` are `[x, y, width, height]` in the cursor's coordinate space.
pub fn place(cursor: (f32, f32), displays: &[[f64; 4]], size: (f32, f32)) -> (f32, f32) {
    let (cx, cy) = cursor;
    let mut x = cx + OFFSET.0;
    let mut y = cy + OFFSET.1;
    let on = displays.iter().find(|[dx, dy, dw, dh]| {
        let (dx, dy, dw, dh) = (*dx as f32, *dy as f32, *dw as f32, *dh as f32);
        cx >= dx && cx < dx + dw && cy >= dy && cy < dy + dh
    });
    if let Some([dx, dy, dw, dh]) = on {
        let (dx, dy, dw, dh) = (*dx as f32, *dy as f32, *dw as f32, *dh as f32);
        // Past the right edge: end at it. Past the bottom: open above the cursor instead.
        if x + size.0 > dx + dw - MARGIN {
            x = dx + dw - MARGIN - size.0;
        }
        if y + size.1 > dy + dh - MARGIN {
            y = cy - OFFSET.1 - size.1;
        }
        x = x.max(dx + MARGIN);
        y = y.max(dy + MARGIN);
    }
    (x, y)
}

pub fn summon(s: &mut QuickNote, tx: &mut Tx) {
    let Some(me) = s.me.clone() else { return };
    if let Some(cursor) = cursor_point() {
        let bounds: Vec<[f64; 4]> = rune::displays().iter().map(|d| d.native_bounds()).collect();
        let (x, y) = place(cursor, &bounds, SIZE);
        me.place(DisplayTarget::Primary, OverlayPlacement::Rect { x, y, width: SIZE.0, height: SIZE.1 });
    }
    s.field.focused = true;
    tx.focus_when_shown("note", false);
    me.show();
}

pub fn view(s: &QuickNote, _: &mut Cx<QuickNote>) -> El {
    let k = theme::kit(s.theme.as_ref());
    let c = &k.c;
    let field = text_input(&s.field, k.ty.body.lh(24.0))
        .key("note")
        .label("Quick note")
        .single_line()
        .grow(1.0)
        .color(c.text_base)
        .placeholder("Quick note · Enter to save, Esc to cancel", c.text_faint)
        .on_edit(|s: &mut QuickNote| &mut s.field)
        .on_input_key(|s: &mut QuickNote, ev: &KeyEvent, tx: &mut Tx| {
            if ev.key != Key::Escape {
                return false;
            }
            s.dismiss(tx);
            true
        })
        .on_submit(|s: &mut QuickNote, tx: &mut Tx| s.submit(tx));
    col().key("panel").w_full().h_full().radius(12.0).clip_rounded(12.0).fill(c.bg_base).border(1.0, c.border_strong).child(
        row()
            .h_full()
            .px(14.0)
            .gap(10.0)
            .center_y()
            .window_drag()
            .child(text("✎").font(k.ty.body.lh(24.0)).color(c.text_muted))
            .child(field),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: [f64; 4] = [0.0, 0.0, 1512.0, 982.0];
    const RIGHT: [f64; 4] = [1512.0, -200.0, 1920.0, 1080.0];

    #[test]
    fn opens_below_right_of_the_cursor() {
        assert_eq!(place((100.0, 100.0), &[SCREEN], SIZE), (104.0, 108.0));
    }

    #[test]
    fn stays_inside_the_right_and_bottom_edges() {
        let (x, y) = place((1500.0, 970.0), &[SCREEN], SIZE);
        assert_eq!(x, 1512.0 - MARGIN - SIZE.0);
        assert_eq!(y, 970.0 - OFFSET.1 - SIZE.1, "opens above the cursor near the bottom");
    }

    #[test]
    fn uses_the_display_under_the_cursor() {
        // On the second display, near its right edge.
        let (x, _) = place((3400.0, 0.0), &[SCREEN, RIGHT], SIZE);
        assert_eq!(x, 1512.0 + 1920.0 - MARGIN - SIZE.0);
        // Above the primary's top: the second display starts at y = -200.
        assert_eq!(place((2000.0, -150.0), &[SCREEN, RIGHT], SIZE).1, -142.0);
    }
}
