//! Themes: the kit the window builds from. Dark and Light are rune-kit's neutral kits, Dark with
//! darker, untinted grounds (`dark_window`, `dark_panel`), either with an accent picked in
//! Settings in place of the kit's own. Focus rings are the accent in both.

use rune::{Color, oklch};
use rune_kit::{Hsv, Kit};
use serde::{Deserialize, Serialize};

/// Light or Dark.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    #[default]
    Dark,
    Light,
}

impl Appearance {
    pub const ALL: [Appearance; 2] = [Appearance::Light, Appearance::Dark];

    pub fn label(self) -> &'static str {
        match self {
            Appearance::Dark => "Dark",
            Appearance::Light => "Light",
        }
    }
}

/// The accents Settings offers as swatches beside its picker.
pub const ACCENTS: [&str; 8] = ["#3b82f6", "#8b5cf6", "#ec4899", "#ef4444", "#f97316", "#eab308", "#22c55e", "#14b8a6"];

/// A `#rrggbb` code's colour, None when it doesn't parse.
pub fn color(code: &str) -> Option<Color> {
    Hsv::from_hex(code).map(Hsv::to_color)
}

/// `t` of the way from `a` to `b` in OKLab.
fn mix(a: Color, b: Color, t: f32) -> Color {
    let (a, b) = (a.to_oklab(), b.to_oklab());
    Color::from_oklab(std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t))
}

/// What a window's kit is built from: the appearance and the accent (a `#rrggbb` code; None,
/// or one that doesn't parse, is the kit's own).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Look {
    pub appearance: Appearance,
    pub accent: Option<String>,
}

impl Look {
    pub fn dark(&self) -> bool {
        self.appearance == Appearance::Dark
    }

    /// The accent picked, None for the kit's own.
    pub fn accent(&self) -> Option<Color> {
        self.accent.as_deref().and_then(color)
    }
}

/// Dark's window, cards and detail pane: darker than rune-kit's neutral dark (`tok::theme`'s
/// `bg`, L 0.185) and without its blue tint.
pub fn dark_window() -> Color {
    oklch(0.135, 0.0, 0.0)
}

/// Dark's board pane and raised surfaces: darker than rune-kit's neutral dark (`tok::theme`'s
/// `card`, L 0.232) and without its blue tint.
pub fn dark_panel() -> Color {
    oklch(0.175, 0.0, 0.0)
}

fn neutral(dark: bool) -> Kit {
    let mut k = Kit::neutral(dark);
    k.c.border_focus = k.c.bg_accent;
    if dark {
        // rune-kit's neutral dark draws every ground from two shades; swap both for darker ones.
        let (window, panel) = (dark_window(), dark_panel());
        let c = &mut k.c;
        for shade in [&mut c.page, &mut c.bg_deep, &mut c.layer_01] {
            *shade = window;
        }
        for shade in [
            &mut c.bg_base,
            &mut c.bg_button_neutral,
            &mut c.submit_fg,
            &mut c.submit_icon,
            &mut c.text_inverse,
            &mut c.text_contrast,
            &mut c.icon_inverse,
            &mut c.icon_contrast,
            &mut c.surface_raised,
            &mut c.surface_raised_base,
            &mut c.text_invert_strong,
            &mut c.std_icon_invert,
        ] {
            *shade = panel;
        }
    } else {
        // The light kit's `layer_04` (an off switch's track, rune-kit's only use of it) is near
        // white with no border or shadow, so an off switch vanishes on a white pane. Step it
        // towards the text.
        k.c.layer_04 = mix(k.c.layer_01, k.c.text_base, 0.13);
    }
    k
}

/// `k` for a popover `min_width` to `max_width` points wide, with a dimmer edge. rune-kit draws
/// a popover's border in `std_border` at half strength, which reads as a bright outline on dark
/// grounds: here it's a small step from the popover's own fill towards the text, opaque (the
/// border is drawn at half strength, so a faint one has to start solid). Only for the popover itself: its body
/// mustn't hold switches or checkboxes, whose edges are `std_border` too.
pub fn popover_kit(k: &Kit, min_width: f32, max_width: f32) -> Kit {
    let mut k = k.clone();
    k.metrics.popover = Some(rune_kit::PopoverMetrics { min_width, max_width, ..rune_kit::PopoverMetrics::kit(&k) });
    k.c.std_border = mix(k.c.surface_raised, k.c.text_base, 0.1);
    k
}

/// The kit for `look`. The view asks every frame: the last one is kept.
pub fn kit(look: &Look) -> Kit {
    thread_local! {
        static LAST: std::cell::RefCell<Option<(Look, Kit)>> = const { std::cell::RefCell::new(None) };
    }
    LAST.with_borrow_mut(|last| match last {
        Some((l, k)) if l == look => k.clone(),
        _ => {
            let k = build(look);
            *last = Some((look.clone(), k.clone()));
            k
        }
    })
}

fn build(look: &Look) -> Kit {
    let mut k = neutral(look.dark());
    if let Some(accent) = look.accent() {
        let c = &mut k.c;
        for shade in [&mut c.bg_accent, &mut c.text_accent, &mut c.icon_accent, &mut c.border_focus, &mut c.border_active] {
            *shade = accent;
        }
    }
    k
}

#[cfg(test)]
mod tests {
    use super::*;

    fn look(appearance: Appearance, accent: Option<&str>) -> Look {
        Look { appearance, accent: accent.map(str::to_owned) }
    }

    #[test]
    fn light_and_dark_are_the_neutral_kits() {
        assert!(kit(&look(Appearance::Dark, None)).dark);
        let light = kit(&look(Appearance::Light, None));
        assert!(!light.dark);
        assert_eq!(light.c.bg_base, Kit::neutral(false).c.bg_base);
        assert_eq!(light.c.bg_accent, Kit::neutral(false).c.bg_accent);
    }

    #[test]
    fn dark_is_darker_than_the_neutral_kit() {
        let (ours, neutral) = (kit(&Look::default()).c, Kit::neutral(true).c);
        assert!(ours.bg_deep.luminance() < neutral.bg_deep.luminance());
        assert!(ours.bg_base.luminance() < neutral.bg_base.luminance());
        assert!(ours.bg_deep.luminance() < ours.bg_base.luminance(), "the window stays below the panel");
    }

    #[test]
    fn an_off_switch_shows_on_a_light_card() {
        let c = kit(&look(Appearance::Light, None)).c;
        let (track, card) = (c.layer_04.luminance(), c.layer_01.luminance());
        assert!((card + 0.05) / (track + 0.05) > 1.2, "track {track} on card {card}");
    }

    #[test]
    fn an_accent_replaces_the_kits_own() {
        for appearance in Appearance::ALL {
            let k = kit(&look(appearance, Some("#ff0000")));
            let red = color("#ff0000").unwrap();
            assert_eq!((k.c.bg_accent, k.c.text_accent, k.c.border_focus), (red, red, red));
            assert_eq!(k.c.bg_base, kit(&look(appearance, None)).c.bg_base, "only the accent changes");
        }
    }

    #[test]
    fn a_bad_accent_is_the_kits_own() {
        assert_eq!(kit(&look(Appearance::Dark, Some("#zzz"))).c.bg_accent, kit(&Look::default()).c.bg_accent);
    }
}
