//! Themes: the kit every window builds from. The default is rune-kit's neutral dark kit; a custom
//! theme is three colours (background, text, accent) that `Kit::from_palette` derives the rest
//! from. Presets are starting points the theme maker in Settings offers.

use rune::Color;
use rune_kit::{Hsv, Kit, PaletteFocus, PaletteSeed};
use serde::{Deserialize, Serialize};

/// A custom theme: `#rrggbb` codes. Light when `fg` is darker than `bg`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Theme {
    pub bg: String,
    pub fg: String,
    pub accent: String,
}

/// One of the theme's three colours.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Bg,
    Fg,
    Accent,
}

impl Role {
    pub const ALL: [Role; 3] = [Role::Bg, Role::Fg, Role::Accent];

    pub fn label(self) -> &'static str {
        match self {
            Role::Bg => "Background",
            Role::Fg => "Text",
            Role::Accent => "Accent",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Role::Bg => "bg",
            Role::Fg => "fg",
            Role::Accent => "accent",
        }
    }
}

impl Theme {
    fn new(bg: &str, fg: &str, accent: &str) -> Theme {
        Theme { bg: bg.into(), fg: fg.into(), accent: accent.into() }
    }

    pub fn get(&self, role: Role) -> &str {
        match role {
            Role::Bg => &self.bg,
            Role::Fg => &self.fg,
            Role::Accent => &self.accent,
        }
    }

    pub fn set(&mut self, role: Role, hex: String) {
        match role {
            Role::Bg => self.bg = hex,
            Role::Fg => self.fg = hex,
            Role::Accent => self.accent = hex,
        }
    }

    /// The default kit's colours, so the maker starts from what's on screen.
    pub fn default_colors() -> Theme {
        let c = Kit::neutral(true).c;
        let hex = |c: Color| Hsv::from_color(c).hex();
        Theme { bg: hex(c.bg_base), fg: hex(c.text_base), accent: hex(c.bg_accent) }
    }

    fn seed(&self) -> Option<PaletteSeed> {
        let color = |hex: &str| Hsv::from_hex(hex).map(Hsv::to_color);
        Some(PaletteSeed { bg: color(&self.bg)?, fg: color(&self.fg)?, accent: color(&self.accent)? })
    }

    /// WCAG contrast of text on the background (1 to 21), None when a code doesn't parse.
    pub fn contrast(&self) -> Option<f32> {
        let s = self.seed()?;
        let (a, b) = (s.bg.luminance(), s.fg.luminance());
        Some((a.max(b) + 0.05) / (a.min(b) + 0.05))
    }
}

/// The presets, by name. `None` is the default kit.
pub fn presets() -> Vec<(&'static str, Option<Theme>)> {
    vec![
        ("Default", None),
        ("Light", Some(Theme::new("#f6f6f4", "#1d1d1f", "#2f6fde"))),
        ("Midnight", Some(Theme::new("#0d1220", "#e1e7f2", "#6d8dff"))),
        ("Ember", Some(Theme::new("#1b1411", "#f1e6de", "#e2703a"))),
        ("Forest", Some(Theme::new("#101914", "#e0ebe3", "#4cb782"))),
    ]
}

/// The kit for `theme`: the default kit when None, or when a code doesn't parse. Focus rings
/// are the accent either way.
pub fn kit(theme: Option<&Theme>) -> Kit {
    match theme.and_then(Theme::seed) {
        Some(seed) => Kit::from_palette_focus(seed, PaletteFocus::Accent),
        None => {
            let mut k = Kit::neutral(true);
            k.c.border_focus = k.c.bg_accent;
            k
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_light_theme_builds_a_light_kit() {
        let light = presets().into_iter().find(|(n, _)| *n == "Light").and_then(|(_, t)| t).unwrap();
        assert!(!kit(Some(&light)).dark);
        assert!(kit(None).dark);
    }

    #[test]
    fn a_bad_code_falls_back_to_the_default() {
        let bad = Theme::new("#zzz", "#ffffff", "#ff0000");
        assert_eq!(kit(Some(&bad)).c.bg_base, Kit::neutral(true).c.bg_base);
        assert_eq!(bad.contrast(), None);
    }

    #[test]
    fn focus_rings_are_the_accent() {
        let ember = presets().into_iter().find(|(n, _)| *n == "Ember").and_then(|(_, t)| t).unwrap();
        for k in [kit(None), kit(Some(&ember))] {
            assert_eq!(k.c.border_focus, k.c.bg_accent);
        }
    }

    #[test]
    fn contrast_is_wcag() {
        let bw = Theme::new("#000000", "#ffffff", "#ff0000");
        assert!((bw.contrast().unwrap() - 21.0).abs() < 0.1);
    }
}
