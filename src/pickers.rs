//! The chat composer's model and effort pickers: OpenCode Desktop's own (session-view's
//! `pickers`), with `State` as their host. The model's trigger opens Desktop's model dialog, the
//! effort's its menu (for a model that has efforts). A pick is kept against the focused session
//! and goes with the next prompt (`Prompt::model`), which switches the session to it; once the
//! session runs with it (`session.model.selected`) the pick goes, so the session follows changes
//! made elsewhere. The lists come from the service with the Start agent dialog's
//! (`Command::ListModels`), and Settings › Models decides which models are listed.

use opencode_kit::model::ModelRef;
use rune::{El, KeyEvent, Tx};
use session_view::palette::Pal;
use session_view::pickers::{Effort, ModelAction, ModelPrefs, PickerHost, Pickers, Selection};

use crate::State;
use crate::sources::opencode::Catalog;
use crate::sync::Command;

impl PickerHost for State {
    fn pickers(&self) -> &Pickers {
        &self.agents.live.pickers
    }
    fn pickers_mut(&mut self) -> &mut Pickers {
        &mut self.agents.live.pickers
    }
    /// Picks are kept per session; there's no new-session composer in the chat.
    fn picker_scope(&self) -> String {
        self.agents.live.focused.clone().unwrap_or_default()
    }
    /// A session with no agent recorded runs as the service's default, so that's what it reports:
    /// `picked_choice` sends an agent the server doesn't hold, and the agent stays as started.
    fn picker_running(&self) -> Option<Selection> {
        let live = &self.agents.live;
        let l = live.get(live.focused.as_deref()?)?;
        let agent = live.pickers.effective_agent(&l.agent, self.picker_show_agent()).to_owned();
        Some(Selection { model: l.model.clone().unwrap_or_default(), agent, effort: Effort::Chosen })
    }
    fn picker_fallback_model(&self) -> Option<ModelRef> {
        self.agents.live.pickers.fallback_model()
    }
    /// The agent stays as the session started: Junction's sessions run as the service's default.
    fn picker_show_agent(&self) -> bool {
        false
    }
    /// Settings › Models decides which models are listed, so there's no Manage models here.
    fn picker_model_actions(&self) -> Vec<ModelAction> {
        Vec::new()
    }
    /// Lists Settings › Models' choices, and asks the service again when it listed none or not
    /// the model the session runs with.
    fn picker_model_opening(&mut self, _tx: &mut Tx) {
        sync_visibility(self);
        let model = PickerHost::selection(self).model;
        let pk = &self.agents.live.pickers;
        let missing = !model.id.is_empty() && !pk.catalog.models.iter().any(|m| m.id() == model.id && m.provider() == model.provider);
        if pk.catalog.models.is_empty() || missing {
            self.send(Command::ListModels);
        }
    }
}

/// The service listed its models: the pickers take its lists. OpenCode's own model prefs
/// (favourites, recent picks, each model's effort) are read the first time only, so picks made
/// here since stay; they aren't written back.
pub fn load_catalog(s: &mut State, catalog: &Catalog) {
    let live = &mut s.agents.live;
    let pk = &mut live.pickers;
    pk.load_providers(&catalog.providers);
    pk.load_models(&catalog.models);
    pk.load_agents(&catalog.agents);
    pk.load_config(&catalog.config);
    if !live.prefs_loaded && !catalog.prefs.is_null() {
        pk.prefs = ModelPrefs::from_json(&catalog.prefs, None);
        live.prefs_loaded = true;
    }
    sync_visibility(s);
}

/// Settings › Models' switches as the list's visibility (keys `provider/id` there,
/// `provider:id` here). Every listed model gets one, as session-view would otherwise follow
/// Desktop's default list for a model never switched: here it's hidden, as there.
fn sync_visibility(s: &mut State) {
    let vis = &s.settings.model_visibility;
    let user = s.agents.live.pickers.catalog.models.iter().map(|m| (format!("{}:{}", m.provider(), m.id()), vis.get(&format!("{}/{}", m.provider(), m.id())).copied().unwrap_or(false))).collect();
    s.agents.live.pickers.prefs.user = user;
}

/// The model and effort triggers, after the attach button, as Desktop's toolbar; just the attach
/// button until the service has listed its models. The session's context usage sits at the far
/// end, left of the send button.
pub fn toolbar(s: &State, p: &Pal) -> Vec<El> {
    let mut items = vec![session_view::composer::attach_button::<State>(p)];
    if !s.agents.live.pickers.catalog.models.is_empty() {
        items.extend(session_view::pickers::view::triggers(s, p));
    }
    items.extend(crate::auto_accept::pill(s, p));
    // "Queue ⌘⏎" while the session runs (`queue.rs`).
    items.push(rune::spacer().key("room").h(28.0).min_w(0.0).justify_end().center_y().children(crate::queue::hint(s, p)));
    items.extend(crate::chat_features::context_indicator(s, p));
    items
}

/// The open picker over the window: the model dialog or the effort menu.
pub fn overlays(s: &State, p: &Pal) -> Vec<El> {
    session_view::pickers::view::layer(s, p)
}

/// The pickers' shortcuts from the composer: ⌘' opens the model's list, ⇧⌘D cycles the effort.
/// The agent's (⌘., ⇧⌘.) are left out, as its picker is.
pub fn key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    use session_view::keymap::Bind;
    if Bind::Agent.matches(ev) || Bind::AgentBack.matches(ev) {
        return false;
    }
    s.picker_key(ev, tx)
}

/// The model dialog's hover flyout (a model's efforts beside its row).
pub fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    session_view::pickers::hover::poll(s, now, tx)
}

/// The sessions' latest: a pick a session now runs with is done, so it follows changes made
/// elsewhere (Desktop's `selected_landed`).
pub fn settle(s: &mut State) {
    let show_agent = s.picker_show_agent();
    let live = &mut s.agents.live;
    for l in &live.sessions {
        let Some(model) = &l.model else { continue };
        let pk = &live.pickers;
        let landed = pk.selections.get(&l.id).is_some_and(|held| held.agent == pk.effective_agent(&l.agent, show_agent) && held.model == *model);
        if landed {
            live.pickers.selections.remove(&l.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use session_view::composer::ComposerHost;
    use session_view::pickers::Kind;

    fn state() -> State {
        let mut s = crate::init();
        crate::scene_agent_live(&mut s);
        s
    }

    #[test]
    fn the_toolbar_shows_the_sessions_model_and_its_effort() {
        let s = state();
        assert_eq!(s.picker_current(Kind::Model), "openai:gpt-6.2-sol");
        assert!(s.has_effort(), "GPT-6.2 Sol has efforts");
        assert_eq!(s.picker_current(Kind::Effort), "default");
    }

    #[test]
    fn a_pick_goes_with_the_next_prompt_and_settles_once_the_session_runs_with_it() {
        let mut s = state();
        s.open_picker(Kind::Model);
        s.choose_picker("claude-agent:opus");
        assert_eq!(s.picker_current(Kind::Model), "claude-agent:opus");
        let (agent, model) = s.picked_choice();
        assert_eq!(agent, None, "the agent stays");
        assert_eq!(model.map(|m| m.key()), Some("claude-agent:opus".into()));

        s.agents.live.composer = rune::TextEdit::new("Carry on");
        s.composer_send(&mut Tx::default());
        assert!(s.agents.live.pickers.selections.get("ses_2").is_some(), "held until the server says");

        let mut l = s.agents.live.sessions[0].clone();
        l.model = Some(ModelRef { provider: "claude-agent".into(), id: "opus".into(), variant: String::new() });
        s.got_live(crate::sources::opencode_live::LiveEvent::Sessions(vec![l]));
        assert!(s.agents.live.pickers.selections.get("ses_2").is_none());
        assert_eq!(s.picker_current(Kind::Model), "claude-agent:opus");
        assert_eq!(s.picked_choice(), (None, None), "nothing to switch any more");
    }

    #[test]
    fn the_toolbar_reads_the_last_steps_tokens_against_its_models_window() {
        use crate::chat_features::{ContextUsage, context_usage};
        let mut s = state();
        assert_eq!(context_usage(&s), Some(ContextUsage { tokens: 61_394, limit: Some(400_000) }));
        assert_eq!(context_usage(&s).and_then(|u| u.percent()), Some(15));
        let Some(opencode_kit::model::Message::Assistant(a)) = s.agents.live.transcript_mut().unwrap().messages.get_mut(1) else { panic!() };
        a.model = Some(opencode_kit::model::intern_model(ModelRef { provider: "elsewhere".into(), id: "unknown".into(), variant: String::new() }));
        assert_eq!(context_usage(&s).map(|u| (u.limit, u.percent())), Some((None, None)), "a model the catalog doesn't know has no window");
        if let Some(opencode_kit::model::Message::Assistant(a)) = s.agents.live.transcript_mut().unwrap().messages.get_mut(1) {
            a.set_tokens(None);
        }
        assert_eq!(context_usage(&s), Some(ContextUsage { tokens: 0, limit: Some(400_000) }), "none yet: the session's model's window, empty");
        s.agents.live.focused = None;
        assert_eq!(context_usage(&s), None, "no session in the chat");
    }

    #[test]
    fn settings_models_decides_what_the_dialog_lists() {
        let mut s = state();
        s.settings.model_visibility.insert("claude-agent/sonnet".into(), false);
        s.open_picker(Kind::Model);
        let keys: Vec<String> = s.picker_items().into_iter().map(|i| i.key).collect();
        assert!(keys.contains(&"claude-agent:opus".to_owned()));
        assert!(!keys.contains(&"claude-agent:sonnet".to_owned()));
    }
}
