//! The master's quiet turns: a digest that needs nothing from it is answered with [`MARKER`]
//! alone (`prompt.md`), and the chat shows nothing for that turn. A model can't be relied on to
//! end a turn without text, so it says the marker and Junction hides the turn.

use opencode_kit::model::{Message, Notice, NoticeKind, Part, Transcript};

/// The whole of a reply that says nothing.
pub const MARKER: &str = "NO_REPLY";

/// Empties the parts of each turn whose last text is [`MARKER`] (its reasoning and any calls
/// before it too), and of a streaming text that could still become it. The steps stay, with no
/// parts, so the turn still reads as finished (`Transcript::busy`).
pub fn hide(t: &mut Transcript) {
    let mut end = t.messages.len();
    while end > 0 {
        // The turn's start: the first message after the user message (or digest) before it.
        let start = t.messages[..end].iter().rposition(|m| !matches!(m, Message::Assistant(_))).map_or(0, |i| i + 1);
        if start < end && quiet(&t.messages[start..end]) {
            for m in &mut t.messages[start..end] {
                if let Message::Assistant(a) = m {
                    a.parts.retain(|_| false);
                    if let Some(c) = a.cold.as_deref_mut() {
                        c.text_phases.clear();
                    }
                }
            }
        }
        if start == 0 {
            break;
        }
        end = start - 1;
    }
}

/// Whether the newest turn among `messages` (oldest first) said something: its steps end in
/// text that isn't the marker, or one failed. A turn with no text (or no turn yet) said
/// nothing. The idle notice OpenCode puts after a turn is passed over.
pub fn said(messages: &[Message]) -> bool {
    let end = messages.iter().rposition(|m| !matches!(m, Message::Notice(Notice { kind: NoticeKind::Idle, .. }))).map_or(0, |i| i + 1);
    let messages = &messages[..end];
    let start = messages.iter().rposition(|m| !matches!(m, Message::Assistant(_))).map_or(0, |i| i + 1);
    let steps = &messages[start..];
    let failed = steps.iter().any(|m| matches!(m, Message::Assistant(a) if a.error().is_some()));
    let text = steps.iter().any(|m| matches!(m, Message::Assistant(a) if a.parts.iter().any(|p| matches!(p, Part::Text { text } if !text.is_blank()))));
    failed || (text && !quiet(steps))
}

/// Whether a turn's assistant steps end in the marker, or in text still streaming towards it.
fn quiet(steps: &[Message]) -> bool {
    let last = steps.iter().rev().find_map(|m| match m {
        Message::Assistant(a) => a.parts.iter().rev().find_map(|p| match p {
            Part::Text { text } if !text.is_blank() => Some((text.as_cow(), a.completed.is_some())),
            _ => None,
        }),
        _ => None,
    });
    match last.as_ref().map(|(text, done)| (text.trim(), *done)) {
        Some((text, _)) if text.trim_matches(|c: char| c == '`' || c == '.' || c == '*') == MARKER => true,
        Some((text, false)) => MARKER.starts_with(text),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::opencode_live::transcript;
    use opencode_kit::model::Assistant;

    fn notice(id: &str) -> Message {
        Message::Notice(Notice { id: id.into(), kind: NoticeKind::Text("digest".into()) })
    }
    fn reply(id: &str, done: bool, parts: Vec<Part>) -> Message {
        Message::Assistant(Assistant { id: id.into(), parts: parts.into(), completed: done.then_some(1).into(), ..Assistant::default() })
    }
    fn text(t: &str) -> Part {
        Part::Text { text: t.into() }
    }
    fn reasoning() -> Part {
        Part::Reasoning { text: "hm".into(), started: 0, completed: Some(1).into() }
    }
    fn parts(t: &Transcript, i: usize) -> usize {
        match &t.messages[i] {
            Message::Assistant(a) => a.parts.len(),
            _ => panic!("not a reply"),
        }
    }

    #[test]
    fn hides_quiet_turns_only() {
        let mut t = transcript("s", vec![
                notice("d1"),
                reply("r1", true, vec![reasoning(), text("Queued the failure into LUM-1's session.")]),
                notice("d2"),
                reply("r2", true, vec![reasoning()]),
                reply("r3", true, vec![text(" NO_REPLY\n")]),
                notice("d3"),
                reply("r4", true, vec![text("`NO_REPLY`")]),
            ]);
        hide(&mut t);
        assert_eq!(parts(&t, 1), 2);
        assert_eq!(parts(&t, 3), 0);
        assert_eq!(parts(&t, 4), 0);
        assert_eq!(parts(&t, 6), 0);
        assert!(!t.busy());
    }

    #[test]
    fn only_the_newest_turn_counts_as_said() {
        let spoke = reply("r1", true, vec![text("Queued the failure into LUM-1's session.")]);
        assert!(said(&[notice("d1"), reply("r0", true, vec![reasoning()]), spoke.clone()]));
        assert!(!said(&[notice("d1"), spoke.clone(), notice("d2"), reply("r2", true, vec![text("NO_REPLY")])]), "the newest turn was quiet");
        assert!(!said(&[notice("d1"), reply("r1", true, vec![reasoning()])]), "no text");
        assert!(!said(&[spoke.clone(), notice("d2")]), "no reply yet");
        // OpenCode 2.5 ends each turn with an idle notice.
        let idle = |id: &str| Message::Notice(Notice { id: id.into(), kind: NoticeKind::Idle });
        assert!(said(&[notice("d1"), spoke, idle("i1")]));
        assert!(!said(&[notice("d1"), reply("r1", true, vec![text("NO_REPLY")]), idle("i1")]));
    }

    #[test]
    fn streaming_prefix_hides_until_it_differs() {
        let mut t = transcript("s", vec![notice("d1"), reply("r1", false, vec![text("NO_")])]);
        hide(&mut t);
        assert_eq!(parts(&t, 1), 0);
        let mut t = transcript("s", vec![notice("d1"), reply("r1", false, vec![text("NOTE: ")])]);
        hide(&mut t);
        assert_eq!(parts(&t, 1), 1);
        // A finished reply that only starts like the marker shows.
        let mut t = transcript("s", vec![notice("d1"), reply("r1", true, vec![text("NO")])]);
        hide(&mut t);
        assert_eq!(parts(&t, 1), 1);
    }
}
