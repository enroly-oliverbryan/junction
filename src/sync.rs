//! The sync worker: one background thread with its own tokio runtime. It runs the sources on a
//! schedule or when asked, writes to the store, and reports to the UI through a channel drained
//! in `poll`.

use std::sync::mpsc;
use std::time::Duration;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::model::{CalEvent, PullRequest, Session, Ticket};
use crate::sources::github::GitHub;
use crate::sources::google::Calendar;
use crate::sources::jira::{self, Jira};
use crate::sources::t3::T3;
use crate::store::Store;

/// Atlassian allows 250 requests a window; a fetch is two or three calls.
const JIRA_EVERY: Duration = Duration::from_secs(120);
/// One GraphQL query a minute: 60 of GitHub's 5,000 points an hour.
const GITHUB_EVERY: Duration = Duration::from_secs(60);
/// T3's database is local: a cheap change check every 2 s, a full query only when it moved.
const T3_EVERY: Duration = Duration::from_secs(2);
/// Today's agenda changes rarely; the countdown ticks locally.
const CALENDAR_EVERY: Duration = Duration::from_secs(300);

pub enum Command {
    /// Refresh every source now.
    Sync,
    /// Run the browser sign-in for a source (Jira or Calendar).
    SignIn(Source),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Jira,
    GitHub,
    Calendar,
    T3,
}

impl Source {
    pub fn store_key(self) -> &'static str {
        match self {
            Source::Jira => "jira",
            Source::GitHub => "github",
            Source::Calendar => "calendar",
            Source::T3 => "t3",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Source::Jira => "Jira",
            Source::GitHub => "GitHub",
            Source::Calendar => "Calendar",
            Source::T3 => "T3",
        }
    }
}

#[derive(Debug)]
pub enum Event {
    Syncing(Source),
    Tickets { tickets: Vec<Ticket>, at: i64 },
    Prs { prs: Vec<PullRequest>, at: i64 },
    Events { events: Vec<CalEvent>, at: i64 },
    Sessions(Vec<Session>),
    Failed(Source, String),
    /// No stored session for this source.
    NeedsSignIn(Source),
    SigningIn(Source),
}

/// The UI's end of the worker.
pub struct Link {
    pub commands: UnboundedSender<Command>,
    pub events: mpsc::Receiver<Event>,
}

pub fn spawn(store: Store, wake: rune::Waker) -> Link {
    let (cmd_tx, cmd_rx) = unbounded_channel();
    let (ev_tx, ev_rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("junction-sync".into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
            let involved = involved_keys(&store.prs().unwrap_or_default());
            rt.block_on(Worker { store, out: ev_tx, wake, jira: None, github: None, calendar: None, t3: None, last_t3_error: None, involved }.run(cmd_rx));
        })
        .expect("spawn sync thread");
    Link { commands: cmd_tx, events: ev_rx }
}

/// Ticket keys named by any pull request I'm involved in: these tickets join the board even
/// when someone else is assigned.
fn involved_keys(prs: &[PullRequest]) -> Vec<String> {
    let mut keys: Vec<String> = prs.iter().flat_map(|p| p.ticket_keys.iter().cloned()).collect();
    keys.sort();
    keys.dedup();
    keys
}

struct Worker {
    store: Store,
    out: mpsc::Sender<Event>,
    wake: rune::Waker,
    jira: Option<Jira>,
    github: Option<GitHub>,
    calendar: Option<Calendar>,
    t3: Option<T3>,
    last_t3_error: Option<String>,
    involved: Vec<String>,
}

impl Worker {
    fn send(&self, e: Event) {
        let _ = self.out.send(e);
        (self.wake)();
    }

    async fn run(mut self, mut commands: UnboundedReceiver<Command>) {
        let mut jira_tick = tokio::time::interval(JIRA_EVERY);
        let mut github_tick = tokio::time::interval(GITHUB_EVERY);
        let mut calendar_tick = tokio::time::interval(CALENDAR_EVERY);
        let mut t3_tick = tokio::time::interval(T3_EVERY);
        t3_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // GitHub first: its pull requests decide which tickets Jira fetches.
        self.sync_github().await;
        github_tick.reset();
        loop {
            tokio::select! {
                _ = github_tick.tick() => self.sync_github().await,
                _ = jira_tick.tick() => self.sync_jira().await,
                _ = calendar_tick.tick() => self.sync_calendar().await,
                _ = t3_tick.tick() => self.sync_t3(),
                cmd = commands.recv() => match cmd {
                    Some(Command::Sync) => {
                        self.sync_github().await;
                        self.sync_jira().await;
                        self.sync_calendar().await;
                        github_tick.reset();
                        jira_tick.reset();
                        calendar_tick.reset();
                    }
                    Some(Command::SignIn(Source::Calendar)) => {
                        self.sign_in_calendar().await;
                        calendar_tick.reset();
                    }
                    Some(Command::SignIn(_)) => {
                        self.sign_in().await;
                        jira_tick.reset();
                    }
                    None => return, // the UI went away
                },
            }
        }
    }

    async fn sync_github(&mut self) {
        self.send(Event::Syncing(Source::GitHub));
        if self.github.is_none() {
            match GitHub::new() {
                Ok(g) => self.github = Some(g),
                Err(e) => return self.fail(Source::GitHub, e.to_string()),
            }
        }
        let result = self.github.as_ref().expect("set above").pull_requests().await;
        match result {
            Ok(prs) => {
                let at = chrono::Utc::now().timestamp();
                if let Err(e) = self.store.replace_prs(&prs, at) {
                    eprintln!("junction: store write failed: {e}");
                }
                self.involved = involved_keys(&prs);
                self.send(Event::Prs { prs, at });
            }
            Err(e) => {
                // Fetch a fresh token next time (it may have been rotated by `gh auth refresh`).
                self.github = None;
                self.fail(Source::GitHub, e.to_string());
            }
        }
    }

    /// Quiet unless something changed: no Syncing event every 2 s.
    fn sync_t3(&mut self) {
        if self.t3.is_none() {
            match T3::open() {
                Ok(t) => self.t3 = Some(t),
                Err(e) => return self.fail_once(Source::T3, e.to_string()),
            }
        }
        match self.t3.as_mut().expect("opened above").changed_sessions() {
            Ok(Some(sessions)) => {
                self.last_t3_error = None;
                self.send(Event::Sessions(sessions));
            }
            Ok(None) => {}
            Err(e) => {
                self.t3 = None;
                self.fail_once(Source::T3, e.to_string());
            }
        }
    }

    /// Reports an error only when it differs from the last one (a missing T3 would otherwise
    /// report every 2 s).
    fn fail_once(&mut self, source: Source, msg: String) {
        if self.last_t3_error.as_deref() != Some(msg.as_str()) {
            self.fail(source, msg.clone());
            self.last_t3_error = Some(msg);
        }
    }

    async fn sync_calendar(&mut self) {
        self.send(Event::Syncing(Source::Calendar));
        if self.calendar.is_none() {
            match Calendar::stored() {
                Ok(Some(c)) => self.calendar = Some(c),
                Ok(None) => return self.send(Event::NeedsSignIn(Source::Calendar)),
                Err(e) => return self.fail(Source::Calendar, e.to_string()),
            }
        }
        let result = self.calendar.as_mut().expect("set above").today().await;
        match result {
            Ok(events) => {
                let at = chrono::Utc::now().timestamp();
                if let Err(e) = self.store.replace_events(&events, at) {
                    eprintln!("junction: store write failed: {e}");
                }
                self.send(Event::Events { events, at });
            }
            Err(e) => self.fail(Source::Calendar, e.to_string()),
        }
    }

    async fn sign_in_calendar(&mut self) {
        self.send(Event::SigningIn(Source::Calendar));
        match Calendar::sign_in().await {
            Ok(c) => {
                self.calendar = Some(c);
                self.sync_calendar().await;
            }
            Err(e) => {
                self.fail(Source::Calendar, format!("sign-in: {e}"));
                self.send(Event::NeedsSignIn(Source::Calendar));
            }
        }
    }

    async fn sign_in(&mut self) {
        self.send(Event::SigningIn(Source::Jira));
        match jira::sign_in().await {
            Ok(session) => match Jira::connect(session).await {
                Ok(j) => {
                    self.jira = Some(j);
                    self.sync_jira().await;
                }
                Err(e) => self.fail(Source::Jira, e.to_string()),
            },
            Err(e) => {
                self.fail(Source::Jira, format!("sign-in: {e}"));
                self.send(Event::NeedsSignIn(Source::Jira));
            }
        }
    }

    async fn sync_jira(&mut self) {
        self.send(Event::Syncing(Source::Jira));
        if self.jira.is_none() {
            match jira::stored_session().await {
                Ok(Some(session)) => match Jira::connect(session).await {
                    Ok(j) => self.jira = Some(j),
                    Err(e) => return self.fail(Source::Jira, e.to_string()),
                },
                Ok(None) => return self.send(Event::NeedsSignIn(Source::Jira)),
                Err(e) => return self.fail(Source::Jira, e.to_string()),
            }
        }
        let result = self.jira.as_ref().expect("connected above").tickets(&self.involved).await;
        match result {
            Ok(tickets) => {
                let at = chrono::Utc::now().timestamp();
                if let Err(e) = self.store.replace_tickets(&tickets, at) {
                    eprintln!("junction: store write failed: {e}");
                }
                self.send(Event::Tickets { tickets, at });
            }
            Err(e) => {
                // Drop the session so the next sync reconnects (expired session, network change).
                self.jira = None;
                self.fail(Source::Jira, e.to_string());
            }
        }
    }

    fn fail(&self, source: Source, msg: String) {
        let _ = self.store.record_error(source.store_key(), &msg);
        self.send(Event::Failed(source, msg));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::pr;

    #[test]
    fn involved_keys_are_unique_and_sorted() {
        let prs = [pr(1, "ENROLY-2 and ENROLY-1"), pr(2, "ENROLY-1 again"), pr(3, "no key")];
        assert_eq!(involved_keys(&prs), ["ENROLY-1", "ENROLY-2"]);
    }
}
