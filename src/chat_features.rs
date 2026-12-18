//! OpenCode Desktop's session features in the chat, from OpenCode Desktop's feature crates, with
//! `State` as their host: the agent's plan as a pill over the composer
//! (`opencode-feature-timeline-extras::todos`), the session's context usage in the composer's
//! toolbar (Desktop's Context plugin, read through session-view's `usage`), compacting the
//! session (Desktop's Compact session: `/compact`, or the context popover's button) and Find in the
//! transcript (`opencode-feature-find`, ⌘F, ⌘G and ⇧⌘G, its bar under the chat's header).

use opencode_feature_find::{self as find, Find, FindHost};
use opencode_feature_timeline_extras::todos::{self, Ticks, TodosHost};
use opencode_kit::model::Transcript;
use rune::{El, KeyEvent, Tx, el};
use session_view::palette::Pal;

use crate::State;

impl TodosHost for State {
    /// Every session counts as running here, so the plan stays over the composer while the agent
    /// pauses mid-plan (a question, a permission, a reply between steps), as Desktop's hides it.
    /// The plan still goes once each of its todos is finished.
    fn is_session_running(&self, _id: &str) -> bool {
        true
    }
    fn transcript(&self, id: &str) -> Option<&Transcript> {
        self.agents.live.transcript_of(id)
    }
    fn transcript_version(&self, _id: &str) -> u64 {
        self.agents.live.transcript_version
    }
    fn session_revert(&self, id: &str) -> Option<&str> {
        crate::history::session_revert(self, id)
    }
    fn knobs(&self) -> &rune_knobs::Knobs {
        &self.agents.live.knobs
    }
    fn todo_open(&self) -> bool {
        self.agents.live.todo_open
    }
    fn set_todo_open(&mut self, open: bool) {
        self.agents.live.todo_open = open;
    }
    fn todo_ticks(&self) -> &Ticks {
        &self.agents.live.todo_ticks
    }
    fn todo_ticks_mut(&mut self) -> &mut Ticks {
        &mut self.agents.live.todo_ticks
    }
}

/// The pills over the composer: the plan's, while it has todos left, whether the agent runs or not.
pub fn pills(s: &State, p: &Pal, id: &str) -> Option<El> {
    todos::pill(s, p, id)
}

/// The plan's list over the chat while open, with a press outside closing it.
pub fn overlays(s: &State, p: &Pal) -> Vec<El> {
    let Some(id) = s.agents.live.focused.as_deref() else { return Vec::new() };
    let Some(panel) = todos::panel(s, p, id) else { return Vec::new() };
    let dismiss = el()
        .key("todo-dismiss")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .transition(rune::Transition::none())
        .on_background_press(|s: &mut State, tx: &mut Tx| {
            tx.instant();
            s.agents.live.todo_open = false;
        });
    vec![dismiss, panel]
}

/// The features' frame work: the plan's finishing ticks, Find's index and matches.
pub fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let ticked = todos::sync(s, now, tx) | crate::context::poll(s, now, tx);
    find::poll(s, tx) || ticked
}

/// The Find bar, while Find is open.
pub fn find_bar(s: &State, p: &Pal) -> Option<El> {
    find::bar(s, p)
}

/// ⌘F opens Find on the chat's session, ⌘G and ⇧⌘G step through its matches, Escape closes it.
pub fn key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if s.agents.live.focused.is_none() {
        return false;
    }
    if crate::history::key(s, ev, tx) {
        return true;
    }
    if ev.key == rune::Key::Escape && s.agents.live.find.is_open() {
        return find::dismiss_key(s, ev, tx);
    }
    find::shortcut(s, ev, tx)
}

impl FindHost for State {
    fn find(&self) -> &Find {
        &self.agents.live.find
    }
    fn find_mut(&mut self) -> &mut Find {
        &mut self.agents.live.find
    }
    fn transcript(&self, session: &str) -> Option<&Transcript> {
        self.agents.live.transcript_of(session)
    }
    fn transcript_version(&self, _session: &str) -> u64 {
        self.agents.live.transcript_version
    }
    fn expanded(&self) -> &session_view::disclosure::Disclosures {
        &self.agents.live.view.expanded
    }
    fn expanded_mut(&mut self) -> &mut session_view::disclosure::Disclosures {
        &mut self.agents.live.view.expanded
    }
    fn composer_focused_mut(&mut self) -> &mut bool {
        &mut self.agents.live.composer.focused
    }
    fn session_revert(&self, session: &str) -> Option<&str> {
        crate::history::session_revert(self, session)
    }
    fn settings_open(&self) -> bool {
        self.settings_open
    }
}

/// The session's context window as OpenCode Desktop's Context plugin reads it
/// (`plugins/context/indicator.luau`): the last step that reported tokens (after the last
/// compaction, before a staged revert), all kinds summed, against its model's window when the
/// catalog gives one.
#[derive(Debug, PartialEq)]
pub struct ContextUsage {
    pub tokens: u64,
    pub limit: Option<u64>,
}

impl ContextUsage {
    pub fn percent(&self) -> Option<u32> {
        self.limit.filter(|l| *l > 0).map(|l| (self.tokens as f64 / l as f64 * 100.0).round() as u32)
    }
}

/// The chat's session's [`ContextUsage`]: zero tokens before a step has reported any, as in
/// Desktop. None without a session in the chat.
pub fn context_usage(s: &State) -> Option<ContextUsage> {
    let live = &s.agents.live;
    let session = live.focused.as_deref()?;
    let running = live.get(session).and_then(|l| l.model.clone());
    let step = live.transcript_of(session).and_then(|t| session_view::usage::last_with_usage(t, crate::history::session_revert(s, session), |_| true));
    let (tokens, model) = match step {
        // The step's own model, as its tokens filled that model's window.
        Some((step, t)) => (t.input + t.output + t.reasoning + t.cache_read + t.cache_write, step.model.as_deref().cloned().or(running)),
        None => (0, running),
    };
    let limit = model.and_then(|m| live.pickers.catalog.limits.get(&m.key()).copied());
    Some(ContextUsage { tokens, limit })
}

/// "45,213 tokens, 23% of the 200K context window", or the tokens alone without a window.
pub fn context_summary(u: &ContextUsage) -> String {
    use session_view::compaction::compact;
    match (u.percent(), u.limit) {
        (Some(pct), Some(limit)) => format!("{} tokens, {pct}% of the {} context window", grouped(u.tokens), compact(limit)),
        _ => format!("{} tokens", grouped(u.tokens)),
    }
}

/// Why the chat's session can't be compacted now; None when it can. Nothing to compact is
/// no step's tokens since the session's start or its last compaction (`context_usage`).
pub fn compact_blocked(s: &State) -> Option<&'static str> {
    let session = s.agents.live.focused.as_deref()?;
    if s.agent_running(session) {
        return Some("Compacting waits for the run to finish");
    }
    if context_usage(s).is_none_or(|u| u.tokens == 0) {
        return Some("Nothing to compact yet");
    }
    None
}

impl State {
    /// Compacts the chat's session, as Desktop's Compact session does
    /// (`apps/desktop/src/shell/commands/mod.rs` `compact`): the server summarises it to shrink
    /// its context, switching it to the composer's picked model first. The compaction shows in
    /// the timeline as it runs; a refusal shows on the chat's error line.
    pub(crate) fn compact_session(&mut self) {
        let Some(session) = self.agents.live.focused.clone() else { return };
        if let Some(why) = compact_blocked(self) {
            return self.chat_error(why.to_owned());
        }
        let (_, model) = session_view::pickers::PickerHost::picked_choice(self);
        self.compact(session, model);
    }

    /// Asks the server to compact `session` on `model` (None: the one it runs). The caller
    /// checks it isn't running: the server refuses then.
    pub(crate) fn compact(&mut self, session: String, model: Option<opencode_kit::model::ModelRef>) {
        use opencode_kit::client::Write;
        let id = opencode_kit::client::message_id();
        self.live(crate::sources::opencode_live::LiveCommand::Write(Box::new(crate::sources::opencode_live::Tracked(Write::Compact { session, id, model }))));
    }
}

/// The composer toolbar's context usage, left of the send button: Desktop's ring of the window
/// used, then the tokens and that share; its tooltip has the exact count and window. A press
/// opens the context popover (`usage.rs`) above it: Compact session, and the plan limits while
/// a provider's are read.
pub fn context_indicator(s: &State, p: &Pal) -> Option<El> {
    use session_view::compaction::compact;
    let u = context_usage(s)?;
    let words = match u.percent() {
        Some(pct) => format!("{} · {pct}%", compact(u.tokens)),
        None => compact(u.tokens),
    };
    let mut help = context_summary(&u);
    let ring = u.percent().map(|pct| session_view::composer::attachments::progress_circle(p, pct));
    let label = rune::row().gap(6.0).center_y().children(ring).child(rune::text(words).font(opencode_ui::style::UI.features("\"tnum\"")).color(p.faint));
    let open = s.usage.open;
    help.push_str(if crate::usage::available(s) { " · Compact, usage limits" } else { " · Compact" });
    let mut button = session_view::composer::ghost_with(p, "context-usage", label.a11y_hidden(), false, open)
        .px(6.0)
        .label(help.clone())
        .expanded(open)
        .on_press(|s: &mut State| s.toggle_usage());
    button = if open { button.fill(p.pressed) } else { button.help(help).help_above() };
    // The popover anchors to this key (`usage::ANCHOR`).
    Some(rune::row().key(crate::usage::ANCHOR).child(button))
}

/// 45213 → "45,213".
pub(crate) fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Escape closes the plan's list first.
pub fn escape(s: &mut State, tx: &mut Tx) -> bool {
    if s.agents.live.todo_open {
        tx.instant();
        s.agents.live.todo_open = false;
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use opencode_kit::client::Write;
    use opencode_kit::model::{Compaction, CompactionStatus, Message};
    use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

    use super::*;
    use crate::model::SessionState;
    use crate::sources::opencode_live::LiveCommand;
    use crate::sync::Command;

    /// The live session idle, its last step's tokens counted, and what it sends caught.
    fn idle() -> (State, UnboundedReceiver<Command>) {
        let mut s = crate::init();
        crate::scene_agent_live(&mut s);
        let l = &mut s.agents.live.sessions[0];
        l.state = SessionState::Idle;
        l.pending.clear();
        let (commands, rx) = unbounded_channel();
        s.link = Some(crate::sync::Link { commands, events: std::sync::mpsc::channel().1 });
        (s, rx)
    }

    fn compacted(rx: &mut UnboundedReceiver<Command>) -> Option<String> {
        std::iter::from_fn(|| rx.try_recv().ok()).find_map(|c| match c {
            Command::Live(LiveCommand::Write(w)) => match w.0 {
                Write::Compact { session, id, .. } => {
                    assert!(!id.is_empty(), "a client message id");
                    Some(session)
                }
                _ => None,
            },
            _ => None,
        })
    }

    #[test]
    fn compact_asks_the_server_for_the_chats_session() {
        let (mut s, mut rx) = idle();
        assert_eq!(compact_blocked(&s), None);
        s.compact_session();
        assert_eq!(compacted(&mut rx).as_deref(), Some("ses_2"));
    }

    #[test]
    fn compact_waits_for_the_run_and_for_something_to_compact() {
        let (mut s, mut rx) = idle();
        s.agents.live.sessions[0].state = SessionState::Running;
        assert_eq!(compact_blocked(&s), Some("Compacting waits for the run to finish"));
        s.compact_session();
        assert_eq!(compacted(&mut rx), None);
        assert_eq!(s.toasts.current().map(|t| t.title.as_str()), Some("Compacting waits for the run to finish"), "a toast says why");

        s.agents.live.sessions[0].state = SessionState::Idle;
        let done = Compaction { id: "cmp_1".into(), status: CompactionStatus::Completed, manual: true, ..Default::default() };
        s.agents.live.transcript.as_mut().unwrap().messages.push(Message::Compaction(done));
        assert_eq!(compact_blocked(&s), Some("Nothing to compact yet"), "no step since the last compaction");
    }

    #[test]
    fn slash_compact_runs_instead_of_sending() {
        let (mut s, mut rx) = idle();
        s.agents.live.composer = rune::TextEdit::new("/compact");
        session_view::composer::ComposerHost::composer_send(&mut s, &mut Tx::default());
        assert_eq!(compacted(&mut rx).as_deref(), Some("ses_2"));
        assert!(s.agents.live.composer.text.is_empty(), "the draft clears");
        let sent = std::iter::from_fn(|| rx.try_recv().ok()).any(|c| matches!(c, Command::Live(LiveCommand::Send { .. })));
        assert!(!sent, "no prompt goes");
    }
}
