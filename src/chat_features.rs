//! OpenCode Desktop's session features in the chat, from opencode-rune's feature crates, with
//! `State` as their host: the agent's plan as a pill over the composer
//! (`opencode-feature-timeline-extras::todos`), the session's context usage in the composer's
//! toolbar (Desktop's Context plugin, read through session-view's `usage`) and Find in the
//! transcript (`opencode-feature-find`, ⌘F, ⌘G and ⇧⌘G, its bar under the chat's header).

use opencode_feature_find::{self as find, Find, FindHost};
use opencode_feature_timeline_extras::todos::{self, Ticks, TodosHost};
use opencode_kit::model::Transcript;
use rune::{El, KeyEvent, Tx, el};
use session_view::palette::Pal;

use crate::State;

impl TodosHost for State {
    fn is_session_running(&self, id: &str) -> bool {
        self.agent_running(id)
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

/// The pills over the composer: the plan's, while the agent works through one.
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
        .on_background_press_tx(|s: &mut State, tx: &mut Tx| {
            tx.instant();
            s.agents.live.todo_open = false;
        });
    vec![dismiss, panel]
}

/// The features' frame work: the plan's finishing ticks, Find's index and matches.
pub fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let ticked = todos::sync(s, now, tx);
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
        Some((step, t)) => (t.input + t.output + t.reasoning + t.cache_read + t.cache_write, step.model.clone().or(running)),
        None => (0, running),
    };
    let limit = model.and_then(|m| live.pickers.limits.get(&m.key()).copied());
    Some(ContextUsage { tokens, limit })
}

/// The composer toolbar's context usage, left of the send button: Desktop's ring of the window
/// used, then the tokens and that share; its tooltip has the exact count and window. A press
/// opens the plan limits' popover (`usage.rs`) above it, while a provider's limits are read.
pub fn context_indicator(s: &State, p: &Pal) -> Option<El> {
    use session_view::compaction::compact;
    let u = context_usage(s)?;
    let (words, mut help) = match (u.percent(), u.limit) {
        (Some(pct), Some(limit)) => (
            format!("{} · {pct}%", compact(u.tokens)),
            format!("{} tokens, {pct}% of the {} context window", grouped(u.tokens), compact(limit)),
        ),
        _ => (compact(u.tokens), format!("{} tokens", grouped(u.tokens))),
    };
    let ring = u.percent().map(|pct| session_view::composer::attachments::progress_circle(p, pct));
    let label = rune::row().gap(6.0).center_y().children(ring).child(rune::text(words).font(opencode_ui::style::UI.features("\"tnum\"")).color(p.faint));
    if !crate::usage::available(s) {
        return Some(rune::row().key("context-usage").role("status").label(help.clone()).help(help).h(28.0).px(6.0).center_y().child(label.a11y_hidden()));
    }
    let open = s.usage.open;
    help.push_str(" · Usage limits");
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
fn grouped(n: u64) -> String {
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
