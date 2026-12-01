//! The `junction` client MCP the live thread serves on the recorded sessions' folders: its one
//! tool, `suggest_commit` (`commit_tool`), taken from the watched families only. Calls come with
//! the calling session's id from the OpenCode server, which Junction trusts as it trusts the
//! server itself (local, found through its own registration).

use std::sync::Arc;
use std::time::Duration;

use opencode_kit::client::Server;
use opencode_kit::client_mcp::{ClientMcp, ClientMcpOptions, McpCall, McpResult};

use super::{Msg, Runner};
use crate::sources::commit_tool;

impl Runner {
    /// Serves the `junction` MCP on each folder wanted, and stops serving the rest.
    pub(super) fn serve_folders(&mut self) {
        let gone: Vec<String> = self.mcp.keys().filter(|d| !self.folders.contains(d)).cloned().collect();
        close_later(gone.iter().filter_map(|d| self.mcp.remove(d)).collect());
        let Some(server) = self.server.clone() else { return };
        for dir in &self.folders {
            if !self.mcp.contains_key(dir) {
                let opts = ClientMcpOptions::new(commit_tool::MCP_NAME, dir.clone(), commit_tool::tools()).with_instructions(commit_tool::INSTRUCTIONS);
                // Calls go through `calls`, whose thread blocks on them: nothing to wake.
                let conn = server.connect_client_mcp_with(opts, self.calls.clone(), Arc::new(|| {}));
                self.mcp.insert(dir.clone(), conn);
            }
        }
    }

    /// A `junction` MCP call: `suggest_commit` from a watched family (a subagent's counts as its
    /// root's). Checked against git on its own thread and answered there.
    pub(super) fn call(&mut self, call: McpCall) {
        if call.name != commit_tool::TOOL {
            let name = call.name.clone();
            return call.respond(McpResult::error(format!("Unknown tool: {name}")));
        }
        let sid = call.session_id.clone().unwrap_or_default();
        let known = self.live.root(&sid).map(str::to_owned);
        let (server, roots, tx) = (self.server.clone(), self.live.roots.clone(), self.stream_tx.clone());
        let spawned = std::thread::Builder::new().name("junction-suggest-commit".into()).spawn(move || {
            // A subagent can call before its `session.created` arrives: walk up its parents.
            let root = known.or_else(|| server.and_then(|s| root_by_parents(&s, &sid, &roots)));
            let Some(root) = root else { return call.respond(McpResult::error(commit_tool::NOT_JUNCTION)) };
            match commit_tool::suggest(&call.directory, &root, &call.arguments, chrono::Utc::now().timestamp()) {
                Ok(c) => {
                    call.respond(McpResult::text(commit_tool::reply(&c)));
                    let _ = tx.send(Msg::Commit(c));
                }
                Err(e) => call.respond(McpResult::error(e)),
            }
        });
        if let Err(e) = spawned {
            crate::log::error(format_args!("suggest_commit thread: {e}"));
        }
    }

}

/// The watched root `session` descends from, read up its parents (at most 8).
fn root_by_parents(server: &Server, session: &str, roots: &[String]) -> Option<String> {
    let mut cur = session.to_owned();
    for _ in 0..8 {
        if roots.contains(&cur) {
            return Some(cur);
        }
        let v = server.get_timeout(&format!("/api/session/{cur}"), Duration::from_secs(2)).ok()?;
        cur = v.get("data").unwrap_or(&v)["parentID"].as_str().filter(|p| !p.is_empty())?.to_owned();
    }
    None
}

/// Closes MCP connections on a thread of their own: a close joins the connection's thread.
pub(super) fn close_later(conns: Vec<ClientMcp>) {
    if !conns.is_empty() {
        let _ = std::thread::Builder::new().name("junction-opencode-mcp-close".into()).spawn(move || drop(conns));
    }
}

