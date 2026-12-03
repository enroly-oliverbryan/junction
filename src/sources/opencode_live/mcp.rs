//! The `junction` client MCP the live thread serves on the recorded sessions' folders, its tools
//! taken from the watched families only: `suggest_commit` (`commit_tool`), `suggest_pr`
//! (`pr_tool`) and `session_context` (`context_tool`) everywhere, and `install_build`
//! (`self_update`) in a Junction checkout.
//! Calls come with the calling session's id from the OpenCode server, which Junction trusts as
//! it trusts the server itself (local, found through its own registration).

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use opencode_kit::client::Server;
use opencode_kit::client_mcp::{ClientMcp, ClientMcpOptions, McpCall, McpResult, McpTool};

use super::{Msg, Runner};
use crate::sources::{commit_tool, context_tool, pr_tool, self_update};

/// The tools served on `dir`, and the MCP's instructions there.
fn tools(dir: &str) -> (Vec<McpTool>, String) {
    let mut tools = commit_tool::tools();
    tools.push(pr_tool::tool());
    tools.push(context_tool::tool());
    let mut instructions = format!("{}\n\n{}\n\n{}", commit_tool::INSTRUCTIONS, pr_tool::INSTRUCTIONS, context_tool::INSTRUCTIONS);
    if self_update::is_checkout(Path::new(dir)) {
        tools.push(self_update::tool());
        instructions = format!("{instructions}\n\n{}", self_update::INSTRUCTIONS);
    }
    (tools, instructions)
}

impl Runner {
    /// Serves the `junction` MCP on each folder wanted, and stops serving the rest.
    pub(super) fn serve_folders(&mut self) {
        let gone: Vec<String> = self.mcp.keys().filter(|d| !self.folders.contains(d)).cloned().collect();
        close_later(gone.iter().filter_map(|d| self.mcp.remove(d)).collect());
        let Some(server) = self.server.clone() else { return };
        for dir in &self.folders {
            if !self.mcp.contains_key(dir) {
                let (tools, instructions) = tools(dir);
                let opts = ClientMcpOptions::new(commit_tool::MCP_NAME, dir.clone(), tools).with_instructions(instructions);
                // Calls go through `calls`, whose thread blocks on them: nothing to wake.
                let conn = server.connect_client_mcp_with(opts, self.calls.clone(), Arc::new(|| {}));
                self.mcp.insert(dir.clone(), conn);
            }
        }
    }

    /// A `junction` MCP call from a watched family (a subagent's counts as its root's), answered
    /// on its own thread: `suggest_commit` is checked against git there, `suggest_pr` against
    /// git and the session's pull requests, `session_context` reads the store, git and Jira
    /// there, and `install_build` asks the UI for a build.
    pub(super) fn call(&mut self, call: McpCall) {
        if ![commit_tool::TOOL, pr_tool::TOOL, context_tool::TOOL, self_update::TOOL].contains(&call.name.as_str()) {
            let name = call.name.clone();
            return call.respond(McpResult::error(format!("Unknown tool: {name}")));
        }
        let sid = call.session_id.clone().unwrap_or_default();
        let known = self.live.root(&sid).map(str::to_owned);
        let (server, roots, tx, reads) = (self.server.clone(), self.live.roots.clone(), self.stream_tx.clone(), self.reads.clone());
        let spawned = std::thread::Builder::new().name("junction-mcp-call".into()).spawn(move || {
            // A subagent can call before its `session.created` arrives: walk up its parents.
            let root = known.or_else(|| server.and_then(|s| root_by_parents(&s, &sid, &roots)));
            let not_junction = match call.name.as_str() {
                self_update::TOOL => self_update::NOT_JUNCTION,
                context_tool::TOOL => context_tool::NOT_JUNCTION,
                pr_tool::TOOL => pr_tool::NOT_JUNCTION,
                _ => commit_tool::NOT_JUNCTION,
            };
            let Some(root) = root else { return call.respond(McpResult::error(not_junction)) };
            if call.name == context_tool::TOOL {
                return call.respond(match context_tool::gather(&reads, &root) {
                    Ok(c) => McpResult::text(context_tool::render(&c)),
                    Err(e) => McpResult::error(e),
                });
            }
            if call.name == self_update::TOOL {
                let directory = call.directory.clone();
                if !self_update::is_checkout(Path::new(&directory)) {
                    return call.respond(McpResult::error(format!("{directory} isn't a Junction checkout.")));
                }
                call.respond(McpResult::text(self_update::reply(&directory)));
                let _ = tx.send(Msg::Build { session: root, directory });
                return;
            }
            if call.name == pr_tool::TOOL {
                let prs = context_tool::open_prs(&reads, &root, &call.directory);
                return match pr_tool::suggest(&call.directory, &root, &call.arguments, &prs, chrono::Utc::now().timestamp()) {
                    Ok(p) => {
                        call.respond(McpResult::text(pr_tool::reply(&p)));
                        let _ = tx.send(Msg::Pr(p));
                    }
                    Err(e) => call.respond(McpResult::error(e)),
                };
            }
            match commit_tool::suggest(&call.directory, &root, &call.arguments, chrono::Utc::now().timestamp()) {
                Ok(c) => {
                    call.respond(McpResult::text(commit_tool::reply(&c)));
                    let _ = tx.send(Msg::Commit(c));
                }
                Err(e) => call.respond(McpResult::error(e)),
            }
        });
        if let Err(e) = spawned {
            crate::log::error(format_args!("junction MCP call thread: {e}"));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_build_is_served_in_a_junction_checkout_only() {
        let names = |dir: &str| tools(dir).0.iter().map(|t| t.name.clone()).collect::<Vec<_>>();
        let here = env!("CARGO_MANIFEST_DIR");
        assert_eq!(names(here), [commit_tool::TOOL, pr_tool::TOOL, context_tool::TOOL, self_update::TOOL]);
        assert!(tools(here).1.contains("install_build"));
        assert_eq!(names("/Users/sam/work/lumen"), [commit_tool::TOOL, pr_tool::TOOL, context_tool::TOOL]);
        assert!(tools("/Users/sam/work/lumen").1.contains("session_context") && tools("/Users/sam/work/lumen").1.contains("suggest_pr"));
    }
}
