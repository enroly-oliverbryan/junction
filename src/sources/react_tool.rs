//! The `junction` client MCP's `react` tool: an agent puts emoji reactions on the user's latest
//! prompt in its session, as a person reacts to a message in a chat (`reactions.rs` draws them
//! under the prompt). Listed while `Settings::reactions` is on (`opencode_live`'s `mcp`), and
//! told to sessions Junction starts in their briefing (`BRIEFING`). Any emoji: a single
//! codepoint, a ZWJ sequence, a skin tone, a flag or a keycap; at most `MAX` on a message,
//! across calls.

use opencode_kit::client_mcp::McpTool;
use serde_json::{Value, json};
use unicode_segmentation::UnicodeSegmentation;

use crate::settings::Settings;

pub const TOOL: &str = "react";

/// Reactions a message holds at most.
pub const MAX: usize = 3;

const DESCRIPTION: &str = "React to the user's latest message with emoji, as a person reacts to a message in a chat: Junction shows the reaction under their message. \
Pick emoji that say something about what they wrote, and be creative: the specific, the playful and the unexpected over the generic \
(🪓 for ripping something out, 🕵️ for hunting a bug, 🧯 for a fire to put out, 🫡 for a clear order, 🍝 for tangled code, 🔭 for a big plan) rather than 👍 or ✅. \
Any emoji works: ZWJ sequences, skin tones, flags, keycaps. Up to 3 per message across calls, so you can add one later as the work goes (🎉 once it's done). \
Not every message needs one, and don't mention the reaction in your reply. Returns at once.";

pub const INSTRUCTIONS: &str = "This server's `react` tool puts emoji reactions (up to 3) on the user's latest message, shown under it in Junction. \
React when a message gives you something to react to, and be creative with the emoji: specific and playful over 👍.";

/// Told to every session Junction starts while reactions are on, after the other tools' lines
/// (`commit_tool::send_briefing`).
pub const BRIEFING: &str = " \
You can react to my messages with emoji, as in a chat, with the `junction` MCP's `react` tool (in code mode: `tools.junction.react`): up to 3 per message, any emoji. \
Be creative and specific with them (🪓 for ripping something out, 🕵️ for a bug hunt, 🍝 for tangled code) rather than 👍; not every message needs one, and don't mention them in your reply.";

pub const NOT_ON: &str = "Reactions are turned off in Junction's settings. Don't react.";
pub const NOT_JUNCTION: &str = "Only sessions started or connected in Junction can react.";
pub const NO_PROMPT: &str = "There's no message of the user's in this session to react to.";

pub fn tool() -> McpTool {
    let schema = json!({
        "type": "object",
        "properties": {
            "emoji": {
                "type": "string",
                "description": "One to three emoji, as one string with nothing else in it (\"🔥\", or \"🧠✨\" for two)."
            }
        },
        "required": ["emoji"]
    });
    McpTool::new(TOOL, DESCRIPTION, schema)
}

/// Whether `g`, one grapheme, is an emoji: a pictograph (with any modifiers, joiners and
/// variation selectors), a keycap or a flag.
pub fn is_emoji(g: &str) -> bool {
    if g.is_empty() || g.len() > 64 || g.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let mut chars = g.chars();
    let first = chars.next().unwrap_or_default();
    if g.contains('\u{20E3}') {
        // A keycap: 0-9, # or * then the enclosing keycap, a variation selector between.
        return first.is_ascii_digit() || first == '#' || first == '*';
    }
    if ('\u{1F1E6}'..='\u{1F1FF}').contains(&first) {
        // A flag: two regional indicators.
        return g.chars().count() == 2 && g.chars().all(|c| ('\u{1F1E6}'..='\u{1F1FF}').contains(&c));
    }
    g.chars().any(pictographic)
}

/// Roughly Unicode's Extended_Pictographic: the blocks emoji are drawn from.
fn pictographic(c: char) -> bool {
    matches!(c as u32,
        0x00A9 | 0x00AE | 0x203C | 0x2049 | 0x2122 | 0x2139
        | 0x2194..=0x21AA
        | 0x231A..=0x23FF
        | 0x24C2
        | 0x25AA..=0x27BF
        | 0x2934 | 0x2935
        | 0x2B05..=0x2B55
        | 0x3030 | 0x303D | 0x3297 | 0x3299
        | 0x1F000..=0x1F1E5
        | 0x1F200..=0x1FAFF
        | 0x1FC00..=0x1FFFD)
}

/// The emoji in a call's `emoji`, each once, in order; whitespace between them is allowed.
pub fn parse(args: &Value) -> Result<Vec<String>, String> {
    let raw = args["emoji"].as_str().map(str::trim).filter(|e| !e.is_empty()).ok_or("`emoji` is missing or empty.")?;
    let mut out: Vec<String> = Vec::new();
    for g in raw.graphemes(true).filter(|g| !g.trim().is_empty()) {
        if !is_emoji(g) {
            return Err(format!("`{g}` isn't an emoji. Send emoji only, with no words."));
        }
        if !out.iter().any(|e| e == g) {
            out.push(g.to_owned());
        }
    }
    if out.len() > MAX {
        return Err(format!("At most {MAX} reactions on a message; that's {}.", out.len()));
    }
    Ok(out)
}

/// A call's emoji checked against the settings and the reactions `on` the message already: the
/// message's reactions after it, or why not.
pub fn check(args: &Value, settings: &Settings, on: &[String]) -> Result<Vec<String>, String> {
    if !settings.reactions {
        return Err(NOT_ON.into());
    }
    let mut all = on.to_vec();
    for e in parse(args)? {
        if !all.contains(&e) {
            all.push(e);
        }
    }
    if all.len() > MAX {
        return Err(format!("At most {MAX} reactions on a message, and it has {} already ({}).", on.len(), on.join(" ")));
    }
    Ok(all)
}

/// The newest of the user's own prompts among `GET /api/session/{id}/message`'s, by when it
/// was delivered: synthetic messages (Junction's briefing, the master's) aren't the user's.
pub fn latest_prompt(messages: &Value) -> Option<String> {
    let list = messages.get("data").unwrap_or(messages).as_array()?;
    list.iter()
        .filter(|m| m["type"] == "user")
        .max_by(|a, b| (a["time"]["created"].as_i64(), a["id"].as_str()).cmp(&(b["time"]["created"].as_i64(), b["id"].as_str())))
        .and_then(|m| m["id"].as_str())
        .map(str::to_owned)
}

/// What the agent is told once it reacted.
pub fn reply(all: &[String]) -> String {
    format!("Reacted. The user's message has {} now.", all.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_emoji_goes_and_words_dont() {
        for e in ["🔥", "🫡", "🕵️", "🕵️‍♀️", "👩🏽‍💻", "👨‍👩‍👧‍👦", "🇬🇧", "1️⃣", "#️⃣", "❤️", "⏳", "©️", "🪓"] {
            assert!(is_emoji(e), "{e}");
        }
        for e in ["a", "1", "é", "->", "ok", "🇬", "", " "] {
            assert!(!is_emoji(e), "{e:?}");
        }
    }

    #[test]
    fn a_call_takes_up_to_three_emoji() {
        assert_eq!(parse(&json!({"emoji": "🔥"})), Ok(vec!["🔥".into()]));
        assert_eq!(parse(&json!({"emoji": " 🧠✨ "})), Ok(vec!["🧠".into(), "✨".into()]));
        assert_eq!(parse(&json!({"emoji": "🧠 🧠 👩🏽‍💻"})), Ok(vec!["🧠".into(), "👩🏽‍💻".into()]), "each once, a ZWJ sequence whole");
        assert!(parse(&json!({"emoji": "🔥🧠✨🎉"})).is_err());
        assert!(parse(&json!({"emoji": "nice 🔥"})).is_err());
        assert!(parse(&json!({"emoji": ""})).is_err());
        assert!(parse(&json!({})).is_err());
    }

    #[test]
    fn reactions_stack_to_three_while_on() {
        let on = Settings::default();
        assert!(on.reactions, "on by default");
        let had = vec!["🔭".to_owned()];
        assert_eq!(check(&json!({"emoji": "🧠"}), &on, &had), Ok(vec!["🔭".into(), "🧠".into()]));
        assert_eq!(check(&json!({"emoji": "🔭"}), &on, &had), Ok(vec!["🔭".into()]), "the same one again changes nothing");
        assert_eq!(check(&json!({"emoji": "🧠🎉"}), &on, &had).unwrap().len(), 3);
        let e = check(&json!({"emoji": "🧠🎉🍝"}), &on, &had).unwrap_err();
        assert!(e.contains("🔭"), "{e}");
        let off = Settings { reactions: false, ..Settings::default() };
        assert_eq!(check(&json!({"emoji": "🧠"}), &off, &[]).unwrap_err(), NOT_ON);
    }

    #[test]
    fn the_latest_prompt_is_the_users_not_a_synthetic() {
        let v = json!({"data": [
            {"id": "msg_b", "type": "user", "time": {"created": 20}},
            {"id": "msg_a", "type": "user", "time": {"created": 10}},
            {"id": "msg_s", "type": "synthetic", "time": {"created": 30}},
            {"id": "msg_r", "type": "assistant", "time": {"created": 40}},
        ]});
        assert_eq!(latest_prompt(&v).as_deref(), Some("msg_b"));
        assert_eq!(latest_prompt(&json!({"data": []})), None);
    }
}
