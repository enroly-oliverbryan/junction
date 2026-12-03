//! Themes: the kit the window builds from. Dark and Light are rune-kit's neutral kits, Dark with
//! darker, untinted grounds (`dark_window`, `dark_panel`); Red is a preset custom theme
//! (`Theme::red`); Custom is
//! five colours from the theme maker in Settings: three background shades (window, panel, card),
//! text and accent. `Kit::from_palette` derives the rest from the panel, text and accent, then
//! the window and card shades replace the ones it would derive. Focus rings are the accent in
//! every theme.

use rune::{Color, oklch};
use rune_kit::{Hsv, Kit, PaletteFocus, PaletteSeed};
use serde::{Deserialize, Serialize};

/// Which theme is in use. Custom draws from `Settings::theme`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    #[default]
    Dark,
    Light,
    /// A dark theme on deep red grounds: [`Theme::red`].
    Red,
    Custom,
}

impl Appearance {
    pub const ALL: [Appearance; 4] = [Appearance::Light, Appearance::Dark, Appearance::Red, Appearance::Custom];

    pub fn label(self) -> &'static str {
        match self {
            Appearance::Dark => "Dark",
            Appearance::Light => "Light",
            Appearance::Red => "Red",
            Appearance::Custom => "Custom",
        }
    }
}

/// A custom theme: `#rrggbb` codes. Light when `fg` is darker than `bg`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Theme {
    /// The sidebar, the detail pane and the frame around the board. Empty in themes saved
    /// before it existed (see [`Theme::filled`]).
    #[serde(default)]
    pub window: String,
    /// The board's pane.
    pub bg: String,
    /// Cards and settings sections. Empty in themes saved before it existed.
    #[serde(default)]
    pub card: String,
    pub fg: String,
    pub accent: String,
}

/// One of a custom theme's colours.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Window,
    Panel,
    Card,
    Text,
    Accent,
}

impl Role {
    pub const ALL: [Role; 5] = [Role::Window, Role::Panel, Role::Card, Role::Text, Role::Accent];

    pub fn label(self) -> &'static str {
        match self {
            Role::Window => "Window",
            Role::Panel => "Panel",
            Role::Card => "Card",
            Role::Text => "Text",
            Role::Accent => "Accent",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Role::Window => "window",
            Role::Panel => "panel",
            Role::Card => "card",
            Role::Text => "text",
            Role::Accent => "accent",
        }
    }

    pub fn index(self) -> usize {
        self as usize
    }
}

fn hex(c: Color) -> String {
    Hsv::from_color(c).hex()
}

fn color(code: &str) -> Option<Color> {
    Hsv::from_hex(code).map(Hsv::to_color)
}

/// `t` of the way from `a` to `b` in OKLab: a card's raised layers step towards the text.
fn mix(a: Color, b: Color, t: f32) -> Color {
    let (a, b) = (a.to_oklab(), b.to_oklab());
    Color::from_oklab(std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t))
}

impl Theme {
    pub fn get(&self, role: Role) -> &str {
        match role {
            Role::Window => &self.window,
            Role::Panel => &self.bg,
            Role::Card => &self.card,
            Role::Text => &self.fg,
            Role::Accent => &self.accent,
        }
    }

    pub fn set(&mut self, role: Role, hex: String) {
        match role {
            Role::Window => self.window = hex,
            Role::Panel => self.bg = hex,
            Role::Card => self.card = hex,
            Role::Text => self.fg = hex,
            Role::Accent => self.accent = hex,
        }
    }

    /// The Red theme: deep red grounds, warm off-white text, a red accent.
    pub fn red() -> Theme {
        Theme { window: "#120607".into(), bg: "#1a0a0c".into(), card: "#261012".into(), fg: "#f4e4e4".into(), accent: "#e5484d".into() }
    }

    /// A kit's colours, so the maker starts from what's on screen.
    pub fn from_kit(k: &Kit) -> Theme {
        let c = &k.c;
        Theme { window: hex(c.bg_deep), bg: hex(c.bg_base), card: hex(c.layer_01), fg: hex(c.text_base), accent: hex(c.bg_accent) }
    }

    /// Fills in the shades a theme saved before they existed: the window as the panel, cards as
    /// the panel's first layer, as that theme drew them.
    pub fn filled(mut self) -> Theme {
        if self.window.is_empty() {
            self.window = self.bg.clone();
        }
        if self.card.is_empty() {
            self.card = self.seed().map(|s| hex(Kit::from_palette(s).c.layer_01)).unwrap_or_else(|| self.bg.clone());
        }
        self
    }

    fn seed(&self) -> Option<PaletteSeed> {
        Some(PaletteSeed { bg: color(&self.bg)?, fg: color(&self.fg)?, accent: color(&self.accent)? })
    }

    /// The lowest WCAG contrast (1 to 21) of the text on any of the three backgrounds, None when
    /// a code doesn't parse.
    pub fn contrast(&self) -> Option<f32> {
        let fg = color(&self.fg)?.luminance();
        let ratio = |bg: Color| {
            let bg = bg.luminance();
            (fg.max(bg) + 0.05) / (fg.min(bg) + 0.05)
        };
        [&self.window, &self.bg, &self.card].into_iter().map(|c| color(c).map(ratio)).try_fold(f32::MAX, |m, r| Some(m.min(r?)))
    }

    /// The kit, or None when a code doesn't parse.
    fn kit(&self) -> Option<Kit> {
        let seed = self.seed()?;
        let (window, card) = (color(&self.window)?, color(&self.card)?);
        let mut k = Kit::from_palette_focus(seed, PaletteFocus::Accent);
        let c = &mut k.c;
        c.page = window;
        c.bg_deep = window;
        c.layer_01 = card;
        c.bg_button_neutral = card;
        c.layer_02 = mix(card, seed.fg, 0.05);
        c.layer_03 = mix(card, seed.fg, 0.09);
        c.layer_04 = mix(card, seed.fg, 0.13);
        Some(k)
    }
}

/// What a window's kit is built from: the appearance, with the custom colours when Custom. Red
/// is a preset custom theme.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Look {
    #[default]
    Dark,
    Light,
    Custom(Theme),
}

impl Look {
    pub fn new(appearance: Appearance, theme: Option<&Theme>) -> Look {
        match (appearance, theme) {
            (Appearance::Light, _) => Look::Light,
            (Appearance::Red, _) => Look::Custom(Theme::red()),
            (Appearance::Custom, Some(t)) => Look::Custom(t.clone()),
            _ => Look::Dark,
        }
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
        // towards the text as a custom theme does.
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
    k.metrics.popover = Some(rune_kit::PopoverMetrics { min_width, max_width });
    k.c.std_border = mix(k.c.surface_raised, k.c.text_base, 0.1);
    k
}

/// The kit for `look`. A custom theme whose codes don't parse draws as Dark. The view asks every
/// frame and a custom kit takes a palette derivation and colour mixes: the last one is kept.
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
    match look {
        Look::Dark => neutral(true),
        Look::Light => neutral(false),
        Look::Custom(t) => t.kit().unwrap_or_else(|| neutral(true)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn theme(window: &str, bg: &str, card: &str, fg: &str, accent: &str) -> Theme {
        Theme { window: window.into(), bg: bg.into(), card: card.into(), fg: fg.into(), accent: accent.into() }
    }

    #[test]
    fn light_and_dark_are_the_neutral_kits() {
        assert!(kit(&Look::Dark).dark);
        assert!(!kit(&Look::Light).dark);
        assert_eq!(kit(&Look::Light).c.bg_base, Kit::neutral(false).c.bg_base);
    }

    #[test]
    fn dark_is_darker_than_the_neutral_kit() {
        let (ours, neutral) = (kit(&Look::Dark).c, Kit::neutral(true).c);
        assert!(ours.bg_deep.luminance() < neutral.bg_deep.luminance());
        assert!(ours.bg_base.luminance() < neutral.bg_base.luminance());
        assert!(ours.bg_deep.luminance() < ours.bg_base.luminance(), "the window stays below the panel");
    }

    #[test]
    fn an_off_switch_shows_on_a_light_card() {
        let c = kit(&Look::Light).c;
        let (track, card) = (c.layer_04.luminance(), c.layer_01.luminance());
        assert!((card + 0.05) / (track + 0.05) > 1.2, "track {track} on card {card}");
    }

    #[test]
    fn a_custom_theme_sets_each_shade() {
        let t = theme("#000000", "#101010", "#202020", "#ffffff", "#ff0000");
        let k = kit(&Look::Custom(t.clone()));
        assert_eq!(hex(k.c.bg_deep), "#000000");
        assert_eq!(hex(k.c.bg_base), "#101010");
        assert_eq!(hex(k.c.layer_01), "#202020");
        assert_eq!(k.c.border_focus, k.c.bg_accent);
        assert_eq!(Theme::from_kit(&k), t, "a kit reads back as the theme it came from");
    }

    #[test]
    fn red_is_a_dark_red_theme_that_reads() {
        let k = kit(&Look::new(Appearance::Red, None));
        assert!(k.dark);
        assert_eq!(Theme::from_kit(&k), Theme::red());
        assert!(Theme::red().contrast().unwrap() >= 4.5);
    }

    #[test]
    fn a_bad_code_falls_back_to_dark() {
        let bad = theme("#000000", "#zzz", "#202020", "#ffffff", "#ff0000");
        assert_eq!(kit(&Look::Custom(bad.clone())).c.bg_base, kit(&Look::Dark).c.bg_base);
        assert_eq!(bad.contrast(), None);
    }

    #[test]
    fn an_old_three_colour_theme_fills_its_shades() {
        let old: Theme = serde_json::from_str(r##"{"bg":"#101010","fg":"#ffffff","accent":"#ff0000"}"##).unwrap();
        let t = old.filled();
        assert_eq!(t.window, "#101010");
        assert!(!t.card.is_empty() && t.card != t.bg);
    }

    #[test]
    fn contrast_is_the_worst_background() {
        let t = theme("#000000", "#000000", "#ffffff", "#ffffff", "#ff0000");
        assert!((t.contrast().unwrap() - 1.0).abs() < 0.01, "white text on a white card");
    }
}
