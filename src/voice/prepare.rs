//! The master preparing its answer while the user talks (the talk key, `listen.rs`):
//!
//! - At the press, the board (`master_tool`'s `board`) goes to it ahead of the spoken prompt, so
//!   questions about tickets, pull requests and sessions need no tool call. It goes only when it
//!   differs from the last one sent to that master (`LiveCommand::VoiceBoard`).
//! - At each pause Hex hears (a segment), the words so far go to it as a draft that wakes it to
//!   read what it'll need (`LiveCommand::VoiceDraft`). Its tools that act on other sessions are
//!   refused until the user's done ([`TALKING`]), so half a sentence can't start or stop
//!   anything; the spoken prompt then steers into that turn, or starts the next.
//!
//! Neither shows in the chat: synthetics without a description aren't drawn.

use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Value, json};

/// What a draft starts with, for the master's model.
pub const DRAFT_TAG: &str = "[voice-draft]";
/// What the board sent with a spoken prompt starts with.
pub const BOARD_TAG: &str = "[board]";

/// The user is talking to the master: its tools that act are refused (`master_tool::handle`).
static TALKING: AtomicBool = AtomicBool::new(false);

pub fn set_talking(on: bool) {
    TALKING.store(on, Ordering::Relaxed);
}

/// Why `master_tool` refuses tool `name` now, if it does.
pub fn refused(name: &str) -> Option<&'static str> {
    refused_while(name, TALKING.load(Ordering::Relaxed))
}

fn refused_while(name: &str, talking: bool) -> Option<&'static str> {
    (talking && crate::sources::master_tool::ACTS.contains(&name))
        .then_some("The user is still talking: their full words come next. Read what you need, but act only once they're done.")
}

/// A pause worth a draft: a few words, and some new since the last one sent.
pub fn worth_a_draft(words: &str, last: &str) -> bool {
    let n = words.split_whitespace().count();
    n >= 4 && n >= last.split_whitespace().count() + 3
}

/// A draft's synthetic body: wakes the master, steering into a turn it's in.
pub fn draft_body(id: &str, words: &str) -> Value {
    json!({
        "id": id,
        "text": format!(
            "{DRAFT_TAG} The user is still talking to you. What they've said so far (speech to text, cut off mid-sentence):\n\n{words}\n\n\
             Don't reply or act yet: their full words come next as a [voice] message. If answering will need something you don't have, \
             read it now (`session_transcript`, `ticket`), then reply NO_REPLY. If nothing needs reading, reply NO_REPLY straight away."
        ),
        "metadata": { "source": "junction", "kind": "voice-draft" },
        "resume": true,
        "delivery": "steer",
    })
}

/// The board's synthetic body: read with the next prompt (the spoken one), waking nothing.
pub fn board_body(id: &str, board: &str) -> Value {
    json!({
        "id": id,
        "text": format!("{BOARD_TAG} The board now, sent with the user's spoken prompt so you needn't call `board` for it:\n\n{board}"),
        "metadata": { "source": "junction", "kind": "voice-board" },
        "resume": false,
        "delivery": "steer",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_acting_tools_wait_for_the_user() {
        assert!(refused_while("start_session", true).is_some());
        assert!(refused_while("message_session", true).is_some());
        assert!(refused_while("stop_session", true).is_some());
        assert!(refused_while("board", true).is_none());
        assert!(refused_while("session_transcript", true).is_none());
        assert!(refused_while("start_session", false).is_none());
    }

    #[test]
    fn drafts_go_at_pauses_with_new_words() {
        assert!(!worth_a_draft("what about", ""));
        assert!(worth_a_draft("what did the export session", ""));
        assert!(!worth_a_draft("what did the export session get", "what did the export session"));
        assert!(worth_a_draft("what did the export session get stuck on", "what did the export session"));
    }

    #[test]
    fn neither_shows_in_the_chat() {
        for body in [draft_body("msg_1", "what did"), board_body("msg_2", "LUM-880")] {
            assert!(body.get("description").is_none());
            assert!(opencode_kit::model::parse_inbox_notice(&json!({ "id": "msg", "type": "synthetic", "payload": body })).is_none());
        }
    }
}
