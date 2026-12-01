//! OpenCode Desktop's session features in the chat, from opencode-rune's feature crates, with
//! `State` as their host: the agent's plan as a pill over the composer
//! (`opencode-feature-timeline-extras::todos`) and Find in the transcript (`opencode-feature-find`,
//! ⌘F, ⌘G and ⇧⌘G, its bar under the chat's header).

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
        self.agents.live.transcript.as_ref().filter(|t| t.session == id)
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
        self.agents.live.transcript.as_ref().filter(|t| t.session == session)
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

/// Escape closes the plan's list first.
pub fn escape(s: &mut State, tx: &mut Tx) -> bool {
    if s.agents.live.todo_open {
        tx.instant();
        s.agents.live.todo_open = false;
        return true;
    }
    false
}
