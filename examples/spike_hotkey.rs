//! M0 spike: global hotkey -> borderless note box at the mouse cursor -> Enter saves, Escape cancels.
//!
//! `cargo run --example spike_hotkey`, switch to another app, press ⌃⌥N. The box opens under the
//! cursor with the caret in the field. Enter prints the note to stdout and hides the box; Escape
//! or clicking elsewhere hides it without saving.
//!
//! Headless: `cargo run --example spike_hotkey -- --snap target/spike_hotkey.png`.

#![forbid(unsafe_code)]

use rune::tok::{self, type_};
use rune::{
    App, AppHandle, AppSpec, Color, Cx, DisplayTarget, El, Key, KeyEvent, OverlayPlacement, TextEdit,
    Tx, WindowOptions, col, row, text, text_input,
};

const HOTKEY: &str = "ctrl+alt+n";
const SIZE: (f32, f32) = (340.0, 52.0);

struct Note {
    field: TextEdit,
    me: Option<AppHandle<Note>>,
}

impl Note {
    fn new(me: Option<AppHandle<Note>>) -> Self {
        let mut field = TextEdit::new("");
        field.focused = true;
        Self { field, me }
    }

    fn dismiss(&mut self, tx: &mut Tx) {
        self.field.clear();
        self.field.focused = true;
        tx.close_window();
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

fn summon(s: &mut Note, tx: &mut Tx) {
    let Some(me) = s.me.clone() else { return };
    if let Some((x, y)) = cursor_point() {
        // Top-left just below-right of the pointer. Not clamped to the display edge (see report).
        me.place(DisplayTarget::Primary, OverlayPlacement::Rect { x: x + 4.0, y: y + 8.0, width: SIZE.0, height: SIZE.1 });
    }
    s.field.focused = true;
    tx.focus_when_shown("note", false);
    me.show();
}

fn view(s: &Note, _: &mut Cx<Note>) -> El {
    let t = tok::theme(true);
    let field = text_input(&s.field, type_::BODY.lh(24.0))
        .key("note")
        .label("Quick note")
        .single_line()
        .grow(1.0)
        .color(t.text)
        .placeholder("Quick note - Enter to save, Esc to cancel", t.text_secondary)
        .on_edit(|s: &mut Note| &mut s.field)
        .on_input_key(|s: &mut Note, ev: &KeyEvent, tx: &mut Tx| {
            if ev.key != Key::Escape { return false; }
            s.dismiss(tx);
            true
        })
        .on_submit(|s: &mut Note, tx: &mut Tx| {
            let note = s.field.text.trim().to_owned();
            if !note.is_empty() {
                println!("note saved: {note}");
            }
            s.dismiss(tx);
        });
    col().key("panel").w_full().h_full().radius(12.0).clip_rounded(12.0)
        .fill(t.card).border(1.0, Color::WHITE.alpha(0.12))
        .child(row().h_full().px(14.0).gap(10.0).center_y().window_drag()
            .child(text("✎").font(type_::TITLE.lh(24.0)).color(t.text_secondary))
            .child(field))
}

fn main() {
    let spec = AppSpec::<Note> {
        scenes: &[("typed", |s| s.field = TextEdit::new("Ask Sam about the PR-412 rollout"))],
        ..AppSpec::new("Quick note", SIZE, || Note::new(None), view)
    };
    let app = App::new(spec).windowless();
    let me = app.handle();
    let options = if cfg!(target_os = "macos") {
        // Nonactivating NSPanel: takes keys on show without pulling the app (or its main
        // window) in front, so focus falls back to the previous app when it hides.
        WindowOptions::launcher_panel()
    } else {
        WindowOptions { visible: false, borderless: true, transparent: true, resizable: false, ..Default::default() }.into()
    };
    app.configured_options(options)
        .init(move || Note::new(Some(me)))
        .global_shortcut(HOTKEY, summon)
        .on_focus(|s, focused, tx| if !focused { s.dismiss(tx) })
        .run();
}
