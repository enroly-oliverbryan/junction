//! Waking Master (`docs/MASTER.md`, Hearing back from its sessions): when a session Master
//! started ends a run (finished, failed, or stopped on a question or permission), Junction posts
//! Master a synthetic message, queued behind its current turn, naming the session, how the run
//! ended and its final reply, trimmed. The UI decides (`Master::notice`); the live thread reads
//! the reply and posts the note (`LiveCommand::WakeMaster`).

use opencode_kit::model::Pending;
use serde_json::{Value, json};

use crate::sources::master_tool::{clip, pending_line};

/// A note's final reply stays about this long.
const REPLY_CHARS: usize = 4_000;
/// The note's line in Master's chat stays about this long.
const DESCRIPTION_CHARS: usize = 90;

/// Who sent the prompt a Master session's run answered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Prompter {
    /// Master (`start_session`, `send_prompt`), or nobody Junction heard of since.
    #[default]
    Master,
    /// The user, from the session's chat.
    User,
}

/// How the run ended.
#[derive(Clone, Debug, PartialEq)]
pub enum Ended {
    Finished,
    Failed,
    /// It asked a question (a form) and waits for the answer.
    Question(Pending),
    /// It waits on the user's permission.
    Permission(Pending),
}

/// One note for Master.
#[derive(Clone, Debug, PartialEq)]
pub struct Wake {
    /// Master's session.
    pub master: String,
    pub session: String,
    pub title: String,
    pub ticket: Option<String>,
    pub ended: Ended,
    pub by: Prompter,
}

impl Wake {
    /// Whether the note carries the session's final reply (read when it's posted).
    pub fn needs_reply(&self) -> bool {
        matches!(self.ended, Ended::Finished | Ended::Failed)
    }

    /// The note as Master reads it, with the session's final reply and the run's error when read.
    pub fn text(&self, reply: Option<&str>, error: Option<&str>) -> String {
        let ticket = self.ticket.as_deref().map(|k| format!(", on {k}")).unwrap_or_default();
        let who = format!("Your session {} \"{}\"{ticket}", self.session, self.title);
        let after = match self.by {
            Prompter::Master => "after your prompt",
            Prompter::User => "after the user prompted it directly in its chat",
        };
        let mut o = match &self.ended {
            Ended::Finished => format!("{who} finished its run {after}."),
            Ended::Failed => format!("{who} failed {after}."),
            Ended::Question(p) => format!("{who} asked a question and waits for your answer ({after}). Answer it with `answer_question`, or ask the user here if you can't tell:\n- {}", pending_line(p)),
            Ended::Permission(p) => {
                format!("{who} is waiting on the user ({after}): only the user can grant permissions, and Junction has told them.\n- {}", pending_line(p))
            }
        };
        if let Some(e) = error.map(str::trim).filter(|e| !e.is_empty()) {
            o.push_str(&format!("\n\nIts error: {}", clip(e, 600)));
        }
        if self.needs_reply() {
            match reply.map(str::trim).filter(|r| !r.is_empty()) {
                Some(r) => o.push_str(&format!("\n\nIts final reply:\n\n{}", clip(r, REPLY_CHARS))),
                None => o.push_str("\n\nIt gave no final reply: `read_session` has its messages."),
            }
        }
        o
    }

    /// The note's line in Master's chat.
    pub fn description(&self) -> String {
        let what = match self.ended {
            Ended::Finished => "finished",
            Ended::Failed => "failed",
            Ended::Question(_) => "asks a question",
            Ended::Permission(_) => "waits on a permission",
        };
        clip(&format!("{} {what}", self.title), DESCRIPTION_CHARS)
    }

    /// The synthetic message's body: it wakes Master, queued behind a running turn.
    pub fn body(&self, id: &str, reply: Option<&str>, error: Option<&str>) -> Value {
        json!({
            "id": id,
            "text": self.text(reply, error),
            "description": self.description(),
            "metadata": { "source": "junction", "kind": "master-wake", "session": self.session },
            "resume": true,
            "delivery": "queue",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wake(ended: Ended, by: Prompter) -> Wake {
        Wake { master: "ses_m".into(), session: "ses_c".into(), title: "LUM-7: Copy button".into(), ticket: Some("LUM-7".into()), ended, by }
    }

    #[test]
    fn a_finished_run_carries_its_reply_and_who_prompted_it() {
        let w = wake(Ended::Finished, Prompter::Master);
        let text = w.text(Some("  Done: opened the PR.  "), None);
        assert_eq!(text, "Your session ses_c \"LUM-7: Copy button\", on LUM-7 finished its run after your prompt.\n\nIts final reply:\n\nDone: opened the PR.");
        assert!(wake(Ended::Finished, Prompter::User).text(None, None).contains("after the user prompted it directly"));
        assert!(w.text(None, None).ends_with("`read_session` has its messages."));
        let long = w.text(Some(&"x".repeat(10_000)), None);
        assert!(long.len() < 4_200, "trimmed");
        assert_eq!(w.description(), "LUM-7: Copy button finished");
    }

    #[test]
    fn a_failure_says_why_and_a_question_how_to_answer() {
        assert!(wake(Ended::Failed, Prompter::Master).text(None, Some("rate limited")).contains("failed after your prompt.\n\nIts error: rate limited"));
        let q = Pending::Form { id: "frm_1".into(), session: "ses_c".into(), directory: None, title: "Which store?".into(), fields: Vec::new(), secret: None, kind: None };
        let text = wake(Ended::Question(q), Prompter::Master).text(None, None);
        assert!(text.contains("answer_question") && text.contains("question frm_1: Which store?"), "{text}");
        assert!(!text.contains("final reply"));
    }

    #[test]
    fn the_body_queues_behind_masters_turn() {
        let b = wake(Ended::Finished, Prompter::Master).body("msg_1", Some("ok"), None);
        assert_eq!((b["resume"].as_bool(), b["delivery"].as_str()), (Some(true), Some("queue")));
        assert_eq!(b["metadata"]["kind"], "master-wake");
    }
}
