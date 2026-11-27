//! The sync worker: one background thread with its own tokio runtime. It runs the sources on a
//! schedule or when asked, writes to the store, and reports to the UI through a channel drained
//! in `poll`.

use std::sync::mpsc;
use std::time::Duration;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::model::{PullRequest, Ticket};
use crate::sources::github::GitHub;
use crate::sources::jira::{self, Jira};
use crate::store::Store;

/// Atlassian allows 250 requests a window; a fetch is two or three calls.
const JIRA_EVERY: Duration = Duration::from_secs(120);
/// One GraphQL query a minute: 60 of GitHub's 5,000 points an hour.
const GITHUB_EVERY: Duration = Duration::from_secs(60);

pub enum Command {
    /// Refresh every source now.
    Sync,
    /// Run the browser sign-in for Jira.
    SignIn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Jira,
    GitHub,
}

impl Source {
    pub fn store_key(self) -> &'static str {
        match self {
            Source::Jira => "jira",
            Source::GitHub => "github",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Source::Jira => "Jira",
            Source::GitHub => "GitHub",
        }
    }
}

#[derive(Debug)]
pub enum Event {
    Syncing(Source),
    Tickets { tickets: Vec<Ticket>, at: i64 },
    Prs { prs: Vec<PullRequest>, at: i64 },
    Failed(Source, String),
    /// Jira has no stored session.
    NeedsSignIn,
    SigningIn,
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
            rt.block_on(Worker { store, out: ev_tx, wake, jira: None, github: None, involved }.run(cmd_rx));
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
        // GitHub first: its pull requests decide which tickets Jira fetches.
        self.sync_github().await;
        github_tick.reset();
        loop {
            tokio::select! {
                _ = github_tick.tick() => self.sync_github().await,
                _ = jira_tick.tick() => self.sync_jira().await,
                cmd = commands.recv() => match cmd {
                    Some(Command::Sync) => {
                        self.sync_github().await;
                        self.sync_jira().await;
                        github_tick.reset();
                        jira_tick.reset();
                    }
                    Some(Command::SignIn) => {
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

    async fn sign_in(&mut self) {
        self.send(Event::SigningIn);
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
                self.send(Event::NeedsSignIn);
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
                Ok(None) => return self.send(Event::NeedsSignIn),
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
