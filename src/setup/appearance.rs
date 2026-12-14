//! Settings › Appearance: the theme (Light or Dark, and the accent) and the code font.

use rune::{El, Tx, col, row, text};
use rune_kit::{ColorPicker, Field, Hsv, Kit, SegmentedControl, glyphs};
use opencode_ui::popup::{self, Item, Menu, MenuButton, PopupHost};

use crate::State;
use crate::theme::{self, Appearance};
use crate::view::button;

use super::{left, section};

/// How long the accent picker rests before its colour is saved.
const ACCENT_SAVE_AFTER: std::time::Duration = std::time::Duration::from_millis(400);

impl State {
    /// Saves the accent once the picker hasn't changed it for `ACCENT_SAVE_AFTER`; else wakes
    /// when it will have. From `poll`.
    pub fn save_accent_if_rested(&mut self, tx: &mut rune::Tx) {
        let Some(at) = self.form.accent_unsaved else { return };
        match ACCENT_SAVE_AFTER.checked_sub(at.elapsed()) {
            Some(left) if !left.is_zero() => tx.wake_after(left),
            _ => self.save_settings(),
        }
    }

    /// Light or Dark. With no accent picked, the picker follows the theme's own.
    pub fn set_appearance(&mut self, appearance: Appearance) {
        self.update_settings(|s| s.appearance = appearance);
        self.form.show_accent(&self.settings);
    }

    /// The accent from the picker: shown at once, saved once the picker rests.
    pub(crate) fn set_accent(&mut self, hsv: Hsv, tx: &mut rune::Tx) {
        self.form.accent_hsv = hsv;
        self.settings.accent = Some(hsv.hex());
        self.form.accent_unsaved = Some(std::time::Instant::now());
        tx.wake_after(ACCENT_SAVE_AFTER);
    }

    /// Back to the theme's own accent.
    pub(crate) fn reset_accent(&mut self) {
        self.update_settings(|s| s.accent = None);
        self.form.show_accent(&self.settings);
    }
}

/// A sun: the Light theme.
static SUN: rune::Icon = rune::Icon {
    name: "junction-sun",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="2.8" fill="none" stroke="currentColor" stroke-width="1.3"/><path d="M8 1.5V2.8M8 13.2V14.5M1.5 8H2.8M13.2 8H14.5M3.4 3.4L4.3 4.3M11.7 11.7L12.6 12.6M3.4 12.6L4.3 11.7M11.7 4.3L12.6 3.4" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" fill="none"/>"#,
};

/// A crescent moon: the Dark theme.
static MOON: rune::Icon = rune::Icon {
    name: "junction-moon",
    view: 16.0,
    body: r#"<path d="M13.2 9.6A5.5 5.5 0 1 1 6.4 2.8A4.4 4.4 0 0 0 13.2 9.6Z" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round" fill="none"/>"#,
};

/// The theme: Light or Dark, each an icon in a square segment (its name its tooltip and
/// accessible name), and the accent: a picker with suggested swatches, and a button back to the
/// theme's own once one is picked. Changes apply as they're made.
pub(super) fn theme_section(s: &State, k: &Kit) -> El {
    let appearance = s.settings.appearance;
    let selected = Appearance::ALL.iter().position(|a| *a == appearance);
    let icon = |a: Appearance| -> &'static rune::Icon {
        match a {
            Appearance::Light => &SUN,
            Appearance::Dark => &MOON,
        }
    };
    let mut choice = SegmentedControl::new(&Appearance::ALL.map(|_| ""), selected).label("Theme").icons(&Appearance::ALL.map(|a| Some(icon(a))));
    for (i, a) in Appearance::ALL.iter().enumerate() {
        choice = choice.help(i, a.label());
    }
    let choice = choice
        .fit()
        .on_pick(|s: &mut State, i, _| s.set_appearance(Appearance::ALL[i]))
        .build(&crate::view::square_segments(k))
        .key("theme-appearance");
    let picker = ColorPicker::new(s.form.accent_hsv)
        .label("Accent")
        .size(240.0, 120.0)
        .swatches(theme::ACCENTS.iter().filter_map(|c| Hsv::from_hex(c)))
        .on_change(|s: &mut State, hsv, tx| s.set_accent(hsv, tx))
        .hex_field(&s.form.accent_hex, |s: &mut State| &mut s.form.accent_hex)
        .build(k)
        .key("theme-accent");
    let mut accent = col().gap(10.0).child(picker);
    if s.settings.accent.is_some() {
        accent = accent.child(left(button("Use the theme's accent").on_press(|s: &mut State| s.reset_accent()).build(k).key("theme-accent-default")));
    }
    section("setup-theme", "Theme", None, k).child(left(choice)).child(left(accent))
}

/// The code font picker's menu, and its row for the bundled OpenMono.
const MONO_MENU: &str = "mono-font-menu";
const BUNDLED_MONO: &str = "bundled";

/// The code fonts Settings offers: the installed monospace families, and the saved one if it
/// isn't installed any more, so the choice reads as it is.
fn mono_fonts(s: &State) -> Vec<String> {
    let mut fonts = s.form.mono_fonts.clone().unwrap_or_default();
    if let Some(saved) = &s.settings.mono_font
        && !fonts.contains(saved)
    {
        fonts.push(saved.clone());
    }
    fonts
}

fn mono_label(font: Option<&str>) -> String {
    font.map_or_else(|| format!("{} (built in)", crate::fonts::FAMILIES.1), str::to_owned)
}

/// "Code font": the family code is set in across the app, from the installed monospace ones.
fn mono_picker(s: &State, k: &Kit) -> El {
    let label = mono_label(s.settings.mono_font.as_deref());
    let ink = k.c.icon_muted;
    let shown = label.clone();
    crate::view::button(&label)
        .label_with(move |font, color| {
            row().gap(6.0).center_y().child(text(shown.clone()).font(font).color(color)).child(rune::icon(&glyphs::CHEVRON_DOWN, 12.0).color(ink))
        })
        .expanded(s.popup().open_at(MONO_MENU))
        .build(k)
        .key(MONO_MENU)
        .label(format!("Code font: {label}"))
        .menu_button(MONO_MENU, |s: &mut State, tx: &mut Tx| {
            let current = s.settings.mono_font.clone();
            let rows = std::iter::once(None).chain(mono_fonts(s).into_iter().map(Some)).map(|font| {
                let checked = font == current;
                Item::new(font.as_deref().unwrap_or(BUNDLED_MONO), mono_label(font.as_deref())).checked(checked)
            });
            let menu = Menu::new("Code font").min_width(220.0).items(rows);
            popup::open_drawn(s, menu, MONO_MENU, tx, |s: &mut State, picked: Option<&str>, _: &mut Tx| {
                let Some(id) = picked else { return };
                let font = (id != BUNDLED_MONO).then(|| id.to_owned());
                s.update_settings(|st| st.mono_font = font);
            });
        })
}

/// A line of code in the code font, as the chat sets it.
const MONO_PREVIEW: &str = "const tags = await TagService.list({ archived: false }); // 0O 1lI {}[]";

/// Settings › Appearance's code font: the picker and a line set in it.
pub(super) fn code_font_section(s: &State, k: &Kit) -> El {
    let mut mono = Field::new().label("Code font").control(mono_picker(s, k));
    if s.form.mono_fonts.is_none() {
        mono = mono.suffix("Looking for installed fonts.");
    }
    let preview = text(MONO_PREVIEW).font(k.ty.mono).color(k.c.text_muted).wrap().key("mono-font-preview");
    section("setup-code-font", "Code", None, k).child(mono.build(k)).child(preview)
}
