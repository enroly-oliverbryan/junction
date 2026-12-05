//! A digest: what one sync round changed on the board and what the sessions did since the last,
//! as the master reads it (`text`) and as its chat shows it (`description`). Pure: `mod.rs`
//! collects the events and hands over the board as `State` has it. Also the queue of built
//! digests waiting to be delivered (`Outbox`), each under the message id it goes as, so a retry
//! never delivers one twice.

use std::collections::VecDeque;

use super::signals::Change;
use crate::model::{Ci, PullRequest, Review, Ticket};

/// What a session did between two rounds.
#[derive(Clone, Debug, PartialEq)]
pub enum Happened {
    Finished,
    Failed,
    Question,
    Permission,
    /// Commit messages suggested, oldest first.
    Commits(Vec<String>),
    /// A pull request suggested, by title.
    Pr(String),
    /// A message to the master (`tell_master`). Each one is kept.
    Said(String),
}

impl Happened {
    /// Events of the same kind for one session in one round are one event.
    fn same_kind(&self, other: &Happened) -> bool {
        std::mem::discriminant(self) == std::mem::discriminant(other)
    }

    fn said(&self) -> String {
        match self {
            Happened::Finished => "finished its run".into(),
            Happened::Failed => "run failed".into(),
            Happened::Question => "asked a question".into(),
            Happened::Permission => "asked for permission".into(),
            Happened::Commits(m) if m.len() == 1 => format!("suggested commit \"{}\"", m[0]),
            Happened::Commits(m) => format!("suggested {} commits: {}", m.len(), m.iter().map(|m| format!("\"{m}\"")).collect::<Vec<_>>().join(", ")),
            Happened::Pr(title) => format!("suggested PR \"{title}\""),
            Happened::Said(m) => format!("says: {m}"),
        }
    }

    fn short(&self) -> &'static str {
        match self {
            Happened::Finished => "session finished",
            Happened::Failed => "session failed",
            Happened::Question => "asked a question",
            Happened::Permission => "asked permission",
            Happened::Commits(_) => "commit suggested",
            Happened::Pr(_) => "PR suggested",
            Happened::Said(_) => "sent you a message",
        }
    }
}

/// One session event, collected between rounds.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionEvent {
    pub session: String,
    /// Its ticket's key; None for a standalone session.
    pub ticket: Option<String>,
    pub title: String,
    pub what: Happened,
}

impl SessionEvent {
    /// One line for the digest: `session ses_1 "Copy button" suggested commit "add copy"`.
    pub fn line(&self) -> String {
        format!("session {} \"{}\" {}", self.session, self.title, self.what.said())
    }

    /// A few words for the chat's line: "LUM-12 session finished", or the session's title.
    pub fn short(&self) -> String {
        let subject = self.ticket.clone().unwrap_or_else(|| format!("\"{}\"", clip(&self.title, 24)));
        format!("{subject} {}", self.what.short())
    }
}

/// Adds `e` to the round's events: one per session per kind (a later one takes the earlier's
/// place; commit messages add up), except messages to the master, each kept.
pub fn collect(events: &mut Vec<SessionEvent>, e: SessionEvent) {
    if matches!(e.what, Happened::Said(_)) {
        return events.push(e);
    }
    match events.iter_mut().find(|x| x.session == e.session && x.what.same_kind(&e.what)) {
        Some(x) => {
            x.title = e.title;
            match (&mut x.what, e.what) {
                (Happened::Commits(had), Happened::Commits(new)) => {
                    for m in new {
                        if !had.contains(&m) {
                            had.push(m);
                        }
                    }
                }
                (what, new) => *what = new,
            }
        }
        None => events.push(e),
    }
}

/// A session of the board's, for the digest's context lines.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionLine {
    pub id: String,
    pub ticket: Option<String>,
    pub title: String,
    /// Its live state, as the board labels it ("Running", "Idle").
    pub state: String,
    pub directory: String,
}

/// The board as the UI has it, for context.
pub struct Context<'a> {
    pub tickets: &'a [Ticket],
    pub prs: &'a [PullRequest],
    pub sessions: &'a [SessionLine],
    /// When the round finished, as the header says it ("14:05").
    pub time: &'a str,
}

/// A built digest, under the message id it's delivered as.
#[derive(Clone, Debug, PartialEq)]
pub struct Digest {
    pub id: String,
    pub text: String,
    pub description: String,
}

/// The chat's line stays about this long.
const DESCRIPTION_MAX: usize = 90;

/// The digest of `changes` and `events`, `id` its message id. None when there's nothing to say.
pub fn build(id: String, changes: &[Change], events: &[SessionEvent], away: bool, cx: &Context) -> Option<Digest> {
    if changes.is_empty() && events.is_empty() {
        return None;
    }
    // Ticket keys in the order they first come up; changes and events filed under their first.
    let mut keys: Vec<&str> = Vec::new();
    let firsts = changes.iter().filter_map(|c| c.tickets.first()).chain(events.iter().filter_map(|e| e.ticket.as_ref()));
    for k in firsts {
        if !keys.contains(&k.as_str()) {
            keys.push(k);
        }
    }
    let mut text = if away { "# While you were away (since Junction last ran)\n".to_owned() } else { format!("# Sync round at {}\n", cx.time) };
    for key in &keys {
        let ticket = cx.tickets.iter().find(|t| t.key == *key);
        let summary = ticket.map(|t| t.summary.clone()).or_else(|| {
            changes.iter().find_map(|c| match &c.what {
                super::signals::What::Ticket { key: k, summary, .. } if k == key => Some(summary.clone()),
                _ => None,
            })
        });
        text.push_str(&format!("\n## {key}"));
        if let Some(s) = summary.filter(|s| !s.is_empty()) {
            text.push_str(&format!(" {s}"));
        }
        match ticket {
            Some(t) => text.push_str(&format!(" ({})\n", t.status)),
            None => text.push_str(" (not on the board)\n"),
        }
        for c in changes.iter().filter(|c| c.tickets.first().map(String::as_str) == Some(*key)) {
            text.push_str(&format!("- {}\n", c.line()));
        }
        for e in events.iter().filter(|e| e.ticket.as_deref() == Some(*key)) {
            text.push_str(&format!("- {}\n", e.line()));
        }
        for s in cx.sessions.iter().filter(|s| s.ticket.as_deref() == Some(*key)) {
            text.push_str(&format!("  {}\n", session_line(s)));
        }
        for p in cx.prs.iter().filter(|p| p.ticket_keys.iter().any(|k| k == key)) {
            text.push_str(&format!("  {}\n", pr_line(p)));
        }
    }
    let other_changes: Vec<&Change> = changes.iter().filter(|c| c.tickets.is_empty()).collect();
    let other_events: Vec<&SessionEvent> = events.iter().filter(|e| e.ticket.is_none()).collect();
    if !other_changes.is_empty() || !other_events.is_empty() {
        text.push_str("\n## Other\n");
        for c in other_changes {
            text.push_str(&format!("- {}\n", c.line()));
        }
        for e in &other_events {
            text.push_str(&format!("- {}\n", e.line()));
        }
        let mut shown: Vec<&str> = Vec::new();
        for e in other_events {
            if shown.contains(&e.session.as_str()) {
                continue;
            }
            shown.push(&e.session);
            if let Some(s) = cx.sessions.iter().find(|s| s.id == e.session) {
                text.push_str(&format!("  {}\n", session_line(s)));
            }
        }
    }
    let shorts: Vec<String> = changes.iter().map(Change::short).chain(events.iter().map(SessionEvent::short)).collect();
    Some(Digest { id, text, description: describe(&shorts, away) })
}

/// "While you were away: LUM-12 CI failing, LUM-9 merged, and 2 more", within
/// `DESCRIPTION_MAX`: two items, else one, else the one clipped.
fn describe(shorts: &[String], away: bool) -> String {
    let prefix = if away { "While you were away: " } else { "" };
    let line = |n: usize| {
        let n = n.min(shorts.len());
        let mut s = format!("{prefix}{}", shorts[..n].join(", "));
        if shorts.len() > n {
            s.push_str(&format!(", and {} more", shorts.len() - n));
        }
        s
    };
    let two = line(2);
    if two.chars().count() <= DESCRIPTION_MAX {
        return two;
    }
    let one = line(1);
    if one.chars().count() <= DESCRIPTION_MAX {
        return one;
    }
    clip(&one, DESCRIPTION_MAX)
}

/// `s` cut to `max` characters, an ellipsis ending it when cut.
pub(crate) fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn session_line(s: &SessionLine) -> String {
    format!("session {} \"{}\" {} in {}", s.id, s.title, s.state.to_lowercase(), s.directory)
}

fn pr_line(p: &PullRequest) -> String {
    let ci = match p.ci {
        Ci::Passing => "passing",
        Ci::Failing => "failing",
        Ci::Pending => "pending",
        Ci::None => "none",
    };
    let review = match p.review {
        Review::Approved => "approved",
        Review::ChangesRequested => "changes requested",
        Review::Required => "required",
        Review::None => "none",
    };
    let mut s = format!("PR #{} {}: CI {ci}, review {review}", p.number, p.title);
    if p.conflicts {
        s.push_str(", conflicts");
    }
    if p.draft {
        s.push_str(", draft");
    }
    if p.merged {
        s.push_str(", merged");
    }
    if !p.mine {
        s.push_str(&format!(", by {}", p.author));
    }
    s
}

/// Digests waiting to be delivered, oldest first: the front goes, and stays until it's
/// confirmed, so a failed one is tried again under the same id.
#[derive(Debug, Default)]
pub struct Outbox {
    queue: VecDeque<Digest>,
    /// The id of the one on its way.
    sending: Option<String>,
}

/// Digests kept waiting at most; older ones go.
pub const OUTBOX_MAX: usize = 20;

impl Outbox {
    /// Queues `d`; returns the oldest waiting one when the queue was full and it went.
    pub fn push(&mut self, d: Digest) -> Option<Digest> {
        self.queue.push_back(d);
        if self.queue.len() <= OUTBOX_MAX {
            return None;
        }
        // The one on its way stays: its answer is still coming.
        let at = usize::from(self.sending.as_ref().is_some_and(|id| self.queue.front().is_some_and(|f| f.id == *id)));
        self.queue.remove(at)
    }

    /// The next to send, unless one is on its way already: marked as on its way.
    pub fn next(&mut self) -> Option<&Digest> {
        if self.sending.is_some() {
            return None;
        }
        let d = self.queue.front()?;
        self.sending = Some(d.id.clone());
        Some(d)
    }

    /// The answer for `id`: delivered, it leaves the queue and is returned; failed, it stays
    /// for the next try.
    pub fn answered(&mut self, id: &str, ok: bool) -> Option<Digest> {
        if self.sending.as_deref() != Some(id) {
            return None;
        }
        self.sending = None;
        if !ok {
            return None;
        }
        let at = self.queue.iter().position(|d| d.id == id)?;
        self.queue.remove(at)
    }

    /// The id of the one on its way, if any.
    pub fn sending(&self) -> Option<String> {
        self.sending.clone()
    }

    pub fn clear(&mut self) {
        self.queue.clear();
        self.sending = None;
    }

    pub fn len(&self) -> usize {
        self.queue.len()
    }

    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::master::signals::{PrChange, TicketChange, What};
    use crate::model::{pr, ticket};

    fn ev(session: &str, ticket: Option<&str>, what: Happened) -> SessionEvent {
        SessionEvent { session: session.into(), ticket: ticket.map(str::to_owned), title: format!("{session} title"), what }
    }

    fn ci_failing(key: &str, number: u64) -> Change {
        let p = PullRequest { ticket_keys: vec![key.into()], ..pr(number, &format!("{key}: work")) };
        Change { tickets: vec![key.into()], what: What::Pr { id: p.id, title: p.title, url: p.url, change: PrChange::CiFailing(vec!["unit-tests".into()]) } }
    }

    fn moved(key: &str) -> Change {
        Change { tickets: vec![key.into()], what: What::Ticket { key: key.into(), summary: "Copy button".into(), change: TicketChange::Moved { from: "To Do".into(), to: "In Progress".into() } } }
    }

    #[test]
    fn collecting_keeps_one_per_session_and_kind() {
        let mut v = Vec::new();
        collect(&mut v, ev("ses_1", Some("LUM-1"), Happened::Finished));
        collect(&mut v, ev("ses_1", Some("LUM-1"), Happened::Finished));
        collect(&mut v, ev("ses_1", Some("LUM-1"), Happened::Question));
        collect(&mut v, ev("ses_2", None, Happened::Finished));
        collect(&mut v, ev("ses_1", Some("LUM-1"), Happened::Commits(vec!["a".into()])));
        collect(&mut v, ev("ses_1", Some("LUM-1"), Happened::Commits(vec!["b".into(), "a".into()])));
        collect(&mut v, ev("ses_1", Some("LUM-1"), Happened::Pr("one".into())));
        collect(&mut v, ev("ses_1", Some("LUM-1"), Happened::Pr("two".into())));
        let whats: Vec<&Happened> = v.iter().map(|e| &e.what).collect();
        assert_eq!(
            whats,
            [&Happened::Finished, &Happened::Question, &Happened::Finished, &Happened::Commits(vec!["a".into(), "b".into()]), &Happened::Pr("two".into())]
        );
        assert_eq!(v[3].line(), "session ses_1 \"ses_1 title\" suggested 2 commits: \"a\", \"b\"");
    }

    #[test]
    fn every_message_to_the_master_is_kept() {
        let mut v = Vec::new();
        collect(&mut v, ev("ses_1", Some("LUM-1"), Happened::Said("Blocked on the API".into())));
        collect(&mut v, ev("ses_1", Some("LUM-1"), Happened::Said("Unblocked".into())));
        collect(&mut v, ev("ses_1", Some("LUM-1"), Happened::Said("Unblocked".into())));
        assert_eq!(v.len(), 3);
        assert_eq!(v[0].line(), "session ses_1 \"ses_1 title\" says: Blocked on the API");
        assert_eq!(v[0].short(), "LUM-1 sent you a message");
    }

    #[test]
    fn grouped_by_ticket_with_context_and_the_rest_under_other() {
        let tickets = vec![ticket("LUM-1", "In Progress", "In Progress")];
        let prs = vec![PullRequest { ticket_keys: vec!["LUM-1".into()], ci: Ci::Failing, ..pr(7, "LUM-1: work") }, PullRequest { ticket_keys: vec![], ..pr(9, "chore") }];
        let sessions = vec![
            SessionLine { id: "ses_1".into(), ticket: Some("LUM-1".into()), title: "LUM-1: work".into(), state: "Running".into(), directory: "/w/lum-1".into() },
            SessionLine { id: "ses_2".into(), ticket: None, title: "Tidy".into(), state: "Idle".into(), directory: "/w/app".into() },
        ];
        let cx = Context { tickets: &tickets, prs: &prs, sessions: &sessions, time: "14:05" };
        let closed = {
            let p = PullRequest { ticket_keys: vec![], ..pr(9, "chore") };
            Change { tickets: vec![], what: What::Pr { id: p.id, title: p.title, url: p.url, change: PrChange::Merged } }
        };
        let changes = vec![ci_failing("LUM-1", 7), closed, moved("LUM-2")];
        let events = vec![ev("ses_1", Some("LUM-1"), Happened::Question), ev("ses_2", None, Happened::Finished)];
        let d = build("msg_1".into(), &changes, &events, false, &cx).unwrap();
        assert_eq!(d.id, "msg_1");
        let want = "# Sync round at 14:05

## LUM-1 Summary for LUM-1 (In Progress)
- PR #7 LUM-1: work: CI failing (unit-tests)
- session ses_1 \"ses_1 title\" asked a question
  session ses_1 \"LUM-1: work\" running in /w/lum-1
  PR #7 LUM-1: work: CI failing, review required

## LUM-2 Copy button (not on the board)
- LUM-2 Copy button: moved To Do → In Progress

## Other
- PR #9 chore: merged
- session ses_2 \"ses_2 title\" finished its run
  session ses_2 \"Tidy\" idle in /w/app
";
        assert_eq!(d.text, want);
        assert_eq!(d.description, "LUM-1 CI failing, #9 merged, and 3 more");
    }

    #[test]
    fn away_says_so_and_the_line_stays_short() {
        let cx = Context { tickets: &[], prs: &[], sessions: &[], time: "09:00" };
        let d = build("msg_2".into(), &[ci_failing("LUM-12", 1)], &[ev("ses_1", Some("LUM-12"), Happened::Finished)], true, &cx).unwrap();
        assert!(d.text.starts_with("# While you were away (since Junction last ran)\n"));
        assert_eq!(d.description, "While you were away: LUM-12 CI failing, LUM-12 session finished");
        let long = SessionEvent { title: "A standalone session with a very long title indeed".into(), ..ev("ses_9", None, Happened::Pr("x".into())) };
        let d = build("msg_3".into(), &[], &[long.clone(), long.clone(), ev("ses_8", None, Happened::Failed)], true, &cx).unwrap();
        assert!(d.description.chars().count() <= DESCRIPTION_MAX, "{}", d.description);
        assert_eq!(d.description, "While you were away: \"A standalone session wi…\" PR suggested, and 2 more");
        assert!(build("msg_4".into(), &[], &[], true, &cx).is_none(), "nothing to say");
    }

    #[test]
    fn the_outbox_retries_under_the_same_id_and_caps() {
        let d = |n: usize| Digest { id: format!("msg_{n}"), text: String::new(), description: String::new() };
        let mut o = Outbox::default();
        o.push(d(1));
        o.push(d(2));
        assert_eq!(o.next().map(|x| x.id.clone()).as_deref(), Some("msg_1"));
        assert!(o.next().is_none(), "one at a time");
        assert!(o.answered("msg_1", false).is_none());
        assert_eq!(o.next().map(|x| x.id.clone()).as_deref(), Some("msg_1"), "tried again as itself");
        assert!(o.answered("msg_2", true).is_none(), "not the one on its way");
        assert_eq!(o.answered("msg_1", true).map(|x| x.id), Some("msg_1".into()));
        assert_eq!(o.next().map(|x| x.id.clone()).as_deref(), Some("msg_2"));
        for n in 3..=OUTBOX_MAX + 2 {
            o.push(d(n));
        }
        assert_eq!(o.len(), OUTBOX_MAX);
        // msg_2, on its way, stayed; msg_3 went.
        assert_eq!(o.answered("msg_2", true).map(|x| x.id), Some("msg_2".into()));
        assert_eq!(o.next().map(|x| x.id.clone()).as_deref(), Some("msg_4"));
    }
}
