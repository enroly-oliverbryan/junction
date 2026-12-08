//! Emoji reactions agents put on my prompts (`react_tool`), as in a chat: kept by message id
//! (the store's `message_reactions`, loaded at launch and added to by `LiveEvent::Reacted`) and
//! drawn as pills overlapping the bottom corner of the prompt's bubble, as Slack and iMessage
//! do, through session-view's `user_status`. Each pops in as it arrives. Settings › Chat's "Let agents react to my messages" (`Settings::reactions`)
//! hides them too.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use rune::{El, Spring, SpringPair, TextStyle, Transition, row, text};
use session_view::palette::Pal;

use crate::State;

/// The emoji: 14 pt on a 20 pt line, the row session-view keeps under a prompt.
const EMOJI: TextStyle = TextStyle::new(14.0, 400.0).lh(20.0);

/// The reactions, by message id, each message's in the order they came.
#[derive(Default)]
pub struct Reactions {
    by_message: HashMap<String, Vec<String>>,
}

impl Reactions {
    pub fn loaded(list: Vec<(String, Vec<String>)>) -> Reactions {
        Reactions { by_message: list.into_iter().collect() }
    }

    /// A message's reactions now, as the store has them.
    pub fn set(&mut self, message: String, emoji: Vec<String>) {
        self.by_message.insert(message, emoji);
    }

    pub fn on(&self, message: &str) -> &[String] {
        self.by_message.get(message).map_or(&[], Vec::as_slice)
    }
}

/// The reactions under prompt `id`, or None.
pub fn view(s: &State, p: &Pal, id: &str) -> Option<El> {
    let on = shown(s, id);
    if on.is_empty() {
        return None;
    }
    let pop = Transition::asymmetric(Transition::scale(0.4).combined(Transition::opacity()).allow_small_scale(), Transition::none())
        .springs(SpringPair::new(Spring::new(0.4, 0.45), Spring::NONE));
    let pills = on.iter().map(|e| {
        row()
            .key(format!("reaction-{e}"))
            .h(PILL_H)
            .px(7.0)
            .items_center()
            .corners([12.0; 4])
            .fill(p.layer3)
            // A ring in the timeline's ground cuts the pill out of the bubble it overlaps.
            .border(2.0, p.bg_base)
            .child(text(e.clone()).font(EMOJI))
            .role("img")
            .label(format!("Agent reacted {e}"))
            .transition(pop.clone())
    });
    // session-view puts the status row `STATUS_GAP` under the bubble; shifted up (paint only,
    // layout keeps its place), the pills straddle the bubble's bottom edge, in from its corner.
    Some(row().key(format!("reactions-{id}")).gap(2.0).offset(-CORNER_INSET, -(STATUS_GAP + OVERLAP)).children(pills))
}

/// How far under the bubble session-view puts `user_status`'s row (`user_bubble`'s `mt`).
const STATUS_GAP: f32 = 8.0;
/// How far a pill reaches up over the bubble: under its 8 pt padding, so it never covers words.
const OVERLAP: f32 = 7.0;
/// A pill's height, its ring included.
const PILL_H: f32 = 24.0;
/// How far in from the bubble's trailing corner the pills sit.
const CORNER_INSET: f32 = 10.0;

/// Changes whenever what `view` draws for `id` does: the row's memo key.
pub fn version(s: &State, id: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    shown(s, id).hash(&mut h);
    h.finish()
}

fn shown<'a>(s: &'a State, id: &str) -> &'a [String] {
    if s.settings.reactions { s.agents.reactions.on(id) } else { &[] }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reactions_show_while_on() {
        let mut s = crate::tests::agent_state();
        s.agents.reactions.set("msg_1".into(), vec!["🔭".into(), "🧠".into()]);
        assert_eq!(shown(&s, "msg_1"), ["🔭", "🧠"]);
        assert!(shown(&s, "msg_2").is_empty());
        let before = version(&s, "msg_1");
        s.agents.reactions.set("msg_1".into(), vec!["🔭".into(), "🧠".into(), "🎉".into()]);
        assert_ne!(version(&s, "msg_1"), before, "a new one redraws the row");
        s.settings.reactions = false;
        assert!(shown(&s, "msg_1").is_empty(), "off hides them");
    }
}
