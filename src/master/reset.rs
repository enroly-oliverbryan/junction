//! Compaction or a fresh start (`JUNCTION-MASTER.md`, "Compaction"). After each of the master's
//! runs Junction reads its context tokens (`LiveCommand::ReadRun`); at
//! `Settings::master_threshold` it asks the master which suits (a synthetic, kind `reset-ask`),
//! and the master answers with `recommend_reset`. Junction applies the answer once the master is
//! idle, never asking the user: a compaction (`State::compact`) or a fresh start (a new master
//! session in its folder, the old one archived, `sync::Command::FreshMaster`, then a synthetic
//! telling the new one to read its notes and timeline). No answer within `ANSWER_WITHIN`
//! compacts. OpenCode's own auto-compaction stays the last fallback.

use std::time::{Duration, Instant};

use opencode_kit::model::{Message, ModelRef};

use super::timeline::Entry;
use crate::State;
use crate::sources::opencode_live::LiveCommand;
use crate::sync::Command;

/// How long the master has to answer before Junction compacts.
pub const ANSWER_WITHIN: Duration = Duration::from_secs(5 * 60);
/// A fresh start's description: its reason cut to this many characters.
const REASON_CHARS: usize = 80;

/// A fresh start under way: the worker is creating the new master.
#[derive(Clone, Debug, PartialEq)]
pub struct Fresh {
    pub old: String,
    pub reason: String,
}

/// The tokens in a session's context, from its newest messages (oldest first): the newest
/// step's that reported tokens (all kinds summed, `Tokens::context`), or 0 when a compaction
/// came after it, finished or under way: the context it filled is being summarised. None
/// when neither is among them.
///
/// Not session-view's `last_with_usage`: that passes over a compaction still running, and
/// reading the old step's tokens then would ask again straight after compacting.
pub fn context_tokens(messages: &[Message]) -> Option<u64> {
    messages.iter().rev().find_map(|m| match m {
        Message::Compaction(_) => Some(0),
        Message::Assistant(a) => a.tokens().map(|t| t.context()),
        _ => None,
    })
}

/// Whether to ask the master compact or fresh: it's on, at the threshold, and nothing is
/// outstanding (an ask unanswered, an answer not applied, a fresh start under way).
pub fn should_ask(on: bool, tokens: u64, threshold: u64, outstanding: bool) -> bool {
    on && !outstanding && threshold > 0 && tokens >= threshold
}

/// What to do about a reset now (`step`).
#[derive(Debug, PartialEq)]
pub enum Step {
    /// Nothing outstanding.
    Nothing,
    /// Waiting: for the master's run to end, or for its answer (`Some`: how long it has left).
    Wait(Option<Duration>),
    Compact { reason: String, timed_out: bool },
    Fresh { reason: String },
}

/// The next step: an answer applies once the master is idle; an ask unanswered for
/// `ANSWER_WITHIN` compacts once it's idle. Nothing while a fresh start is under way.
pub fn step(answer: Option<&(String, String)>, asked_at: Option<Instant>, now: Instant, idle: bool, fresh: bool) -> Step {
    if fresh {
        return Step::Nothing;
    }
    if let Some((choice, reason)) = answer {
        return match (idle, choice.as_str()) {
            (false, _) => Step::Wait(None),
            (true, "fresh") => Step::Fresh { reason: reason.clone() },
            (true, _) => Step::Compact { reason: reason.clone(), timed_out: false },
        };
    }
    let Some(at) = asked_at else { return Step::Nothing };
    let waited = now.saturating_duration_since(at);
    match ANSWER_WITHIN.checked_sub(waited).filter(|left| !left.is_zero()) {
        Some(left) => Step::Wait(Some(left)),
        None if idle => Step::Compact { reason: format!("No answer within {} minutes", ANSWER_WITHIN.as_secs() / 60), timed_out: true },
        None => Step::Wait(None),
    }
}

/// The question, as the master reads it.
fn ask_text(tokens: u64, threshold: u64) -> String {
    format!(
        "Junction: your context is at {tokens} tokens (the threshold is {threshold}). Call `recommend_reset` once to choose how to shrink it:\n\
         - `compact` if you're in the middle of something big that a summary should carry forward.\n\
         - `fresh` if you're at a quiet point and `notes.md` and `timeline.jsonl` carry what matters. Update `notes.md` with your unfinished business BEFORE answering `fresh`.\n\
         Give a one-line `reason`. Junction applies your answer once this run ends; with no answer within {} minutes it compacts.",
        ANSWER_WITHIN.as_secs() / 60
    )
}

/// The new master's first message.
fn fresh_text(old: &str, reason: &str) -> String {
    format!(
        "Junction started you fresh: your previous session ({old}) was archived. Its reason: {reason}\n\n\
         Before anything else, read `notes.md` and the last day of `timeline.jsonl` in your folder, then carry on from there."
    )
}

/// Appends to the master's timeline from the UI's thread: not in tests or headless runs, which
/// mustn't touch the real folder.
fn record(entry: &Entry) {
    if crate::live() {
        super::timeline::append(entry);
    }
}

impl State {
    /// One of the master's runs ended (its root's `session.execution.succeeded` or `failed`):
    /// read its tokens and whether it said anything (`State::master_run`).
    pub(crate) fn master_run_ended(&mut self, root: &str) {
        if self.master_session().is_some_and(|a| a.id == root) {
            self.live(LiveCommand::ReadRun(root.to_owned()));
        }
    }

    /// The master's context tokens after a run (`LiveEvent::MasterRun`): at the threshold, with
    /// nothing outstanding, it's asked compact or fresh.
    pub(crate) fn master_tokens(&mut self, session: &str, tokens: u64) {
        self.master.tokens = Some(tokens);
        let m = &self.master;
        let outstanding = m.asked_at.is_some() || m.reset.is_some() || m.fresh.is_some();
        if !should_ask(true, tokens, self.settings.master_threshold, outstanding) {
            return;
        }
        let threshold = self.settings.master_threshold;
        let id = opencode_kit::client::message_id();
        let description = format!("Context at {}k tokens: compact or fresh start?", tokens / 1000);
        self.live(LiveCommand::Synthetic {
            session: session.to_owned(),
            id: id.clone(),
            text: ask_text(tokens, threshold),
            description: description.clone(),
            metadata: serde_json::json!({ "source": "junction", "kind": "reset-ask", "tokens": tokens }),
            resume: true,
            timeline: Some(Entry { kind: "reset-ask", fields: serde_json::json!({ "id": id, "tokens": tokens, "threshold": threshold, "description": description }) }),
        });
        self.master.asked_at = Some(Instant::now());
        self.master.ask_id = Some(id);
    }

    /// A synthetic of the reset's didn't go: an ask that didn't is asked again after the
    /// master's next run. True when `id` was one of the reset's.
    pub(crate) fn master_reset_sent(&mut self, id: &str, result: &Result<(), String>) -> bool {
        if self.master.ask_id.as_deref() == Some(id) {
            if let Err(e) = result {
                crate::log::error(format_args!("asking the master compact or fresh: {e}"));
                self.master.asked_at = None;
                self.master.ask_id = None;
            }
            return true;
        }
        if self.master.fresh_id.as_deref() == Some(id) {
            if let Err(e) = result {
                crate::log::error(format_args!("telling the fresh master to read its notes: {e}"));
            }
            self.master.fresh_id = None;
            return true;
        }
        false
    }

    /// Applies what's due (`step`): from `poll`, after the events it applied, so a run's end,
    /// an answer and a timeout all count without input. How long until it should look again.
    pub(crate) fn master_reset_step(&mut self) -> Option<Duration> {
        let Some(id) = self.master_session().map(|a| a.id.clone()) else {
            // Off: nothing stays asked or answered for when it's back. A fresh start under way
            // finishes on its own.
            let m = &mut self.master;
            (m.asked_at, m.ask_id, m.reset, m.tokens) = (None, None, None, None);
            return None;
        };
        let idle = !self.agent_running(&id);
        let m = &self.master;
        match step(m.reset.as_ref(), m.asked_at, Instant::now(), idle, m.fresh.is_some()) {
            Step::Nothing => None,
            Step::Wait(left) => left,
            Step::Compact { reason, timed_out } => {
                self.master_compact(id, reason, timed_out);
                None
            }
            Step::Fresh { reason } => {
                self.master_fresh(id, reason);
                None
            }
        }
    }

    fn clear_reset(&mut self) {
        let m = &mut self.master;
        (m.asked_at, m.ask_id, m.reset, m.tokens) = (None, None, None, None);
    }

    /// Compacts the master on the model it runs, else its model from Settings.
    fn master_compact(&mut self, id: String, reason: String, timed_out: bool) {
        let model = self.agents.live.get(&id).and_then(|l| l.model.clone()).or_else(|| {
            self.settings.master_model.as_ref().map(|m| ModelRef { id: m.id.clone(), provider: m.provider.clone(), variant: String::new() })
        });
        self.compact(id.clone(), model);
        record(&Entry { kind: "reset", fields: serde_json::json!({ "choice": "compact", "reason": reason, "timed_out": timed_out, "session": id }) });
        self.clear_reset();
    }

    /// Starts the master fresh: the worker creates the new one; `master_fresh_recorded`
    /// finishes once it's recorded. Digests wait meanwhile, for the new one.
    fn master_fresh(&mut self, old: String, reason: String) {
        self.clear_reset();
        self.master.fresh = Some(Fresh { old: old.clone(), reason });
        let model = self.settings.master_model.clone();
        self.send(Command::FreshMaster { old, model });
    }

    /// The recorded sessions changed: a fresh start under way is done once another session is
    /// the master. Its chat, if on show, shows the new one, which is told to read its notes.
    pub(crate) fn master_fresh_recorded(&mut self) {
        let Some(old) = self.master.fresh.as_ref().map(|f| f.old.clone()) else { return };
        let Some(new) = self.agents.sessions.iter().find(|a| a.role == crate::model::Role::Master).map(|a| a.id.clone()) else { return };
        if new == old {
            return;
        }
        let Some(Fresh { reason, .. }) = self.master.fresh.take() else { return };
        if self.agents.live.chat.as_deref() == Some(old.as_str()) {
            self.agents.live.chat = Some(new.clone());
        }
        self.master.unread = 0;
        let id = opencode_kit::client::message_id();
        self.live(LiveCommand::Synthetic {
            session: new.clone(),
            id: id.clone(),
            text: fresh_text(&old, &reason),
            description: format!("Fresh start: {}", super::digest::clip(&reason, REASON_CHARS)),
            metadata: serde_json::json!({ "source": "junction", "kind": "fresh-start", "old": old }),
            resume: true,
            timeline: Some(Entry { kind: "reset", fields: serde_json::json!({ "choice": "fresh", "reason": reason, "old": old, "new": new }) }),
        });
        self.master.fresh_id = Some(id);
    }

    /// Starting fresh failed (`Event::MasterFailed` while one was under way): the old master
    /// stays, and is compacted instead. True when it was a fresh start's.
    pub(crate) fn master_fresh_failed(&mut self, error: &str) -> bool {
        let Some(f) = self.master.fresh.take() else { return false };
        crate::log::error(format_args!("starting the master fresh: {error}; compacting it instead"));
        self.master.reset = Some(("compact".into(), format!("A fresh start failed ({error}); {}", f.reason)));
        true
    }

    /// Whether digests wait: a fresh start is under way, and they go to the new master.
    pub(crate) fn master_starting_fresh(&self) -> bool {
        self.master.fresh.is_some()
    }
}

#[cfg(test)]
mod tests {
    use opencode_kit::model::{Assistant, Compaction, CompactionStatus, Tokens};
    use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

    use super::*;
    use crate::model::{AgentSession, Role, SessionState};
    use crate::sources::opencode_live::LiveEvent;

    fn step_tokens(context: u64) -> Message {
        {
        let mut a = Assistant { id: "msg_a".into(), ..Default::default() };
        a.set_tokens(Some(Tokens { input: context - 10, output: 4, reasoning: 2, cache_read: 3, cache_write: 1 }));
        Message::Assistant(a)
    }
    }

    #[test]
    fn tokens_are_the_newest_steps_unless_a_compaction_follows() {
        let user = Message::User { id: "msg_u".into(), text: "hi".into() };
        assert_eq!(context_tokens(&[step_tokens(100), user.clone()]), Some(100), "all kinds summed");
        assert_eq!(context_tokens(std::slice::from_ref(&user)), None, "nothing says");
        let running = Message::Compaction(Compaction { id: "cmp".into(), status: CompactionStatus::default(), ..Default::default() });
        assert_eq!(context_tokens(&[step_tokens(100), running.clone()]), Some(0), "a compaction under way counts as done");
        assert_eq!(context_tokens(&[running, step_tokens(50)]), Some(50), "a step after it");
    }

    #[test]
    fn it_asks_at_the_threshold_once() {
        assert!(should_ask(true, 400_000, 400_000, false));
        assert!(!should_ask(true, 399_999, 400_000, false));
        assert!(!should_ask(true, 500_000, 400_000, true), "an ask outstanding");
        assert!(!should_ask(false, 500_000, 400_000, false), "off");
    }

    #[test]
    fn an_answer_applies_once_idle_and_silence_compacts() {
        let now = Instant::now();
        let fresh = ("fresh".to_owned(), "quiet".to_owned());
        let compact = ("compact".to_owned(), "mid-review".to_owned());
        assert_eq!(step(Some(&fresh), Some(now), now, false, false), Step::Wait(None), "its run first");
        assert_eq!(step(Some(&fresh), Some(now), now, true, false), Step::Fresh { reason: "quiet".into() });
        assert_eq!(step(Some(&compact), None, now, true, false), Step::Compact { reason: "mid-review".into(), timed_out: false });
        assert_eq!(step(Some(&fresh), None, now, true, true), Step::Nothing, "a fresh start under way");
        assert_eq!(step(None, None, now, true, false), Step::Nothing);
        let asked = now - Duration::from_secs(60);
        assert_eq!(step(None, Some(asked), now, true, false), Step::Wait(Some(ANSWER_WITHIN - Duration::from_secs(60))));
        let long_ago = now - ANSWER_WITHIN;
        assert!(matches!(step(None, Some(long_ago), now, true, false), Step::Compact { timed_out: true, .. }));
        assert_eq!(step(None, Some(long_ago), now, false, false), Step::Wait(None), "not while it runs");
    }

    /// The scene's master, idle and online, and what the UI sends caught.
    fn master() -> (State, UnboundedReceiver<Command>, String) {
        let mut s = crate::init();
        crate::scene_master(&mut s);
        s.agents.live.online = Some(Ok(()));
        let id = s.master_session().map(|a| a.id.clone()).expect("the scene has a master");
        set_state(&mut s, &id, SessionState::Idle);
        let (commands, rx) = unbounded_channel();
        s.link = Some(crate::sync::Link { commands, events: std::sync::mpsc::channel().1 });
        (s, rx, id)
    }

    fn sent(rx: &mut UnboundedReceiver<Command>) -> Vec<Command> {
        std::iter::from_fn(|| rx.try_recv().ok()).collect()
    }

    fn synthetic_kind(c: &Command) -> Option<(String, String)> {
        match c {
            Command::Live(LiveCommand::Synthetic { session, metadata, .. }) => Some((session.clone(), metadata["kind"].as_str()?.to_owned())),
            _ => None,
        }
    }

    fn set_state(s: &mut State, id: &str, state: SessionState) {
        s.agents.live.sessions.iter_mut().find(|l| l.id == id).unwrap().state = state;
    }

    #[test]
    fn a_run_ending_reads_tokens_and_the_threshold_asks_once() {
        let (mut s, mut rx, id) = master();
        let ended = LiveEvent::Notice { ty: "session.execution.succeeded".into(), data: serde_json::Value::Null, session: id.clone(), root: id.clone(), running_child: false };
        s.got_live(ended);
        assert!(sent(&mut rx).iter().any(|c| matches!(c, Command::Live(LiveCommand::ReadRun(x)) if *x == id)));

        s.got_live(LiveEvent::MasterRun { session: id.clone(), tokens: Some(120_000), said: false, idle: None });
        assert_eq!(s.master.tokens, Some(120_000));
        assert!(sent(&mut rx).iter().all(|c| synthetic_kind(c).is_none()), "under the threshold");

        s.got_live(LiveEvent::MasterRun { session: id.clone(), tokens: Some(412_000), said: false, idle: None });
        let asks: Vec<_> = sent(&mut rx).iter().filter_map(synthetic_kind).collect();
        assert_eq!(asks, [(id.clone(), "reset-ask".to_owned())]);
        assert!(s.master.asked_at.is_some());
        s.got_live(LiveEvent::MasterRun { session: id.clone(), tokens: Some(430_000), said: false, idle: None });
        assert!(sent(&mut rx).iter().all(|c| synthetic_kind(c).is_none()), "not again while outstanding");

        // An ask that didn't go is asked again next time.
        let ask = s.master.ask_id.clone().unwrap();
        s.got_live(LiveEvent::SyntheticSent { id: ask, result: Err("offline".into()) });
        assert!(s.master.asked_at.is_none());
        assert_eq!(s.master.outbox.len(), 0, "not a digest's");
    }

    #[test]
    fn compact_waits_for_the_run_then_compacts_the_master() {
        let (mut s, mut rx, id) = master();
        s.master.asked_at = Some(Instant::now());
        set_state(&mut s, &id, SessionState::Running);
        s.got_live(LiveEvent::ResetRecommended { choice: "compact".into(), reason: "mid-review".into() });
        s.master_reset_step();
        assert!(sent(&mut rx).iter().all(|c| !matches!(c, Command::Live(LiveCommand::Write(_)))), "compacting waits for the run");
        set_state(&mut s, &id, SessionState::Finished);
        s.master_reset_step();
        let compacted = sent(&mut rx).into_iter().any(|c| match c {
            Command::Live(LiveCommand::Write(w)) => matches!(w.0, opencode_kit::client::Write::Compact { ref session, .. } if *session == id),
            _ => false,
        });
        assert!(compacted);
        assert!(s.master.reset.is_none() && s.master.asked_at.is_none() && s.master.tokens.is_none(), "cleared");
    }

    #[test]
    fn no_answer_in_time_compacts() {
        let (mut s, mut rx, _) = master();
        s.master.asked_at = Some(Instant::now() - ANSWER_WITHIN);
        assert_eq!(s.master_reset_step(), None);
        assert!(sent(&mut rx).iter().any(|c| matches!(c, Command::Live(LiveCommand::Write(_)))));
        assert!(s.master.asked_at.is_none());
    }

    #[test]
    fn a_fresh_start_archives_the_old_master_and_moves_its_chat() {
        let (mut s, mut rx, old) = master();
        s.master.unread = 2;
        s.open_master();
        s.master.unread = 2;
        s.got_live(LiveEvent::ResetRecommended { choice: "fresh".into(), reason: "quiet afternoon".into() });
        s.master_reset_step();
        let asked = sent(&mut rx).into_iter().find_map(|c| match c {
            Command::FreshMaster { old, .. } => Some(old),
            _ => None,
        });
        assert_eq!(asked.as_deref(), Some(old.as_str()));
        assert!(s.master_starting_fresh());

        // A digest built meanwhile waits for the new master.
        use crate::master::signals::{Change, PrChange, What};
        let merged = What::Pr { id: "pr_1".into(), title: "Fix it".into(), url: "https://github.com/lumen-labs/lumen/pull/1".into(), change: PrChange::Merged };
        s.master_round(vec![Change { tickets: vec!["LUM-9".into()], what: merged }], false);
        assert_eq!(s.master.outbox.len(), 1);
        assert!(s.master.outbox.sending().is_none(), "not sent to the old one");
        s.got_live(LiveEvent::ResetRecommended { choice: "fresh".into(), reason: "again".into() });
        s.got_live(LiveEvent::MasterRun { session: old.clone(), tokens: Some(900_000), said: false, idle: None });
        assert!(sent(&mut rx).iter().all(|c| synthetic_kind(c).is_none()), "no ask while it's under way");
        s.master.reset = None;

        // The worker recorded the new one and archived the old.
        let mut sessions = s.agents.sessions.clone();
        sessions.iter_mut().find(|a| a.id == old).unwrap().role = Role::MasterArchived;
        sessions.insert(0, AgentSession { id: "ses_new".into(), role: Role::Master, title: "Master".into(), directory: "/m".into(), sent: true, ..Default::default() });
        s.set_agent_sessions(sessions);
        assert!(!s.master_starting_fresh());
        assert_eq!(s.master_session().map(|a| a.id.as_str()), Some("ses_new"));
        assert_eq!(s.agents.live.focused.as_deref(), Some("ses_new"), "its chat shows the new one");
        assert_eq!(s.master.unread, 0);
        let commands = sent(&mut rx);
        let kinds: Vec<_> = commands.iter().filter_map(synthetic_kind).collect();
        assert_eq!(kinds, [("ses_new".to_owned(), "fresh-start".to_owned()), ("ses_new".to_owned(), "digest".to_owned())], "told to read its notes, then the digest");

        // The archived one stays out of every list.
        assert!(s.board_sessions().iter().all(|x| x.id != old));
        assert!(s.is_master(&old));
        let watched = commands.iter().find_map(|c| match c {
            Command::Live(LiveCommand::Watch(ids)) => Some(ids.clone()),
            _ => None,
        });
        assert!(watched.is_some_and(|ids| ids.contains(&"ses_new".to_owned()) && !ids.contains(&old)), "the new one followed, the old one not");
    }

    #[test]
    fn a_failed_fresh_start_compacts_instead() {
        let (mut s, mut rx, old) = master();
        s.master.reset = Some(("fresh".into(), "quiet".into()));
        s.master_reset_step();
        assert!(s.master_starting_fresh());
        s.master_failed("offline".into());
        assert!(s.master.error.is_none(), "the old master runs on");
        s.master_reset_step();
        let compacted = sent(&mut rx).into_iter().any(|c| match c {
            Command::Live(LiveCommand::Write(w)) => matches!(w.0, opencode_kit::client::Write::Compact { ref session, .. } if *session == old),
            _ => false,
        });
        assert!(compacted);
    }
}
