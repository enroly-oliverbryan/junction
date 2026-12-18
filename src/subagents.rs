//! Subagents in the chat, as OpenCode Desktop shows them (OpenCode Desktop's
//! `opencode-feature-subagents`), with `State` as their `SubagentsHost`.
//!
//! A subagent's row in the timeline (session-view's event row) opens its session in the chat in
//! place of the focused one (`AgentLive::child`): its timeline, and under it Desktop's status bar
//! (running or how it ended, its run time, agent and model) with Main session, which Escape
//! presses too, in the composer's place. While anything below the focused session runs, the
//! running list's capsule ("2 subagents · 1 shell") sits over the composer; its list opens a
//! subagent's page, follows a background shell's output, or stops either.
//!
//! The live thread keeps the families (`LiveEvent::Family`: each member's info, who runs),
//! passes on `shell.*` and background job events (`LiveEvent::BackgroundEvent`), and makes the
//! list's reads and Stops (`LiveCommand::Background`, answered by `LiveEvent::Background`).

use std::collections::HashSet;

use opencode_feature_subagents::{self as subagents, Shells, SubagentJob, SubagentModel, SubagentsHost, jobs, reply, shells};
use opencode_kit::model::{Message, Pending, SessionInfo, Transcript};
use rune::{El, KeyEvent, Tx, col, el};
use session_view::palette::Pal;

use crate::State;
use crate::sources::opencode_live::{Family, LiveCommand};

impl SubagentsHost for State {
    fn shells(&self) -> &Shells {
        &self.agents.live.shells
    }
    fn shells_mut(&mut self) -> &mut Shells {
        &mut self.agents.live.shells
    }
    fn session_info(&self, id: &str) -> Option<&SessionInfo> {
        self.agents.live.info(id)
    }
    fn sessions(&self) -> &[SessionInfo] {
        &self.agents.live.family
    }
    fn transcript(&self, id: &str) -> Option<&Transcript> {
        self.agents.live.transcript_of(id)
    }
    fn transcripts_version(&self) -> Option<u64> {
        Some(self.agents.live.transcript_version)
    }
    fn running_sessions(&self) -> &HashSet<String> {
        &self.agents.live.running
    }
    fn composer_is_empty(&self) -> bool {
        let live = &self.agents.live;
        live.composer.text.trim().is_empty() && live.files.is_empty() && live.paths.is_empty()
    }
    /// Its own model, else its last reply's, labelled as the composer's picker labels them.
    fn subagent_model(&self, id: &str) -> Option<SubagentModel> {
        let live = &self.agents.live;
        let info = live.info(id)?;
        let m = match info.model.clone().filter(|m| !m.id.is_empty()) {
            Some(m) => m,
            None => live.transcript_of(id)?.messages.iter().rev().find_map(|m| match m {
                Message::Assistant(a) => a.model.as_ref().filter(|m| !m.id.is_empty()).cloned(),
                _ => None,
            })?,
        };
        let variant = (!m.variant.is_empty() && m.variant != "default").then(|| m.variant.clone());
        let provider_icon = session_view::pickers::mark::icon_for(&m.provider, None, Some(&m.id));
        Some(SubagentModel { provider: live.pickers.provider_label(&m), provider_icon, name: live.pickers.model_name(&m), variant })
    }
    fn knobs(&self) -> &rune_knobs::Knobs {
        &self.agents.live.knobs
    }
    fn open_subagent_session(&mut self, parent: &str, child: &str, title: &str, agent: &str, _tx: &mut Tx) {
        open(self, parent, child, title, agent);
    }
    fn navigate_to_session(&mut self, id: &str, _tx: &mut Tx) {
        show(self, id);
    }
    /// Junction lists no jobs of its own: the running list reads them from the server.
    fn working_jobs_changed(&mut self) {}
    /// The running list and the plan's list share the space over the composer.
    fn on_activity_open_changed(&mut self, open: bool) {
        if open {
            self.agents.live.todo_open = false;
        }
    }
    fn spawn_shell_request(&mut self, job: SubagentJob) {
        let SubagentJob::Server { request, .. } = job;
        self.live(LiveCommand::Background(request));
    }
    fn activity_clock_sec(&self) -> i64 {
        match self.agents.live.activity_clock {
            0 => self.agents.live.now_ms.div_euclid(1000),
            sec => sec,
        }
    }
    fn set_activity_clock_sec(&mut self, second: i64) {
        self.agents.live.activity_clock = second;
    }
}

/// Opens subagent `child` of `parent` in the chat. One the live thread hasn't reported yet gets
/// what its call says of it until it does.
pub fn open(s: &mut State, parent: &str, child: &str, title: &str, agent: &str) {
    let live = &mut s.agents.live;
    if live.info(child).is_none() {
        let directory = live.info(parent).map(|i| i.directory.share()).unwrap_or_default();
        live.family.push(SessionInfo {
            id: child.into(),
            parent: parent.into(),
            title: title.into(),
            agent: opencode_kit::model::intern_agent_opt(agent),
            directory,
            ..Default::default()
        });
    }
    show(s, child);
}

/// Shows `id` in the chat: the focused session's own chat, or a subagent of its family.
pub fn show(s: &mut State, id: &str) {
    let live = &mut s.agents.live;
    live.child = (live.focused.as_deref() != Some(id)).then(|| id.to_owned());
    s.sync_shown();
}

/// The chat's session changed (`State::sync_shown`): the running list shuts, and the session's
/// shells and jobs are read.
pub fn shown_changed(s: &mut State) {
    if s.agents.live.shells.is_open() {
        shells::set_open(s, false);
    }
    list(s);
}

/// The shown session's background shells (by its folder) and jobs, read from the server.
fn list(s: &mut State) {
    let Some(id) = s.agents.live.shown().map(str::to_owned) else { return };
    let dir = s.agents.live.info(&id).map(|i| i.directory.clone()).filter(|d| !d.is_empty()).or_else(|| {
        let focused = s.agents.live.focused.as_deref()?;
        s.agents.sessions.iter().find(|a| a.id == focused).map(|a| a.directory.clone())
    });
    if let Some(dir) = dir {
        shells::list(s, &dir);
    }
    jobs::list(s, &id);
}

/// The stream came back: what it missed is read again.
pub fn reconnected(s: &mut State) {
    shells::forget_lists(s);
    jobs::reset(s);
    list(s);
}

/// The families as the live thread last reported them. A subagent the chat shows that the live
/// thread doesn't know yet keeps what its call said of it.
pub fn family(s: &mut State, f: Family) {
    let live = &mut s.agents.live;
    let kept = live.child.as_ref().filter(|c| !f.sessions.iter().any(|i| i.id == **c)).and_then(|c| live.info(c).cloned());
    live.family = f.sessions;
    live.family.extend(kept);
    live.running = f.running.into_iter().collect();
}

/// A `shell.*` or background job event.
pub fn event(s: &mut State, ty: &str, data: &serde_json::Value) {
    if ty.starts_with("shell.") {
        shells::event(s, ty, data);
    } else {
        jobs::event(s, ty, data);
    }
}

/// The running list's timers, its machine catching up with what runs, and the timeline's shell
/// consoles following their output.
pub fn poll(s: &mut State, tx: &mut Tx) -> bool {
    let changed = shells::poll(s, tx);
    let shown = s.agents.live.shown().map(str::to_owned);
    shells::sync_capsule(s, shown.as_deref()) || changed
}

/// Escape shuts the running list, else takes a subagent's page back to its parent's.
pub fn escape(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.key != rune::Key::Escape {
        return false;
    }
    if s.agents.live.shells.is_open() {
        tx.instant();
        shells::set_open(s, false);
        return true;
    }
    reply::esc(s, ev, tx)
}

/// The running list's capsule over the composer, on the focused session's own chat.
pub fn capsule(s: &State, p: &Pal, id: &str) -> Option<El> {
    if s.agents.live.child.is_some() {
        return None;
    }
    subagents::capsule(s, p, id)
}

/// A subagent's page has no composer: the dock while one of its requests waits on me, and its
/// status bar.
pub fn page_dock(s: &State, p: &Pal, id: &str) -> El {
    let side = session_view::style::DOCK_SIDE;
    col()
        .key("composer-dock")
        .w_full()
        .center()
        .px(side)
        .pb(side)
        .children(session_view::composer::request_dock(s, p).map(|d| d.mb(8.0)))
        .children(reply::status_line(s, p, id))
}

/// The running list over the composer while open, with a press outside shutting it.
pub fn overlays(s: &State, p: &Pal) -> Vec<El> {
    let Some(id) = s.agents.live.shown() else { return Vec::new() };
    let Some(panel) = subagents::panel(s, p, id) else { return Vec::new() };
    let dismiss = el()
        .key("activity-dismiss")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .transition(rune::Transition::none())
        .on_background_press(|s: &mut State, tx: &mut Tx| {
            tx.instant();
            shells::set_open(s, false);
        });
    vec![dismiss, panel]
}

/// The requests the dock offers on `id`'s page: a watched session's are its whole family's, a
/// subagent's its own and those of the subagents under it.
pub fn pending(s: &State, id: &str) -> Vec<Pending> {
    let live = &s.agents.live;
    if let Some(l) = live.get(id) {
        return l.pending.clone();
    }
    let Some(root) = live.focused.as_deref().and_then(|f| live.get(f)) else { return Vec::new() };
    root.pending.iter().filter(|p| subagents::descends(s, p.session(), id)).cloned().collect()
}

/// Whether subagent `child`, or one below it, has a permission or question waiting on me.
pub fn waiting(s: &State, child: &str) -> bool {
    !pending(s, child).is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use session_view::TimelineHost;

    fn state() -> State {
        let mut s = crate::init();
        crate::scene_agent_subagents(&mut s);
        s
    }

    fn esc() -> KeyEvent {
        KeyEvent { key: rune::Key::Escape, mods: rune::Mods::default() }
    }

    #[test]
    fn a_subagents_row_opens_its_page_and_escape_goes_back() {
        let mut s = state();
        let mut tx = Tx::default();
        assert!(s.can_open_subagent());
        use session_view::activity::events::SubagentTarget;
        assert_eq!(s.resolve_subagent("ses_2", SubagentTarget::Confirmed("ses_c1")), Some("ses_c1"));
        assert_eq!(s.resolve_subagent("ses_2", SubagentTarget::ByTitle("Find every caller")), Some("ses_c1"), "before the call names it, by its title");
        s.open_subagent("ses_2", "ses_c1", "Find every caller of TagService.list", "explore", &mut tx);
        assert_eq!(s.agents.live.focused.as_deref(), Some("ses_2"), "the chat stays the recorded session's");
        assert_eq!(s.agents.live.shown(), Some("ses_c1"));
        assert_eq!(TimelineHost::active_session_id(&s), Some("ses_c1"));
        assert!(s.agents.live.transcript().is_none(), "the subagent's transcript is read in place of its parent's");
        assert!(reply::status_line(&s, &session_view::palette::pal(true), "ses_c1").is_some(), "its status bar shows");
        assert!(crate::chat::on_key(&mut s, &esc(), &mut tx));
        assert_eq!(s.agents.live.shown(), Some("ses_2"), "Escape is Main session");
        assert!(!crate::chat::on_key(&mut s, &esc(), &mut tx), "on the parent's page Escape goes on");
    }

    #[test]
    fn escape_in_the_composer_shuts_the_running_list_first() {
        let mut s = state();
        let mut tx = Tx::default();
        shells::set_open(&mut s, true);
        assert!(s.agents.live.shells.is_open());
        assert!(session_view::composer::ComposerHost::composer_on_key(&mut s, &esc(), &mut tx));
        assert!(!s.agents.live.shells.is_open());
    }

    #[test]
    fn another_session_in_the_pane_leaves_the_subagents_page() {
        let mut s = state();
        show(&mut s, "ses_c1");
        s.close_chat();
        assert_eq!(s.agents.live.child, None);
        s.open_chat("ses_2");
        assert_eq!(s.agents.live.shown(), Some("ses_2"));
    }

    #[test]
    fn a_subagent_not_reported_yet_opens_with_what_its_call_says() {
        let mut s = state();
        open(&mut s, "ses_2", "ses_c9", "Check the migration", "general");
        assert_eq!(s.agents.live.info("ses_c9").and_then(|i| i.parent.as_deref()), Some("ses_2"));
        let reported = Family { sessions: s.agents.live.family.iter().filter(|i| i.id != "ses_c9").cloned().collect(), running: vec![] };
        family(&mut s, reported);
        assert!(s.agents.live.info("ses_c9").is_some(), "kept while it shows");
        assert!(s.agents.live.running.is_empty());
    }

    #[test]
    fn the_running_list_counts_whats_below_the_session_and_waits_on_it() {
        let s = state();
        assert_eq!(subagents::counts(&s, "ses_2"), (1, 0, 0), "the explorer runs, the reviewer is done");
        assert!(capsule(&s, &session_view::palette::pal(true), "ses_2").is_some());
    }

    #[test]
    fn a_subagents_page_offers_its_own_requests_only() {
        let mut s = state();
        let ask = |id: &str, session: &str| opencode_kit::model::parse_permission(&serde_json::json!({"id": id, "sessionID": session, "action": "bash"})).unwrap();
        s.agents.live.sessions[0].pending = vec![ask("per_c1", "ses_c1"), ask("per_c2", "ses_c2")];
        let ids = |v: Vec<Pending>| v.iter().map(|p| p.id().to_owned()).collect::<Vec<_>>();
        assert_eq!(ids(pending(&s, "ses_2")), ["per_c1", "per_c2"], "the parent's page has the family's");
        assert_eq!(ids(pending(&s, "ses_c1")), ["per_c1"]);
        assert!(waiting(&s, "ses_c1"), "its row says it waits on me");
    }
}
