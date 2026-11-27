//! The sync worker: one background thread with its own tokio runtime. It runs the sources on a
//! schedule or when asked, writes to the store, and reports to the UI through a channel drained
//! in `poll`.

use std::sync::mpsc;
use std::time::Duration;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::model::Ticket;
use crate::sources::jira::{self, Jira};
use crate::store::Store;

/// Atlassian allows 250 requests a window; a fetch is two or three calls.
const JIRA_EVERY: Duration = Duration::from_secs(120);

pub enum Command {
    /// Refresh every source now.
    Sync,
    /// Run the browser sign-in for Jira.
    SignIn,
}

#[derive(Debug)]
pub enum Event {
    Syncing,
    Tickets { tickets: Vec<Ticket>, at: i64 },
    Failed(String),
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
            rt.block_on(Worker { store, out: ev_tx, wake, jira: None }.run(cmd_rx));
        })
        .expect("spawn sync thread");
    Link { commands: cmd_tx, events: ev_rx }
}

struct Worker {
    store: Store,
    out: mpsc::Sender<Event>,
    wake: rune::Waker,
    jira: Option<Jira>,
}

impl Worker {
    fn send(&self, e: Event) {
        let _ = self.out.send(e);
        (self.wake)();
    }

    async fn run(mut self, mut commands: UnboundedReceiver<Command>) {
        let mut tick = tokio::time::interval(JIRA_EVERY);
        loop {
            tokio::select! {
                _ = tick.tick() => self.sync_jira().await,
                cmd = commands.recv() => match cmd {
                    Some(Command::Sync) => {
                        self.sync_jira().await;
                        tick.reset();
                    }
                    Some(Command::SignIn) => {
                        self.sign_in().await;
                        tick.reset();
                    }
                    None => return, // the UI went away
                },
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
                Err(e) => self.fail(format!("Jira: {e}")),
            },
            Err(e) => {
                self.fail(format!("Jira sign-in: {e}"));
                self.send(Event::NeedsSignIn);
            }
        }
    }

    async fn sync_jira(&mut self) {
        self.send(Event::Syncing);
        if self.jira.is_none() {
            match jira::stored_session().await {
                Ok(Some(session)) => match Jira::connect(session).await {
                    Ok(j) => self.jira = Some(j),
                    Err(e) => return self.fail(format!("Jira: {e}")),
                },
                Ok(None) => return self.send(Event::NeedsSignIn),
                Err(e) => return self.fail(format!("Jira: {e}")),
            }
        }
        let result = self.jira.as_ref().expect("connected above").tickets().await;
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
                self.fail(format!("Jira: {e}"));
            }
        }
    }

    fn fail(&self, msg: String) {
        let _ = self.store.record_error("jira", &msg);
        self.send(Event::Failed(msg));
    }
}
