//! OpenCode Desktop's session features in the chat, from opencode-rune's feature crates, with
//! `State` as their host: the agent's plan as a pill over the composer
//! (`opencode-feature-timeline-extras::todos`).

use opencode_feature_timeline_extras::todos::{self, Ticks, TodosHost};
use opencode_kit::model::Transcript;
use rune::{El, Tx, el};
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
    fn session_revert(&self, _id: &str) -> Option<&str> {
        None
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

/// The features' frame work: the plan's finishing ticks.
pub fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    todos::sync(s, now, tx)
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
