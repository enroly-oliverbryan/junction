//! Moving my tickets in Jira as work progresses (Settings › Jira, `Settings::jira_moves`): to
//! the started status when a session starts on one (`sync::start_agent`), and to the ready status
//! when a sync first sees a pull request of mine naming it open and not a draft (`for_prs`, at the
//! end of each sync round). Only tickets assigned to me, and only forward by the board's columns:
//! a ticket at or past the target's column stays. Each pull request moves its tickets once
//! (`jira_moved_prs`), so a ticket dragged back by hand stays; the ones already ready when moving
//! is turned on count as done (`baseline`). The move itself is `jira::Reader::move_to`.

use std::collections::HashSet;

use crate::model::{Column, PullRequest, StatusColumns, Ticket, column_for, column_for_status};

/// A column's place in the board's order of progress.
fn rank(c: Column) -> usize {
    match c {
        Column::NeedsMe | Column::Todo => 0,
        Column::Doing => 1,
        Column::Waiting => 2,
        Column::Release => 3,
    }
}

/// Whether `t` moves to `target`: mine, and behind the target's column.
pub fn forward(t: &Ticket, target: &str, columns: &StatusColumns) -> bool {
    let to = column_for_status(target.trim(), "", columns);
    t.mine && !target.trim().is_empty() && rank(column_for(t, columns)) < rank(to)
}

/// A pull request of mine that's ready for review.
pub fn ready(pr: &PullRequest) -> bool {
    pr.mine && !pr.merged && !pr.draft
}

/// The ready pull requests now: what's already there when moving is turned on.
pub fn baseline(prs: &[PullRequest]) -> Vec<String> {
    prs.iter().filter(|p| ready(p)).map(|p| p.id.clone()).collect()
}

/// A round's moves for newly ready pull requests.
#[derive(Debug, Default, PartialEq)]
pub struct Plan {
    /// Tickets to move to the ready status.
    pub moves: Vec<String>,
    /// Pull requests dealt with: never again.
    pub done: Vec<String>,
}

/// The ready pull requests not dealt with yet, and their tickets that move. One naming a ticket
/// the board doesn't have yet waits for a round that has it.
pub fn for_prs(prs: &[PullRequest], moved: &HashSet<String>, tickets: &[Ticket], target: &str, columns: &StatusColumns) -> Plan {
    let mut plan = Plan::default();
    for pr in prs.iter().filter(|p| ready(p) && !moved.contains(&p.id)) {
        let found: Vec<&Ticket> = pr.ticket_keys.iter().filter_map(|k| tickets.iter().find(|t| t.key.eq_ignore_ascii_case(k))).collect();
        if found.len() < pr.ticket_keys.len() {
            continue;
        }
        for t in found.into_iter().filter(|t| forward(t, target, columns)) {
            if !plan.moves.contains(&t.key) {
                plan.moves.push(t.key.clone());
            }
        }
        plan.done.push(pr.id.clone());
    }
    plan
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::pr;

    fn ticket(key: &str, status: &str, mine: bool) -> Ticket {
        Ticket { key: key.into(), status: status.into(), status_category: "In Progress".into(), mine, ..Ticket::default() }
    }

    #[test]
    fn only_mine_and_only_forward() {
        let cols = StatusColumns::new();
        assert!(forward(&ticket("LUM-1", "To Do", true), "In Progress", &cols));
        assert!(forward(&ticket("LUM-1", "In Progress", true), "Code Review", &cols));
        assert!(!forward(&ticket("LUM-1", "Code Review", true), "In Progress", &cols), "never back");
        assert!(!forward(&ticket("LUM-1", "In Progress", true), "In Progress", &cols), "already there");
        assert!(!forward(&ticket("LUM-1", "Awaiting Release", true), "Code Review", &cols));
        assert!(!forward(&ticket("LUM-1", "To Do", false), "In Progress", &cols), "someone else's");
        let mine = StatusColumns::from([("peer review".to_owned(), Column::Waiting)]);
        assert!(forward(&ticket("LUM-1", "In Progress", true), "Peer Review", &mine), "the user's own columns");
    }

    #[test]
    fn ready_prs_move_their_tickets_once_and_drafts_wait() {
        let cols = StatusColumns::new();
        let a = PullRequest { ticket_keys: vec!["LUM-1".into()], ..pr(1, "LUM-1: a") };
        let draft = PullRequest { draft: true, ticket_keys: vec!["LUM-2".into()], ..pr(2, "LUM-2: b") };
        let unknown = PullRequest { ticket_keys: vec!["LUM-3".into()], ..pr(3, "LUM-3: c") };
        let theirs = PullRequest { mine: false, ticket_keys: vec!["LUM-4".into()], ..pr(4, "LUM-4: d") };
        let both = PullRequest { ticket_keys: vec!["LUM-1".into(), "LUM-5".into()], ..pr(5, "LUM-1|5: e") };
        let tickets = vec![ticket("LUM-1", "In Progress", true), ticket("LUM-2", "In Progress", true), ticket("LUM-4", "In Progress", true), ticket("LUM-5", "Code Review", true)];
        let prs = vec![a.clone(), draft.clone(), unknown, theirs, both];
        let plan = for_prs(&prs, &HashSet::new(), &tickets, "Code Review", &cols);
        assert_eq!(plan.moves, ["LUM-1"], "LUM-5 is there already; drafts and others' wait");
        assert_eq!(plan.done, [a.id.clone(), prs[4].id.clone()], "the unknown ticket's waits for a round that has it");
        let again = for_prs(&prs, &plan.done.iter().cloned().collect(), &tickets, "Code Review", &cols);
        assert!(again.moves.is_empty());
        assert_eq!(baseline(&prs), [prs[0].id.clone(), prs[2].id.clone(), prs[4].id.clone()]);
    }
}
