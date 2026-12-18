//! Settings › Chat: the editor file links open in, code wrapping, next-prompt suggestions,
//! agents' emoji reactions and auto-accepting permissions.

use rune::{El, Tx, row, text};
use rune_kit::{Field, Kit, glyphs};
use opencode_ui::popup::{self, Item, Menu, MenuButton, PopupHost};

use crate::State;

use super::{section, setting_switch};

/// The editor picker's menu (which app file links in the chat open in: the system's default for
/// the file, or one of the editors installed, OpenCode Desktop's list), and its row for the system default.
const EDITOR_MENU: &str = "editor-menu";
const SYSTEM_DEFAULT: &str = "default";

/// The editors Settings offers: the installed ones, and the saved one if it isn't found any more,
/// so the choice reads as it is.
fn editor_ids(s: &State) -> Vec<&'static str> {
    let mut ids: Vec<&'static str> = s.form.editors.clone().unwrap_or_default();
    if let Some(saved) = s.settings.editor.as_deref()
        && let Some(id) = crate::editor::known().find(|id| *id == saved)
        && !ids.contains(&id)
    {
        ids.push(id);
    }
    ids
}

fn editor_label(editor: Option<&str>) -> &'static str {
    editor.map_or("System default", crate::editor::label)
}

/// "Open files in": a button with the chosen editor's icon, opening a menu of the editors with
/// theirs (opencode-ui's drawn menu, as macOS's own can't show app icons). The system default
/// shows Finder's.
fn editor_picker(s: &State, k: &Kit) -> El {
    let current = s.settings.editor.as_deref();
    let open = s.popup().open_at(EDITOR_MENU);
    let label = editor_label(current);
    let ink = k.c.icon_muted;
    let mark = match current {
        Some(id) => crate::editor::mark(Some(id), k.dark).map(|m| rune::icon(m, 16.0)),
        None => Some(rune::icon(&glyphs::FILE, 16.0).color(ink)),
    };
    crate::view::button(label)
        .label_with(move |font, color| {
            row()
                .gap(6.0)
                .center_y()
                .children(mark)
                .child(text(label).font(font).color(color))
                .child(rune::icon(&glyphs::CHEVRON_DOWN, 12.0).color(ink))
        })
        .expanded(open)
        .build(k)
        .key(EDITOR_MENU)
        .label(format!("Open files in {label}"))
        .menu_button(EDITOR_MENU, |s: &mut State, tx: &mut Tx| {
            let current = s.settings.editor.clone();
            let rows = std::iter::once(None).chain(editor_ids(s).into_iter().map(Some)).map(|id| {
                let item = Item::new(id.unwrap_or(SYSTEM_DEFAULT), editor_label(id)).checked(id == current.as_deref());
                match id {
                    Some(id) => item.app_icon(crate::editor::icon_name(id)),
                    None => item.slot_icon(&glyphs::FILE),
                }
            });
            let menu = Menu::new("Open files in").min_width(180.0).items(rows);
            popup::open_drawn(s, menu, EDITOR_MENU, tx, |s: &mut State, picked: Option<&str>, _: &mut Tx| {
                let Some(id) = picked else { return };
                let editor = (id != SYSTEM_DEFAULT).then(|| id.to_owned());
                s.update_settings(|st| st.editor = editor);
            });
        })
}
/// Settings › Chat: the editor file links open in, code wrapping, next-prompt suggestions and
/// agents' emoji reactions.
pub(super) fn chat_section(s: &State, k: &Kit) -> El {
    let picker = editor_picker(s, k);
    let mut field = Field::new().label("Open files in").control(picker);
    if s.form.editors.is_none() {
        field = field.suffix("Looking for installed editors.");
    }
    let wrap = setting_switch(s.settings.wrap_code, "Wrap long lines in code blocks", "wrap-code", k, |s: &mut State| {
        s.agents.live.code_wrap.clear();
        s.update_settings(|st| st.wrap_code = !st.wrap_code);
    });
    let media = setting_switch(s.settings.transcript_media, "Show images, video and audio replies name", "transcript-media", k, |s: &mut State| s.update_settings(|st| st.transcript_media = !st.transcript_media));
    let suggest = setting_switch(s.settings.prompt_suggestions, "Suggest the next prompt", "prompt-suggestions", k, |s: &mut State| s.update_settings(|st| st.prompt_suggestions = !st.prompt_suggestions));
    let react = setting_switch(s.settings.reactions, "Let agents react to my messages with emoji", "reactions", k, |s: &mut State| s.update_settings(|st| st.reactions = !st.reactions));
    let auto = setting_switch(s.settings.auto_accept, "Approve permissions without asking", "auto-accept", k, |s: &mut State| {
        let on = !s.settings.auto_accept;
        opencode_feature_timeline_extras::auto_accept::set_auto_accept(s, on);
    });
    let auto_note = super::note("The default for every checkout. ⇧⌘A in a session sets it for that session's checkout.", k);
    section("setup-editor", "Chat", None, k).child(field.build(k)).child(wrap).child(media).child(suggest).child(react).child(auto).child(auto_note)
}
