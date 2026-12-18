//! The `junction` client MCP's `read_terminal` tool: the calling session's terminals (the ones
//! beside its chat, `terminal.rs`) as text, read-only. Each terminal's title, folder and the last
//! lines of its screen and scrollback, read from the OpenCode service's snapshot of it with the
//! escape codes taken out, and the session's `JUNCTION_PORT`. The live thread serves it
//! (`opencode_live`'s `mcp`), on the call's own thread. It never types into a terminal: a command
//! run there would skip OpenCode's permission prompts.

use std::fmt::Write as _;

use opencode_kit::client::Server;
use opencode_kit::client_mcp::McpTool;
use serde_json::{Value, json};

pub const TOOL: &str = "read_terminal";

/// The lines a call returns per terminal unless it asks for another number.
const DEFAULT_LINES: usize = 200;
const MAX_LINES: usize = 2000;

const DESCRIPTION: &str = "Read the terminals the user runs beside this session in Junction (a dev server, tests, a shell): each one's title, folder and \
the last lines of its output, as plain text. Read-only: it can't type into them. Optional `lines` (default 200, at most 2000) and `title` \
(only the terminals whose title contains it).";

pub const INSTRUCTIONS: &str = "This server's `read_terminal` tool reads the terminals the user runs beside this session (a dev server, tests): \
call it when the user mentions what a terminal shows, such as a failing build or a server error. The session's dev server port is in \
`JUNCTION_PORT` in those terminals.";

/// Why a session that isn't Junction's has no terminals.
pub const NOT_JUNCTION: &str = "Junction has no terminals for this session: only sessions started or connected in Junction have them.";

pub fn tool() -> McpTool {
    let schema = json!({
        "type": "object",
        "properties": {
            "lines": { "type": "integer", "description": "How many of each terminal's last lines to return (default 200, at most 2000)." },
            "title": { "type": "string", "description": "Only the terminals whose title contains this, ignoring case." },
        },
    });
    McpTool::new(TOOL, DESCRIPTION, schema)
}

/// One terminal as read.
#[derive(Debug, PartialEq)]
pub struct Read {
    pub title: String,
    pub cwd: String,
    pub running: bool,
    pub lines: Vec<String>,
}

/// Reads `session`'s terminals from the service. Blocking.
pub fn read(server: &Server, session: &str, args: &Value) -> Result<Vec<Read>, String> {
    let lines = args["lines"].as_u64().map_or(DEFAULT_LINES, |n| (n as usize).clamp(1, MAX_LINES));
    let only = args["title"].as_str().map(str::to_lowercase).filter(|t| !t.is_empty());
    let list = server.terminal_list(session).map_err(|e| format!("listing the session's terminals: {e}"))?;
    let mut out = Vec::new();
    for info in list {
        let title = info.user_title.clone().filter(|t| !t.is_empty()).unwrap_or_else(|| info.title.clone());
        if only.as_ref().is_some_and(|o| !title.to_lowercase().contains(o)) {
            continue;
        }
        let text = match server.terminal_snapshot(&info.id) {
            Ok(snap) => plain(&snap.checkpoint),
            Err(e) => format!("(couldn't read it: {e})"),
        };
        out.push(Read { title, cwd: info.cwd.clone(), running: info.status == opencode_kit::pty::PtyStatus::Running, lines: last_lines(&text, lines) });
    }
    Ok(out)
}

/// The answer: each terminal under a heading, its output in a fence.
pub fn render(reads: &[Read], port: Option<u16>) -> String {
    let mut out = String::new();
    if let Some(p) = port {
        let _ = writeln!(out, "JUNCTION_PORT for this session: {p}\n");
    }
    if reads.is_empty() {
        out.push_str("This session has no terminals open. The user opens them beside the chat in Junction (⌃`).");
        return out;
    }
    for r in reads {
        let state = if r.running { "" } else { " (exited)" };
        let _ = writeln!(out, "## {}{state}\n\nFolder: {}\n\n```", r.title, r.cwd);
        for l in &r.lines {
            let _ = writeln!(out, "{l}");
        }
        out.push_str("```\n\n");
    }
    out.trim_end().to_owned()
}

/// The last `n` lines of `text`, without the blank ones at its end.
fn last_lines(text: &str, n: usize) -> Vec<String> {
    let mut lines: Vec<&str> = text.lines().collect();
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    let from = lines.len().saturating_sub(n);
    lines[from..].iter().map(|l| (*l).to_owned()).collect()
}

/// VT output as plain text: escape sequences out (CSI, OSC, DCS and the two-byte ones), a cursor
/// move to a row taken as a line break, and a carriage return starting its line again, as the
/// screen would show it.
pub fn plain(bytes: &[u8]) -> String {
    let s = String::from_utf8_lossy(bytes);
    let mut out = String::with_capacity(s.len());
    let mut line = String::new();
    let mut it = s.chars().peekable();
    let end_line = |out: &mut String, line: &mut String| {
        out.push_str(line.trim_end());
        out.push('\n');
        line.clear();
    };
    while let Some(c) = it.next() {
        match c {
            '\x1b' => match it.next() {
                Some('[') => {
                    // Parameters, then the final byte (`@` to `~`).
                    let mut fin = None;
                    for c in it.by_ref() {
                        if ('@'..='~').contains(&c) {
                            fin = Some(c);
                            break;
                        }
                    }
                    if matches!(fin, Some('H' | 'f')) && !line.is_empty() {
                        end_line(&mut out, &mut line);
                    }
                }
                // OSC, DCS, SOS, PM, APC: to BEL or ST.
                Some(']' | 'P' | 'X' | '^' | '_') => {
                    while let Some(c) = it.next() {
                        if c == '\x07' {
                            break;
                        }
                        if c == '\x1b' && it.peek() == Some(&'\\') {
                            it.next();
                            break;
                        }
                    }
                }
                // Charset designations take one more.
                Some('(' | ')' | '*' | '+' | '#' | '%') => {
                    it.next();
                }
                _ => {}
            },
            '\n' => end_line(&mut out, &mut line),
            '\r' => {
                if it.peek() != Some(&'\n') {
                    line.clear();
                }
            }
            '\t' => line.push_str("    "),
            c if c.is_control() => {}
            c => line.push(c),
        }
    }
    if !line.is_empty() {
        out.push_str(line.trim_end());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_takes_the_escapes_out_and_keeps_the_lines() {
        let vt = b"\x1b]133;A\x07\x1b[1;32m\xe2\x9d\xaf\x1b[0m pnpm dev\r\n  \x1b[36mLocal:\x1b[0m   http://localhost:3104/\r\nbuilding 10%\rbuilding 100%\r\n";
        assert_eq!(plain(vt), "\u{276f} pnpm dev\n  Local:   http://localhost:3104/\nbuilding 100%\n");
    }

    #[test]
    fn a_cursor_move_to_a_row_breaks_the_line() {
        assert_eq!(plain(b"one\x1b[2;1Htwo"), "one\ntwo");
    }

    #[test]
    fn the_last_lines_skip_the_blank_end() {
        assert_eq!(last_lines("a\nb\nc\n\n  \n", 2), ["b", "c"]);
    }

    #[test]
    fn render_says_when_there_are_no_terminals() {
        assert!(render(&[], Some(3104)).contains("JUNCTION_PORT for this session: 3104"));
        let r = Read { title: "Run".into(), cwd: "/w".into(), running: false, lines: vec!["ok".into()] };
        let text = render(&[r], None);
        assert!(text.contains("## Run (exited)") && text.contains("```\nok\n```"));
    }
}
