//! The Shortcuts dialog (⌘/, or Help > Keyboard Shortcuts): every shortcut Junction takes, by
//! where it works. The chat's come from opencode-ui's keymap, so their labels follow it; the
//! app's own are written here as `rune::Keybind` chords, drawn the same way.

use opencode_ui::keymap::{self, Bind};
use rune::{El, Keybind, col, el, row, text};
use rune_kit::{Dialog, Kit};
use session_view::keymap::Bind as ViewBind;

use crate::State;

/// What a row's keys are.
enum Keys {
    /// Chords, as `Keybind` writes them ("mod+n"); each is drawn as its own set of keycaps.
    Chords(&'static [&'static str]),
    /// A chat command from opencode-ui's keymap.
    Chat(Bind),
    /// A session-view command (the composer's pickers).
    View(ViewBind),
    /// Literal keycaps, for keys typed rather than chorded ("@").
    Caps(&'static [&'static str]),
}

/// The dialog's groups: a title and its rows.
fn groups() -> Vec<(&'static str, Vec<(&'static str, Keys)>)> {
    use Keys::*;
    vec![
        (
            "General",
            vec![
                ("Keyboard shortcuts", Chords(&["mod+slash"])),
                ("Settings", Chords(&["mod+comma"])),
                ("New OpenCode session", Chords(&["mod+n"])),
                ("Open Master", Chords(&[crate::master::SHORTCUT])),
                ("Refresh", Chords(&["mod+r"])),
                ("Zoom in", Chords(&["mod+="])),
                ("Zoom out", Chords(&["mod+-"])),
                ("Actual size", Chords(&["mod+0"])),
            ],
        ),
        ("Board", vec![("Move between tickets", Caps(&["←", "↑", "→", "↓"])), ("Close the ticket", Caps(&["Esc"]))]),
        (
            "Chat",
            vec![
                ("Find in the chat", Chat(Bind::Find)),
                ("Next match", Chat(Bind::FindNext)),
                ("Previous match", Chat(Bind::FindPrev)),
                ("Previous prompt", Chat(Bind::MessagePrev)),
                ("Next prompt", Chat(Bind::MessageNext)),
                ("Jump to message", Chat(Bind::JumpToMessage)),
                ("Back from a subagent to its session", Caps(&["Esc"])),
                ("Leave a video's full screen", Caps(&["Esc"])),
                ("Play or pause a video full screen", Caps(&["Space"])),
                ("Skip 15 seconds in a video full screen", Caps(&["←", "→"])),
                ("Quote the selection without a comment", Caps(&["⌥", "Quote"])),
                ("Auto-accept permissions for this checkout", Chat(Bind::AutoAccept)),
                ("Review the session's changes", Chords(&["ctrl+mod+r"])),
                ("Show or hide the session's terminal", Chords(&["ctrl+`"])),
                ("Choose a model", View(ViewBind::Model)),
                ("Cycle the effort", View(ViewBind::Variant)),
            ],
        ),
        (
            "Composer",
            vec![
                ("Send, or steer the run", Chords(&["enter"])),
                ("Queue until the run ends", Chat(Bind::SubmitAlternate)),
                ("Edit the first queued prompt", Chords(&["mod+up"])),
                ("Cancel a queued prompt's edit", Caps(&["Esc"])),
                ("New line", Chords(&["shift+enter"])),
                ("Mention a file, skill, agent or session", Caps(&["@"])),
                ("Run a command", Caps(&["/"])),
                ("Take the suggested prompt", Chords(&["tab"])),
                ("Send a quote or review comment alone, from its comment", Chords(&["mod+enter"])),
                ("Recall a sent prompt", Caps(&["↑", "↓"])),
                ("List sent prompts", Chords(&["shift+up"])),
            ],
        ),
    ]
}

/// One row's keycaps: each chord a set of chips, side by side.
fn keycaps(keys: &Keys, k: &Kit) -> El {
    let pal_ = crate::chat::palette(k);
    let p = &*pal_;
    let sets: Vec<Vec<String>> = match keys {
        Keys::Chords(chords) => chords.iter().filter_map(|c| Keybind::new(c).chords().first().map(|c| keymap::caps(*c))).collect(),
        Keys::Chat(b) => vec![b.keycaps()],
        Keys::View(b) => b.keybind().chords().first().map(|c| keymap::caps(*c)).into_iter().collect(),
        Keys::Caps(caps) => vec![caps.iter().map(|c| (*c).to_owned()).collect()],
    };
    sets.into_iter().fold(row().gap(8.0).center_y(), |r, caps| r.child(keymap::chips(p, caps)))
}

/// The dialog, while open.
pub fn dialog(s: &State, k: &Kit, layer: &mut Vec<El>) {
    if !s.shortcuts_open {
        return;
    }
    let c = &k.c;
    let mut body = col().key("shortcuts-list").w_full().gap(18.0).padding(16.0).pt(0.0).shrink().min_h(0.0).scroll(rune::ScrollSpec { stick_bottom: false });
    for (title, rows) in groups() {
        let mut group = col().w_full().gap(8.0).child(text(title).font(k.ty.small_medium).color(c.text_muted));
        for (label, keys) in rows {
            group = group.child(row().w_full().gap(12.0).center_y().child(text(label).font(k.ty.small).color(c.text_base)).child(el().grow(1.0)).child(keycaps(&keys, k)));
        }
        body = body.child(group);
    }
    Dialog::new("shortcuts", "Keyboard shortcuts")
        .width(440.0)
        .fit()
        .open(true)
        .on_close(|s: &mut State| s.shortcuts_open = false)
        .child(body)
        .build(k, layer);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_row_has_keys() {
        let k = crate::theme::kit(&crate::theme::Look::default());
        for (_, rows) in groups() {
            for (label, keys) in rows {
                let sets = match &keys {
                    Keys::Chords(chords) => chords.iter().filter(|c| !Keybind::new(c).chords().is_empty()).count(),
                    Keys::Chat(b) => usize::from(!b.keycaps().is_empty()),
                    Keys::View(b) => usize::from(!b.label().is_empty()),
                    Keys::Caps(caps) => caps.len(),
                };
                assert!(sets > 0, "{label} has no keys");
                let _ = keycaps(&keys, &k);
            }
        }
    }
}
