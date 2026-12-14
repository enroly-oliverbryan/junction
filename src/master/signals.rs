//! What changed between two sync rounds: the changes a digest tells the master about. Pure: the
//! worker hands it the board before and after a round (`Snapshot`), from the store.
//!
//! Pull requests count only when they're mine, but for a review newly asked of me. Tickets count
//! whenever they're on the board. A side with nothing before (a first run, a new project) counts
//! nothing: everything on it would read as new.

use std::collections::HashMap;

use crate::model::{Ci, PullRequest, Review, Ticket};

/// The board as one round left it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub prs: Vec<PullRequest>,
    pub tickets: Vec<Ticket>,
}

/// One change, with the tickets it's about (for grouping the digest).
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub tickets: Vec<String>,
    pub what: What,
}

#[derive(Clone, Debug, PartialEq)]
pub enum What {
    Pr { id: String, title: String, url: String, change: PrChange },
    Ticket { key: String, summary: String, change: TicketChange },
}

#[derive(Clone, Debug, PartialEq)]
pub enum PrChange {
    Opened,
    /// CI went to failing, with the failing checks' names when known.
    CiFailing(Vec<String>),
    /// CI passes again after failing.
    CiFixed,
    Conflicts,
    ConflictsCleared,
    Merged,
    /// Gone from my open pull requests without merging.
    Closed,
    ChangesRequested,
    Approved,
    /// Someone asked me to review it (not mine).
    ReviewRequested,
    ReadyForReview,
    /// A new head commit.
    Pushed,
    /// New comments or reviews (`feedback.rs`), `count` of them by `authors`: sent to `to` (a
    /// session, as the digest names it), or to no one when no session works on it.
    Feedback { count: usize, authors: Vec<String>, to: Option<String> },
}

#[derive(Clone, Debug, PartialEq)]
pub enum TicketChange {
    Moved { from: String, to: String },
    AssignedToMe,
    Unassigned,
    Flagged,
    Unflagged,
    Appeared,
    Left,
}

/// The changes from `before` to `after`.
pub fn diff(before: &Snapshot, after: &Snapshot) -> Vec<Change> {
    let mut out = Vec::new();
    if !before.prs.is_empty() {
        prs(&before.prs, &after.prs, &mut out);
    }
    if !before.tickets.is_empty() {
        tickets(&before.tickets, &after.tickets, &mut out);
    }
    out
}

fn prs(before: &[PullRequest], after: &[PullRequest], out: &mut Vec<Change>) {
    let old: HashMap<&str, &PullRequest> = before.iter().map(|p| (p.id.as_str(), p)).collect();
    let new: HashMap<&str, &PullRequest> = after.iter().map(|p| (p.id.as_str(), p)).collect();
    let mut push = |p: &PullRequest, change: PrChange| {
        out.push(Change {
            tickets: p.ticket_keys.clone(),
            what: What::Pr { id: p.id.clone(), title: p.title.clone(), url: p.url.clone(), change },
        });
    };
    for p in after {
        let Some(was) = old.get(p.id.as_str()) else {
            if p.mine && !p.merged {
                push(p, PrChange::Opened);
            } else if p.review_requested && !p.mine {
                push(p, PrChange::ReviewRequested);
            }
            continue;
        };
        if !p.mine {
            if p.review_requested && !was.review_requested && !p.merged {
                push(p, PrChange::ReviewRequested);
            }
            continue;
        }
        if p.merged {
            if !was.merged {
                push(p, PrChange::Merged);
            }
            continue;
        }
        if !p.head.is_empty() && !was.head.is_empty() && p.head != was.head {
            push(p, PrChange::Pushed);
        }
        if p.ci == Ci::Failing && was.ci != Ci::Failing {
            push(p, PrChange::CiFailing(p.failing_checks.clone()));
        } else if p.ci == Ci::Passing && was.ci == Ci::Failing {
            push(p, PrChange::CiFixed);
        }
        match (was.conflicts, p.conflicts) {
            (false, true) => push(p, PrChange::Conflicts),
            (true, false) => push(p, PrChange::ConflictsCleared),
            _ => {}
        }
        if p.review != was.review {
            match p.review {
                Review::ChangesRequested => push(p, PrChange::ChangesRequested),
                Review::Approved => push(p, PrChange::Approved),
                _ => {}
            }
        }
        if was.draft && !p.draft {
            push(p, PrChange::ReadyForReview);
        }
    }
    // Every open pull request of mine comes back from a search, merged ones for two weeks: one
    // that's gone was closed.
    for p in before {
        if p.mine && !p.merged && !new.contains_key(p.id.as_str()) {
            push(p, PrChange::Closed);
        }
    }
}

fn tickets(before: &[Ticket], after: &[Ticket], out: &mut Vec<Change>) {
    let old: HashMap<&str, &Ticket> = before.iter().map(|t| (t.key.as_str(), t)).collect();
    let new: HashMap<&str, &Ticket> = after.iter().map(|t| (t.key.as_str(), t)).collect();
    let mut push = |t: &Ticket, change: TicketChange| {
        out.push(Change {
            tickets: vec![t.key.clone()],
            what: What::Ticket { key: t.key.clone(), summary: t.summary.clone(), change },
        });
    };
    for t in after {
        let Some(was) = old.get(t.key.as_str()) else {
            push(t, TicketChange::Appeared);
            continue;
        };
        if t.status != was.status {
            push(t, TicketChange::Moved { from: was.status.clone(), to: t.status.clone() });
        }
        match (was.mine, t.mine) {
            (false, true) => push(t, TicketChange::AssignedToMe),
            (true, false) => push(t, TicketChange::Unassigned),
            _ => {}
        }
        match (was.flagged, t.flagged) {
            (false, true) => push(t, TicketChange::Flagged),
            (true, false) => push(t, TicketChange::Unflagged),
            _ => {}
        }
    }
    for t in before {
        if !new.contains_key(t.key.as_str()) {
            push(t, TicketChange::Left);
        }
    }
}

impl Change {
    /// One line for the digest: "#12 Copy button: CI failing (unit-tests, lint)".
    pub fn line(&self) -> String {
        match &self.what {
            What::Pr { id, title, change, .. } => {
                let number = id.rsplit_once('#').map_or(id.as_str(), |(_, n)| n);
                let said = match change {
                    PrChange::Opened => "opened".to_owned(),
                    PrChange::CiFailing(checks) if checks.is_empty() => "CI failing".to_owned(),
                    PrChange::CiFailing(checks) => format!("CI failing ({})", checks.join(", ")),
                    PrChange::CiFixed => "CI passing again".to_owned(),
                    PrChange::Conflicts => "merge conflicts".to_owned(),
                    PrChange::ConflictsCleared => "conflicts resolved".to_owned(),
                    PrChange::Merged => "merged".to_owned(),
                    PrChange::Closed => "closed without merging".to_owned(),
                    PrChange::ChangesRequested => "changes requested".to_owned(),
                    PrChange::Approved => "approved".to_owned(),
                    PrChange::ReviewRequested => "review requested of you".to_owned(),
                    PrChange::ReadyForReview => "ready for review".to_owned(),
                    PrChange::Pushed => "new commits pushed".to_owned(),
                    PrChange::Feedback { count, authors, to } => {
                        let sent = match to {
                            Some(s) => format!("sent to {s}"),
                            None => "no session works on it, so it went nowhere".to_owned(),
                        };
                        format!("{count} new comment(s) or review(s) from {}, {sent}", authors.join(", "))
                    }
                };
                format!("PR #{number} {title}: {said}")
            }
            What::Ticket { key, summary, change } => {
                let said = match change {
                    TicketChange::Moved { from, to } => format!("moved {from} → {to}"),
                    TicketChange::AssignedToMe => "assigned to you".to_owned(),
                    TicketChange::Unassigned => "no longer assigned to you".to_owned(),
                    TicketChange::Flagged => "flagged".to_owned(),
                    TicketChange::Unflagged => "unflagged".to_owned(),
                    TicketChange::Appeared => "joined the board".to_owned(),
                    TicketChange::Left => "left the board".to_owned(),
                };
                format!("{key} {summary}: {said}")
            }
        }
    }

    /// A few words for the chat's one-line summary: "LUM-12 CI failing".
    pub fn short(&self) -> String {
        let subject = self.tickets.first().cloned().unwrap_or_else(|| match &self.what {
            What::Pr { id, .. } => id.rsplit_once('#').map_or(id.clone(), |(_, n)| format!("#{n}")),
            What::Ticket { key, .. } => key.clone(),
        });
        let said = match &self.what {
            What::Pr { change, .. } => match change {
                PrChange::Opened => "PR opened",
                PrChange::CiFailing(_) => "CI failing",
                PrChange::CiFixed => "CI passing",
                PrChange::Conflicts => "conflicts",
                PrChange::ConflictsCleared => "conflicts resolved",
                PrChange::Merged => "merged",
                PrChange::Closed => "PR closed",
                PrChange::ChangesRequested => "changes requested",
                PrChange::Approved => "approved",
                PrChange::ReviewRequested => "review requested",
                PrChange::ReadyForReview => "ready for review",
                PrChange::Pushed => "pushed",
                PrChange::Feedback { .. } => "review feedback",
            }
            .to_owned(),
            What::Ticket { change, .. } => match change {
                TicketChange::Moved { to, .. } => format!("to {to}"),
                TicketChange::AssignedToMe => "assigned to you".to_owned(),
                TicketChange::Unassigned => "unassigned".to_owned(),
                TicketChange::Flagged => "flagged".to_owned(),
                TicketChange::Unflagged => "unflagged".to_owned(),
                TicketChange::Appeared => "on the board".to_owned(),
                TicketChange::Left => "off the board".to_owned(),
            },
        };
        format!("{subject} {said}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::pr;

    fn ticket(key: &str, status: &str) -> Ticket {
        crate::model::ticket(key, status, "In Progress")
    }

    fn snap(prs: Vec<PullRequest>, tickets: Vec<Ticket>) -> Snapshot {
        Snapshot { prs, tickets }
    }

    fn changes(before: &Snapshot, after: &Snapshot) -> Vec<String> {
        diff(before, after).iter().map(Change::line).collect()
    }

    #[test]
    fn nothing_before_counts_nothing() {
        let after = snap(vec![pr(1, "ENROLY-1: a")], vec![ticket("ENROLY-1", "In Progress")]);
        assert!(diff(&Snapshot::default(), &after).is_empty());
    }

    #[test]
    fn same_board_counts_nothing() {
        let s = snap(vec![pr(1, "ENROLY-1: a")], vec![ticket("ENROLY-1", "In Progress")]);
        assert!(diff(&s, &s.clone()).is_empty());
    }

    #[test]
    fn ci_failing_names_its_checks_and_pending_is_ignored() {
        let before = snap(vec![pr(1, "ENROLY-1: a")], vec![]);
        let pending = snap(vec![PullRequest { ci: Ci::Pending, ..pr(1, "ENROLY-1: a") }], vec![]);
        assert!(diff(&before, &pending).is_empty());
        let failing = snap(vec![PullRequest { ci: Ci::Failing, failing_checks: vec!["CI".into()], ..pr(1, "ENROLY-1: a") }], vec![]);
        let d = diff(&pending, &failing);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].tickets, vec!["ENROLY-1".to_owned()]);
        assert_eq!(d[0].line(), "PR #1 ENROLY-1: a: CI failing (CI)");
        assert_eq!(changes(&failing, &before), vec!["PR #1 ENROLY-1: a: CI passing again"]);
    }

    #[test]
    fn merged_and_closed() {
        let before = snap(vec![pr(1, "a"), pr(2, "b")], vec![]);
        let after = snap(vec![PullRequest { merged: true, ..pr(1, "a") }], vec![]);
        assert_eq!(changes(&before, &after), vec!["PR #1 a: merged", "PR #2 b: closed without merging"]);
    }

    #[test]
    fn others_prs_count_only_a_review_asked_of_me() {
        let theirs = PullRequest { mine: false, ..pr(3, "c") };
        let before = snap(vec![pr(1, "a"), theirs.clone()], vec![]);
        let after = snap(
            vec![pr(1, "a"), PullRequest { review_requested: true, ci: Ci::Failing, ..theirs.clone() }],
            vec![],
        );
        assert_eq!(changes(&before, &after), vec!["PR #3 c: review requested of you"]);
        // Theirs leaving my list isn't news.
        assert!(diff(&before, &snap(vec![pr(1, "a")], vec![])).is_empty());
    }

    #[test]
    fn push_conflicts_review_and_ready() {
        let was = PullRequest { head: "aaa".into(), draft: true, ..pr(1, "a") };
        let now = PullRequest { head: "bbb".into(), draft: false, conflicts: true, review: Review::ChangesRequested, ..pr(1, "a") };
        assert_eq!(
            changes(&snap(vec![was], vec![]), &snap(vec![now], vec![])),
            vec!["PR #1 a: new commits pushed", "PR #1 a: merge conflicts", "PR #1 a: changes requested", "PR #1 a: ready for review"]
        );
    }

    #[test]
    fn ticket_moves_assignments_and_board() {
        let before = snap(vec![], vec![ticket("ENROLY-1", "To Do"), ticket("ENROLY-2", "To Do")]);
        let after = snap(
            vec![],
            vec![Ticket { mine: false, ..ticket("ENROLY-1", "In Progress") }, ticket("ENROLY-3", "To Do")],
        );
        let lines = changes(&before, &after);
        assert_eq!(lines.len(), 4, "{lines:?}");
        assert!(lines[0].ends_with("moved To Do → In Progress"));
        assert!(lines[1].ends_with("no longer assigned to you"));
        assert!(lines[2].starts_with("ENROLY-3") && lines[2].ends_with("joined the board"));
        assert!(lines[3].starts_with("ENROLY-2") && lines[3].ends_with("left the board"));
    }

    #[test]
    fn short_names_the_ticket() {
        let before = snap(vec![pr(1, "ENROLY-7: a")], vec![]);
        let after = snap(vec![PullRequest { merged: true, ..pr(1, "ENROLY-7: a") }], vec![]);
        assert_eq!(diff(&before, &after)[0].short(), "ENROLY-7 merged");
    }
}
