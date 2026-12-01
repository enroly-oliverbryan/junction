//! The app's faces: Inter as a variable font for the UI (from
//! `rune-theme-opencode`, so the chat's in-between weights draw true) and Commit Mono for code,
//! as OpenCode Desktop bundles it (`assets/fonts`, SIL OFL: `CommitMono-LICENSE.txt`).

use std::sync::OnceLock;

/// `AppSpec::families`: (sans, mono).
pub const FAMILIES: (&str, &str) = ("Inter", "CommitMono");

const COMMIT_MONO: [&[u8]; 4] = [
    include_bytes!("../assets/fonts/CommitMono-400-Regular.otf"),
    include_bytes!("../assets/fonts/CommitMono-700-Regular.otf"),
    include_bytes!("../assets/fonts/CommitMono-400-Italic.otf"),
    include_bytes!("../assets/fonts/CommitMono-700-Italic.otf"),
];

/// Commit Mono's Regular answers every weight below 600 and its Bold 600 and up, as OpenCode
/// Desktop declares them: otherwise inline code, which the chat sets at 530, takes the Bold cut.
const FACE_WEIGHTS: &[rune::text::FaceWeights] = &[
    rune::text::FaceWeights { family: "CommitMono", weight: 400.0, range: (100.0, 599.0) },
    rune::text::FaceWeights { family: "CommitMono", weight: 700.0, range: (600.0, 900.0) },
];

/// `AppSpec::fonts`: Inter (variable), then Commit Mono's four cuts.
pub fn fonts() -> &'static [&'static [u8]] {
    static FONTS: OnceLock<Vec<&'static [u8]>> = OnceLock::new();
    FONTS.get_or_init(|| {
        let inter = rune_theme_opencode::FONTS.iter().copied().take(1);
        inter.chain(COMMIT_MONO).collect()
    })
}

/// Declares Commit Mono's weights; once, before the first window draws.
pub fn declare_weights() {
    rune::text::set_face_weights(FACE_WEIGHTS);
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
}
