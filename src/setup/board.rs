//! Settings › Board: which column each Jira status goes in.

use rune::{El, Tx, row, text};
use rune_kit::{Kit, Select};

use crate::State;
use crate::model::{Column, DEFAULT_COLUMNS, STATUS_COLUMNS, column_for_status};
use crate::settings::Settings;
use crate::view::button;

use super::{left, note, section, toggle};

/// The statuses to map: every status on the board, plus any with an override.
fn statuses(s: &State) -> Vec<(String, String)> {
    let mut out: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    for t in &s.tickets {
        out.entry(t.status.to_ascii_lowercase()).or_insert_with(|| t.status.clone());
    }
    for status in s.settings.columns.keys() {
        out.entry(status.clone()).or_insert_with(|| title_case(status));
    }
    out.into_iter().collect()
}

fn title_case(s: &str) -> String {
    let mut chars = s.chars();
    chars.next().map(|f| f.to_uppercase().collect::<String>() + chars.as_str()).unwrap_or_default()
}

pub(super) fn columns_section(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let mut sec = section("setup-columns", "Columns", None, k).child(note(
        "Which column each Jira status goes in. Statuses not listed go by their category: To Do in Todo, Done in Release, the rest in Doing. Only statuses on the board right now are listed.",
        k,
    ));
    let labels: Vec<&str> = STATUS_COLUMNS.iter().map(|c| c.title()).collect();
    let list = statuses(s);
    if list.is_empty() {
        sec = sec.child(note("No tickets on the board yet.", k));
    }
    for (status, display) in list {
        let category = s.tickets.iter().find(|t| t.status.eq_ignore_ascii_case(&status)).map(|t| t.status_category.as_str()).unwrap_or("");
        let current = column_for_status(&status, category, &s.settings.columns);
        let overridden = s.settings.columns.contains_key(&status);
        let key = format!("column-{status}");
        let open_key = key.clone();
        let st = status.clone();
        let picker = Select::new(key.clone(), &labels)
            .current(Some(current.title()))
            .label(format!("Column for {display}"))
            .width(140.0)
            .open(s.form.open.as_deref() == Some(key.as_str()))
            .on_toggle(move |s: &mut State| toggle(s, &open_key))
            .on_close(|s: &mut State| s.form.open = None)
            .on_choose(move |s: &mut State, title: &str, _: &mut Tx| {
                s.form.open = None;
                let Some(col) = STATUS_COLUMNS.iter().copied().find(|c| c.title() == title) else { return };
                let st = st.clone();
                s.update_settings(|x| set_column(x, &st, col));
            })
            .build(k, layer);
        let name = text(display).font(k.ty.ui).color(k.c.text_base);
        let mut left = row().grow(1.0).shrink().w(0.0).gap(8.0).center_y().child(name);
        if overridden {
            left = left.child(text("changed").font(k.ty.small).color(k.c.text_faint));
        }
        sec = sec.child(row().key(format!("status-{status}")).w_full().center_y().gap(12.0).child(left).child(picker));
    }
    if !s.settings.columns.is_empty() {
        sec = sec.child(left(
            button("Reset to defaults").on_press(|s: &mut State| s.update_settings(|x| x.columns.clear())).build(k).key("columns-reset")),
        );
    }
    sec
}

/// Maps a status to a column, dropping the override when it matches the default anyway.
fn set_column(settings: &mut Settings, status: &str, col: Column) {
    settings.columns.remove(status);
    let default = DEFAULT_COLUMNS.iter().find(|(s, _)| *s == status).map(|&(_, c)| c);
    if default != Some(col) {
        settings.columns.insert(status.to_string(), col);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn column_overrides_drop_when_they_match_the_default() {
        let mut s = Settings::default();
        set_column(&mut s, "code review", Column::Doing);
        assert_eq!(s.columns.get("code review"), Some(&Column::Doing));
        set_column(&mut s, "code review", Column::Waiting);
        assert!(s.columns.is_empty(), "back to the default");
        set_column(&mut s, "parked", Column::Waiting);
        assert_eq!(s.columns.get("parked"), Some(&Column::Waiting));
    }
}
