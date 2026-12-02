//! The app's faces: Inter as a variable font for the UI (from
//! `rune-theme-opencode`, so the chat's in-between weights draw true) and OpenMono for code
//! (`assets/fonts`, SIL OFL: `OpenMono-LICENSE.txt`).

use std::sync::OnceLock;

/// `AppSpec::families`: (sans, mono).
pub const FAMILIES: (&str, &str) = ("Inter", "OpenMono");

const OPEN_MONO: [&[u8]; 4] = [
    include_bytes!("../assets/fonts/OpenMono-Regular.ttf"),
    include_bytes!("../assets/fonts/OpenMono-Bold.ttf"),
    include_bytes!("../assets/fonts/OpenMono-Italic.ttf"),
    include_bytes!("../assets/fonts/OpenMono-BoldItalic.ttf"),
];

/// OpenMono's Regular answers every weight below 600 and its Bold 600 and up, as OpenCode
/// Desktop declares its mono: otherwise inline code, which the chat sets at 530, takes the Bold cut.
const FACE_WEIGHTS: &[rune::text::FaceWeights] = &[
    rune::text::FaceWeights { family: "OpenMono", weight: 400.0, range: (100.0, 599.0) },
    rune::text::FaceWeights { family: "OpenMono", weight: 700.0, range: (600.0, 900.0) },
];

/// `AppSpec::fonts`: Inter (variable), then OpenMono's four cuts.
pub fn fonts() -> &'static [&'static [u8]] {
    static FONTS: OnceLock<Vec<&'static [u8]>> = OnceLock::new();
    FONTS.get_or_init(|| {
        let inter = rune_theme_opencode::FONTS.iter().copied().take(1);
        inter.chain(OPEN_MONO).collect()
    })
}

/// Declares OpenMono's weights; once, before the first window draws.
pub fn declare_weights() {
    rune::text::set_face_weights(FACE_WEIGHTS);
}

/// The mono slot for `Settings::mono_font`: the chosen family, then OpenMono for what it lacks
/// (or all of it, once it's uninstalled).
pub fn mono_slot(chosen: Option<&str>) -> String {
    match chosen {
        Some(family) => format!("\"{}\", {}", family.replace('"', ""), FAMILIES.1),
        None => FAMILIES.1.to_owned(),
    }
}

thread_local! {
    /// The mono slot last put in place, so `apply` tells Rune only of a change.
    static APPLIED: std::cell::RefCell<String> = std::cell::RefCell::new(FAMILIES.1.to_owned());
}

/// Puts `Settings::mono_font` behind the mono slot, every window following. From `poll`, so
/// a change in Settings shows straight away.
pub fn apply(chosen: Option<&str>, tx: &mut rune::Tx) {
    let slot = mono_slot(chosen);
    APPLIED.with_borrow_mut(|applied| {
        if *applied != slot {
            tx.set_font_families(FAMILIES.0, slot.as_str());
            *applied = slot;
        }
    });
}

/// The installed monospace families Settings offers, by name, OpenMono left out (it's the
/// bundled default). CoreText is asked once per process: call it off the UI thread.
pub fn installed_mono() -> Vec<String> {
    rune::text::installed_families()
        .iter()
        .filter(|f| f.monospace() && !f.name().eq_ignore_ascii_case(FAMILIES.1))
        .map(|f| f.name().to_owned())
        .collect()
}

#[cfg(test)]
mod tests {
    /// `fonts` takes the theme's first font as Inter: if the theme reorders its fonts, this says
    /// so instead of the UI quietly drawing in another face.
    #[test]
    fn the_themes_first_font_is_inter() {
        assert_eq!(rune_theme_opencode::FAMILIES.0, super::FAMILIES.0);
        let first = rune_theme_opencode::FONTS[0];
        let utf16: Vec<u8> = "Inter".encode_utf16().flat_map(u16::to_be_bytes).collect();
        // The name table holds the family in UTF-16.
        assert!(first.windows(utf16.len()).any(|w| w == utf16.as_slice()), "the theme's first font isn't Inter");
    }

    /// A chosen family goes first, quoted, with OpenMono behind it; none is OpenMono alone.
    #[test]
    fn the_mono_slot_falls_back_to_openmono() {
        assert_eq!(super::mono_slot(None), "OpenMono");
        assert_eq!(super::mono_slot(Some("JetBrains Mono")), "\"JetBrains Mono\", OpenMono");
    }

    /// Every bundled mono cut names the family `FAMILIES.1` asks for, so code doesn't fall back
    /// to another face.
    #[test]
    fn the_mono_cuts_are_the_mono_family() {
        let utf16: Vec<u8> = super::FAMILIES.1.encode_utf16().flat_map(u16::to_be_bytes).collect();
        for cut in super::OPEN_MONO {
            assert!(cut.windows(utf16.len()).any(|w| w == utf16.as_slice()), "a mono cut isn't {}", super::FAMILIES.1);
        }
    }
}
