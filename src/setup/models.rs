//! Settings › Models: which of OpenCode's models the Start agent dialog and the chat offer.

use rune::{El, col, row, text};
use rune_kit::{Kit, Switch, TextInput};

use crate::State;
use crate::view::button;

use super::{busy, left, note, section};

/// Settings › Models: which of the service's models the Start agent dialog offers. One section
/// to filter them and reset the switches, then one per provider, each model with its switch.
pub(super) fn models_sections(s: &State, k: &Kit) -> Vec<El> {
    use crate::sources::opencode::ModelOption;
    const ABOUT: &str = "Which of OpenCode's models the Start agent dialog and the chat offer. Models OpenCode adds later start off. Reset to defaults switches them as OpenCode Desktop does: each provider's newest models, and OpenCode's free ones.";
    let vis = &s.settings.model_visibility;
    let intro = section("setup-models", "Models", None, k).child(note(ABOUT, k));
    let models = match (&s.settings.opencode, &s.agents.models) {
        (false, _) => return vec![intro.child(note("Turn on OpenCode in Settings › OpenCode to choose its models.", k))],
        (true, None) => return vec![intro.child(busy("Listing OpenCode's models", k))],
        (true, Some(Err(e))) => return vec![intro.child(note(format!("Couldn't list OpenCode's models: {e}"), k))],
        (true, Some(Ok(m))) => &m.list,
    };
    let shown = models.iter().filter(|m| m.shown(vis)).count();
    let filter = TextInput::new(&s.form.model_filter)
        .label("Filter models")
        .placeholder("Filter by name or provider")
        .width(Some(280.0))
        .on_edit(|s: &mut State| &mut s.form.model_filter)
        .build(k)
        .key("model-filter");
    let mut tools = row().w_full().gap(10.0).center_y().child(filter);
    if models.iter().any(|m| m.shown(vis) != m.shown_by_default) {
        let defaults: Vec<(String, bool)> = models.iter().map(|m| (m.key(), m.shown_by_default)).collect();
        tools = tools.child(button("Reset to defaults").on_press(move |s: &mut State| s.update_settings(|x| x.model_visibility = defaults.iter().cloned().collect())).build(k).key("models-reset"));
    }
    let intro = section("setup-models", "Models", Some((format!("{shown} of {} shown", models.len()), k.c.text_muted)), k)
        .child(note(ABOUT, k))
        .child(tools);
    let query = s.form.model_filter.text.trim().to_lowercase();
    let matches = |m: &ModelOption| query.is_empty() || [&m.name, &m.choice.id, &m.group].iter().any(|t| t.to_lowercase().contains(&query));
    let mut out = vec![intro];
    let mut groups: Vec<(&str, Vec<&ModelOption>)> = Vec::new();
    for m in models.iter().filter(|m| matches(m)) {
        match groups.iter_mut().find(|(g, _)| *g == m.group) {
            Some((_, list)) => list.push(m),
            None => groups.push((&m.group, vec![m])),
        }
    }
    if groups.is_empty() {
        out.push(section("setup-models-none", "No models match", None, k));
    }
    for (group, list) in groups {
        let on = list.iter().filter(|m| m.shown(vis)).count();
        let all_on = on == list.len();
        let keys: Vec<ModelOption> = list.iter().map(|m| (*m).clone()).collect();
        let provider = list[0].choice.provider.clone();
        let bulk = button(if all_on { "Hide all" } else { "Show all" })
            .on_press(move |s: &mut State| {
                s.update_settings(|x| {
                    for m in &keys {
                        set_model_shown(x, m, !all_on);
                    }
                })
            })
            .build(k)
            .key(format!("models-all-{provider}"));
        let mut sec = section(&format!("setup-models-{provider}"), group, Some((format!("{on} of {} shown", list.len()), k.c.text_muted)), k).child(left(bulk));
        for m in list {
            let on = m.shown(vis);
            let changed = on != m.shown_by_default;
            let model = m.clone();
            let switch = Switch::new(on)
                .label(format!("Offer {}", m.name))
                .hide_label()
                .on_toggle(move |s: &mut State| s.update_settings(|x| set_model_shown(x, &model, !on)))
                .build(k)
                .key(format!("model-{}", m.key()));
            let mut name = row().gap(8.0).center_y().child(text(m.name.clone()).font(k.ty.ui).color(k.c.text_base));
            if changed {
                name = name.child(text("changed").font(k.ty.small).color(k.c.text_faint));
            }
            let label = col().grow(1.0).shrink().w(0.0).gap(2.0).child(name).child(text(m.choice.id.clone()).font(k.ty.small).color(k.c.text_faint));
            sec = sec.child(row().key(format!("model-row-{}", m.key())).w_full().center_y().gap(12.0).child(label).child(switch));
        }
        out.push(sec);
    }
    out
}

/// Shows or hides `m` in the Start agent dialog and the chat.
fn set_model_shown(x: &mut crate::settings::Settings, m: &crate::sources::opencode::ModelOption, shown: bool) {
    x.model_visibility.insert(m.key(), shown);
}
