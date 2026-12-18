//! A chat clip full screen: the gallery's expand button, or a double press on the clip
//! (session-view's `fullscreen_reply_video`), shows the same `Player` over the whole window on
//! black, with play / pause, 15 seconds back and ahead, the time and a close. The window goes
//! full screen with it, and back on close, unless it was full screen already. Escape or F
//! closes it. OpenCode Desktop's own lives in its Files pane (`opencode-feature-files`), whose
//! host Junction doesn't have.

use std::cell::Cell;
use std::rc::Rc;

use rune::{Align, Color, El, Icon, Key, KeyEvent, Player, SurfaceFit, TextStyle, Tx, el, icon, row, text};
use rune_kit::glyphs;

use crate::State;

const PLAY: Icon = Icon {
    name: "junction-fs-play",
    view: 24.0,
    body: r#"<path d="M6 4.7c0-.95 1.03-1.54 1.85-1.05l12.07 7.3a1.22 1.22 0 0 1 0 2.1l-12.07 7.3C7.03 20.84 6 20.25 6 19.3z" fill="currentColor"/>"#,
};
const PAUSE: Icon = Icon {
    name: "junction-fs-pause",
    view: 24.0,
    body: r#"<rect x="5.4" y="3.7" width="4.7" height="16.6" rx="1.2" fill="currentColor"/><rect x="13.9" y="3.7" width="4.7" height="16.6" rx="1.2" fill="currentColor"/>"#,
};
const BACK: Icon = Icon {
    name: "junction-fs-back",
    view: 24.0,
    body: r#"<path d="M3.7 10.4a8.55 8.55 0 1 0 8.3-6.2H9.3m2.9-2.8L9.3 4.2l2.9 2.9" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
const AHEAD: Icon = Icon {
    name: "junction-fs-ahead",
    view: 24.0,
    body: r#"<path d="M20.3 10.4a8.55 8.55 0 1 1-8.3-6.2h2.7m-2.9-2.8 2.9 2.8-2.9 2.9" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// How far the skip buttons go, in seconds.
const SKIP: f64 = 15.0;

/// The clip on show full screen, if any.
#[derive(Default)]
pub struct Fullscreen {
    shown: Option<Shown>,
    /// The window is full screen, as the last view read it (`Cx::is_full_screen`).
    pub window: Cell<bool>,
}

struct Shown {
    name: String,
    clip: Rc<dyn AsRef<Player>>,
    /// This put the window full screen, so closing takes it back.
    owned: bool,
}

impl Shown {
    fn player(&self) -> &Player {
        (*self.clip).as_ref()
    }
}

impl Fullscreen {
    pub fn is_open(&self) -> bool {
        self.shown.is_some()
    }
}

/// Shows `clip` full screen (session-view's expand button and double press).
pub fn open(s: &mut State, name: &str, clip: Rc<dyn AsRef<Player>>, tx: &mut Tx) {
    let fs = &mut s.agents.live.fullscreen;
    if fs.shown.is_some() {
        return;
    }
    let owned = !fs.window.get();
    fs.shown = Some(Shown { name: name.to_owned(), clip, owned });
    if owned {
        tx.set_full_screen(true);
    }
    tx.instant();
}

/// Closes the clip on show, the window leaving full screen if this put it there. The clip
/// plays on in the chat as it was.
pub fn close(s: &mut State, tx: &mut Tx) -> bool {
    let Some(shown) = s.agents.live.fullscreen.shown.take() else { return false };
    if shown.owned {
        tx.set_full_screen(false);
    }
    tx.instant();
    true
}

/// Escape or F closes it; Space plays or pauses; ← and → skip.
pub fn key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(shown) = &s.agents.live.fullscreen.shown else { return false };
    let plain = !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt;
    let player = shown.player().clone();
    match &ev.key {
        Key::Escape => close(s, tx),
        Key::Text(t) if plain && t.eq_ignore_ascii_case("f") => close(s, tx),
        Key::Text(t) if plain && t == " " => {
            toggle(&player);
            tx.instant();
            true
        }
        Key::Left | Key::Right if plain => {
            let by = if ev.key == Key::Left { -SKIP } else { SKIP };
            player.seek((player.time() + by).max(0.0));
            tx.instant();
            true
        }
        _ => false,
    }
}

/// While a clip plays full screen, the time moves: a redraw four times a second.
pub fn poll(s: &State, tx: &mut Tx) -> bool {
    let Some(shown) = &s.agents.live.fullscreen.shown else { return false };
    if shown.player().is_playing() {
        tx.wake_after(std::time::Duration::from_millis(250));
        return true;
    }
    false
}

fn toggle(player: &Player) {
    if player.is_playing() { player.pause() } else { player.play() }
}

fn clock(s: f64) -> String {
    let s = s.max(0.0) as u64;
    if s < 3600 { format!("{}:{:02}", s / 60, s % 60) } else { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) }
}

fn button(key: &'static str, label: String, glyph: &'static Icon, size: f32, act: impl Fn(&Player) + 'static, player: &Player) -> El {
    let player = player.clone();
    el().key(key)
        .size(44.0, 44.0)
        .center()
        .role("button")
        .label(label.clone())
        .help(label)
        .focusable(true)
        .radius(22.0)
        .hover(Color::WHITE.alpha(0.10))
        .press(Color::WHITE.alpha(0.16))
        .press_scale(0.96)
        .child(icon(glyph, size).color(Color::WHITE))
        .on_press(move |_: &mut State, tx: &mut Tx| {
            act(&player);
            tx.instant();
        })
}

/// The clip over the whole window, if one is on show.
pub fn view(s: &State) -> Option<El> {
    let shown = s.agents.live.fullscreen.shown.as_ref()?;
    let player = shown.player();
    let playing = player.is_playing();
    let time = match player.duration() {
        Some(d) => format!("{} / {}", clock(player.time()), clock(d)),
        None => clock(player.time()),
    };
    let press = player.clone();
    let picture = el()
        .key("fullscreen-picture")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .video(player, SurfaceFit::Fit)
        .label(shown.name.clone())
        .on_background_press(move |_: &mut State, tx: &mut Tx| {
            toggle(&press);
            tx.instant();
        })
        .on_double_press(|s: &mut State, tx: &mut Tx| {
            close(s, tx);
        });
    let skip = |by: f64| move |p: &Player| p.seek((p.time() + by).max(0.0));
    let pill = row()
        .key("fullscreen-controls")
        .h(56.0)
        .px(12.0)
        .gap(8.0)
        .center_y()
        .radius(28.0)
        .continuous_corners()
        .fill(Color::BLACK.alpha(0.72))
        .box_shadow(session_view::palette::Pal::ring_in(Color::WHITE.alpha(0.15)))
        .child(button("fullscreen-back", "Back 15 seconds".into(), &BACK, 24.0, skip(-SKIP), player))
        .child(button("fullscreen-play", format!("{}: {}", if playing { "Pause" } else { "Play" }, shown.name), if playing { &PAUSE } else { &PLAY }, 26.0, toggle, player))
        .child(button("fullscreen-ahead", "Ahead 15 seconds".into(), &AHEAD, 24.0, skip(SKIP), player))
        .child(text(time).key("fullscreen-time").min_w(96.0).align(Align::End).font(TextStyle::new(13.0, 500.0).features("'tnum' 1")).color(Color::WHITE.alpha(0.82)));
    let controls = row().pin(Some(0.0), None, Some(0.0), Some(32.0)).justify_center().child(pill);
    let title = text(shown.name.clone()).font(TextStyle::new(14.0, 560.0)).color(Color::WHITE.alpha(0.9));
    let close_btn = el()
        .key("fullscreen-close")
        .size(36.0, 36.0)
        .center()
        .role("button")
        .label("Exit full screen")
        .help("Exit full screen (Esc)")
        .focusable(true)
        .radius(18.0)
        .hover(Color::WHITE.alpha(0.14))
        .press_scale(0.96)
        .child(icon(&glyphs::CLOSE, 16.0).color(Color::WHITE))
        .on_press(|s: &mut State, tx: &mut Tx| {
            close(s, tx);
        });
    let top = row()
        .key("fullscreen-top")
        .pin(Some(0.0), Some(0.0), Some(0.0), None)
        .h(64.0)
        .px(20.0)
        .center_y()
        .fill(Color::BLACK.alpha(0.55))
        .child(row().grow(1.0).child(title))
        .child(close_btn);
    Some(
        el()
            .key("video-fullscreen")
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .fill(Color::BLACK)
            .child(picture)
            .child(top)
            .child(controls),
    )
}
