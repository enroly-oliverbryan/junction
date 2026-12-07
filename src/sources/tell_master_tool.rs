//! The `junction` client MCP's `tell_master` tool, listed for every session except the master's
//! own (`opencode_live`'s `mcp`): a message for the master (`JUNCTION-MASTER.md`), collected
//! under the sending session's name and delivered with the next digest (`master::digest`'s
//! `Happened::Said`), so the master still wakes at most once per sync round.

use opencode_kit::client_mcp::McpTool;
use serde_json::{Value, json};

use crate::model::{AgentSession, Role};
use crate::settings::Settings;

pub const TOOL: &str = "tell_master";

const DESCRIPTION: &str = "Tell Junction's master session something it should know: that you're blocked, or that you finished something it or the user should hear about. \
It oversees the user's tickets, pull requests and sessions, and hears this with its next update (within about two minutes), under this session's name. \
Not for questions to the user: ask those in the chat.";

pub const INSTRUCTIONS: &str = "This server's `tell_master` tool sends a message to Junction's master session, which oversees the user's tickets and sessions: \
use it when you're blocked, or finish something it should know about.";

/// Told to every session Junction starts, after the commit and pull request lines
/// (`commit_tool::send_briefing`).
pub const BRIEFING: &str = " \
When you're blocked, or finish something Junction's master session should know about, tell it with the `junction` MCP's `tell_master` tool (in code mode: `tools.junction.tell_master`).";

pub const REPLY: &str = "The master will hear this with the next update (within ~2 minutes).";
pub const NOT_ON: &str = "The master isn't on.";
pub const NOT_JUNCTION: &str = "Only sessions started or connected in Junction can tell the master.";

pub fn tool() -> McpTool {
    let schema = json!({
        "type": "object",
        "properties": {
            "message": { "type": "string", "description": "What the master should know, in a sentence or two." }
        },
        "required": ["message"]
    });
    McpTool::new(TOOL, DESCRIPTION, schema)
}

/// Checks a call from `root` (the calling session's recorded root, if any) against the recorded
/// `sessions` and the settings: the message to collect, or why not.
pub fn check(root: Option<&str>, args: &Value, sessions: &[AgentSession], settings: &Settings) -> Result<String, String> {
    let caller = root.and_then(|r| sessions.iter().find(|s| s.id == r)).ok_or(NOT_JUNCTION)?;
    if caller.is_master() {
        return Err("The master can't tell itself.".into());
    }
    if !settings.master || !settings.opencode || !sessions.iter().any(|s| s.role == Role::Master) {
        return Err(NOT_ON.into());
    }
    let message = args["message"].as_str().map(str::trim).filter(|m| !m.is_empty()).ok_or("`message` is missing or empty.")?;
    Ok(message.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_junction_session_tells_the_master_while_its_on() {
        let mine = AgentSession { id: "ses_1".into(), ..Default::default() };
        let master = AgentSession { id: "ses_m".into(), role: Role::Master, ..Default::default() };
        let sessions = vec![mine, master];
        let on = Settings { master: true, opencode: true, ..Settings::default() };
        let msg = json!({"message": " Blocked on LUM-9's API \n"});
        assert_eq!(check(Some("ses_1"), &msg, &sessions, &on), Ok("Blocked on LUM-9's API".into()));
        assert_eq!(check(Some("ses_x"), &msg, &sessions, &on).unwrap_err(), NOT_JUNCTION);
        assert_eq!(check(None, &msg, &sessions, &on).unwrap_err(), NOT_JUNCTION);
        assert!(check(Some("ses_m"), &msg, &sessions, &on).is_err(), "not the master itself");
        assert!(check(Some("ses_1"), &json!({"message": " "}), &sessions, &on).is_err());
        let off = Settings { master: false, ..on.clone() };
        assert_eq!(check(Some("ses_1"), &msg, &sessions, &off).unwrap_err(), NOT_ON);
        assert_eq!(check(Some("ses_1"), &msg, &sessions[..1], &on).unwrap_err(), NOT_ON, "on, but not created yet");
    }
}
