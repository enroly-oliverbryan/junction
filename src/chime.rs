//! "Ba dink!" (`Sound::NeedsMe`) when a pull request gives a ticket something new in Needs me:
//! a review requested, CI failing, changes requested, conflicts. Sessions waiting on me or
//! finishing play their own sounds as it happens (`agent_live`'s notices), so they aren't here.
//!
//! Each poll takes the Needs me column's pull request needs as ids and chimes for one that wasn't
//! there the poll before. The first look after launch only takes stock.

use std::collections::HashSet;

use crate::State;
use crate::model::{Column, Need, board};
use crate::sounds::Sound;

/// What Needs me held at the last poll. None until the first look.
#[derive(Default)]
pub struct Chime(Option<HashSet<String>>);

impl Chime {
    /// Takes in what Needs me holds now and says whether something new appeared.
    fn observe(&mut self, needs: HashSet<String>) -> bool {
        let new = self.0.as_ref().is_some_and(|before| needs.iter().any(|id| !before.contains(id)));
        self.0 = Some(needs);
        new
    }
}

/// Chimes when a pull request newly needs me. Runs every poll.
pub fn poll(s: &mut State) {
    let sessions = s.board_sessions();
    let columns = board(&s.tickets, &s.prs, &sessions, s.settings.show_others, &s.settings.columns);
    let needs = columns
        .iter()
        .filter(|(c, _)| *c == Column::NeedsMe)
        .flat_map(|(_, cards)| cards.iter().flat_map(|c| c.needs.iter()))
        .filter_map(|n| match n {
            Need::Pr(pr, reason) => Some(format!("{}:{reason:?}", pr.id)),
            Need::Session(_) => None,
        })
        .collect();
    if s.chime.observe(needs) {
        s.sound(Sound::NeedsMe);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(ids: &[&str]) -> HashSet<String> {
        ids.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn chimes_for_new_needs_only() {
        let mut c = Chime::default();
        assert!(!c.observe(set(&["1:CiFailing"])), "the first look takes stock");
        assert!(!c.observe(set(&["1:CiFailing"])), "still there");
        assert!(c.observe(set(&["1:CiFailing", "2:ReviewRequested"])));
        assert!(!c.observe(set(&["2:ReviewRequested"])), "one going isn't new");
        assert!(c.observe(set(&["1:CiFailing", "2:ReviewRequested"])), "back again is");
    }
}
