//! The `junction` client MCP the live thread serves on the recorded sessions' folders, its tools
//! taken from the watched families only: `suggest_commit` (`commit_tool`), `suggest_pr`
//! (`pr_tool`), `retract_suggestion` (`retract_tool`), `session_context` (`context_tool`), `tell_master` (`tell_master_tool`) and,
//! while reactions are on, `react` (`react_tool`) everywhere but the master's folder, and
//! `install_build` (`self_update`) in a Junction
//! checkout. The master's folder has the master's tools (`master_tool`) and nothing else.
//! Calls come with the calling session's id from the OpenCode server, which Junction trusts as
//! it trusts the server itself (local, found through its own registration).

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use opencode_kit::client::Server;
use opencode_kit::client_mcp::{ClientMcp, ClientMcpOptions, McpCall, McpResult, McpTool};

use super::{LiveCommand, LiveEvent, Msg, Runner};
use crate::master::busy;
use crate::settings::Settings;
use crate::sources::{commit_tool, context_tool, master_tool, pr_tool, react_tool, retract_tool, self_update, tell_master_tool};
use crate::store::Store;

/// The tools served on `dir`, and the MCP's instructions there; `react` while `reactions` are on.
fn tools(dir: &str, reactions: bool) -> (Vec<McpTool>, String) {
    tools_in(dir, &crate::master::folder::dir(), reactions)
}

/// `tools`, with the master's folder at `master`.
fn tools_in(dir: &str, master: &Path, reactions: bool) -> (Vec<McpTool>, String) {
    if is_master_folder(dir, master) {
        return (master_tool::tools(), master_tool::INSTRUCTIONS.to_owned());
    }
    let mut tools = commit_tool::tools();
    tools.push(pr_tool::tool());
    tools.push(retract_tool::tool());
    tools.push(context_tool::tool());
    tools.push(tell_master_tool::tool());
    let mut instructions = [commit_tool::INSTRUCTIONS, pr_tool::INSTRUCTIONS, retract_tool::INSTRUCTIONS, context_tool::INSTRUCTIONS, tell_master_tool::INSTRUCTIONS].join("\n\n");
    if reactions {
        tools.push(react_tool::tool());
        instructions = format!("{instructions}\n\n{}", react_tool::INSTRUCTIONS);
    }
    if self_update::is_checkout(Path::new(dir)) {
        tools.push(self_update::tool());
        instructions = format!("{instructions}\n\n{}", self_update::INSTRUCTIONS);
    }
    (tools, instructions)
}

fn is_master_folder(dir: &str, master: &Path) -> bool {
    busy::normalise(dir) == busy::normalise(&master.to_string_lossy())
}

/// Junction's store, opened on a call's thread.
fn store(reads: &context_tool::Reads) -> Result<Store, String> {
    let path = reads.store.as_deref().ok_or("Junction's cache isn't on disk.")?;
    Store::open(path).map_err(|e| format!("Junction's cache: {e}"))
}

/// The recorded sessions and the settings, read on a call's thread for `tell_master`.
fn recorded(reads: &context_tool::Reads) -> Result<(Vec<crate::model::AgentSession>, Settings), String> {
    let store = store(reads)?;
    let sessions = store.agent_sessions().map_err(|e| format!("Junction's cache: {e}"))?;
    Ok((sessions, Settings::stored(&store)))
}

/// A `react` call from `root`: its emoji go on the newest of the user's prompts in the session,
/// in the store. That message's id and its reactions now.
fn react(reads: &context_tool::Reads, server: Option<&Server>, root: &str, args: &serde_json::Value) -> Result<(String, Vec<String>), String> {
    let store = store(reads)?;
    let settings = Settings::stored(&store);
    if !settings.reactions {
        return Err(react_tool::NOT_ON.into());
    }
    let server = server.ok_or("OpenCode isn't connected.")?;
    // The newest 200 messages: a long run's steps come after the prompt that started it.
    let messages = server.get_timeout(&format!("/api/session/{root}/message?limit=200&order=desc"), Duration::from_secs(5)).map_err(|e| format!("reading the session's messages: {e}"))?;
    let message = react_tool::latest_prompt(&messages).ok_or(react_tool::NO_PROMPT)?;
    let on = store.reactions_on(&message).map_err(|e| format!("Junction's cache: {e}"))?;
    let all = react_tool::check(args, &settings, &on)?;
    store.set_reactions(root, &message, &all, chrono::Utc::now().timestamp()).map_err(|e| format!("Junction's cache: {e}"))?;
    Ok((message, all))
}

impl Runner {
    /// Serves the `junction` MCP on each folder wanted, and stops serving the rest.
    pub(super) fn serve_folders(&mut self) {
        let gone: Vec<String> = self.mcp.keys().filter(|d| !self.folders.contains(d)).cloned().collect();
        close_later(gone.iter().filter_map(|d| self.mcp.remove(d)).collect());
        let Some(server) = self.server.clone() else { return };
        for dir in &self.folders {
            if !self.mcp.contains_key(dir) {
                let (tools, instructions) = tools(dir, self.reactions);
                let opts = ClientMcpOptions::new(commit_tool::MCP_NAME, dir.clone(), tools).with_instructions(instructions);
                // Calls go through `calls`, whose thread blocks on them: nothing to wake.
                let conn = server.connect_client_mcp_with(opts, self.calls.clone(), Arc::new(|| {}));
                self.mcp.insert(dir.clone(), conn);
            }
        }
    }

    /// A `junction` MCP call from a watched family (a subagent's counts as its root's), answered
    /// on its own thread: `suggest_commit` is checked against git there, `suggest_pr` against
    /// git and the session's pull requests, both stored there, `retract_suggestion` settles
    /// them in the store and tells the UI, `session_context` reads the store, git and Jira
    /// there, `install_build` asks the UI for a build, `tell_master` passes the message to the UI
    /// for the next digest, and the master's tools are answered by `master_tool`, for the
    /// recorded master only, wherever they're called from.
    pub(super) fn call(&mut self, call: McpCall) {
        let master = master_tool::NAMES.contains(&call.name.as_str());
        if !master && ![commit_tool::TOOL, pr_tool::TOOL, retract_tool::TOOL, context_tool::TOOL, self_update::TOOL, tell_master_tool::TOOL, react_tool::TOOL].contains(&call.name.as_str()) {
            let name = call.name.clone();
            return call.respond(McpResult::error(format!("Unknown tool: {name}")));
        }
        let sid = call.session_id.clone().unwrap_or_default();
        let known = self.live.root(&sid).map(str::to_owned);
        let (server, roots, tx, reads) = (self.server.clone(), self.live.roots.clone(), self.stream_tx.clone(), self.reads.clone());
        let live = if master { self.live.snapshot() } else { Vec::new() };
        let spawned = std::thread::Builder::new().name("junction-mcp-call".into()).spawn(move || {
            // A subagent can call before its `session.created` arrives: walk up its parents.
            let root = known.or_else(|| server.as_ref().and_then(|s| root_by_parents(s, &sid, &roots)));
            if master {
                let env = master_tool::Env { reads, server, live };
                let effect = |e: master_tool::Effect| {
                    let _ = tx.send(match e {
                        master_tool::Effect::Stop(session) => Msg::Cmd(LiveCommand::Stop(session)),
                        master_tool::Effect::Reset { choice, reason } => Msg::Emit(LiveEvent::ResetRecommended { choice, reason }),
                        master_tool::Effect::Sessions { seq, sessions } => Msg::Emit(LiveEvent::AgentSessions { seq, sessions }),
                        master_tool::Effect::Acted => Msg::Emit(LiveEvent::MasterActed),
                    });
                };
                let answer = master_tool::handle(&call.name, &call.arguments, root.as_deref(), &env, &effect);
                return call.respond(match answer {
                    Ok(t) => McpResult::text(t),
                    Err(e) => McpResult::error(e),
                });
            }
            if call.name == tell_master_tool::TOOL {
                let checked = recorded(&reads).and_then(|(sessions, settings)| tell_master_tool::check(root.as_deref(), &call.arguments, &sessions, &settings));
                return match (checked, root) {
                    (Ok(message), Some(session)) => {
                        call.respond(McpResult::text(tell_master_tool::REPLY));
                        let _ = tx.send(Msg::Emit(LiveEvent::ToldMaster { session, message }));
                    }
                    (Err(e), _) => call.respond(McpResult::error(e)),
                    (Ok(_), None) => call.respond(McpResult::error(tell_master_tool::NOT_JUNCTION)),
                };
            }
            if call.name == react_tool::TOOL {
                let Some(root) = root else { return call.respond(McpResult::error(react_tool::NOT_JUNCTION)) };
                return match react(&reads, server.as_ref(), &root, &call.arguments) {
                    Ok((message, emoji)) => {
                        call.respond(McpResult::text(react_tool::reply(&emoji)));
                        let _ = tx.send(Msg::Emit(LiveEvent::Reacted { message, emoji }));
                    }
                    Err(e) => call.respond(McpResult::error(e)),
                };
            }
            let not_junction = match call.name.as_str() {
                self_update::TOOL => self_update::NOT_JUNCTION,
                context_tool::TOOL => context_tool::NOT_JUNCTION,
                pr_tool::TOOL => pr_tool::NOT_JUNCTION,
                retract_tool::TOOL => retract_tool::NOT_JUNCTION,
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
            if call.name == retract_tool::TOOL {
                return match store(&reads).and_then(|s| retract_tool::retract(&s, &root, &call.arguments)) {
                    Ok(r) => {
                        call.respond(McpResult::text(r.reply));
                        if !r.commits.is_empty() || r.pr.is_some() {
                            let _ = tx.send(Msg::Emit(LiveEvent::Retracted { commits: r.commits, pr: r.pr }));
                        }
                    }
                    Err(e) => call.respond(McpResult::error(e)),
                };
            }
            // Suggestions are stored here, so the reply has the id `retract_suggestion` takes;
            // without the store on disk, the UI records them.
            if call.name == pr_tool::TOOL {
                let prs = context_tool::open_prs(&reads, &root, &call.directory);
                return match pr_tool::suggest(&call.directory, &root, &call.arguments, &prs, chrono::Utc::now().timestamp()) {
                    Ok(mut p) => {
                        if let Ok(s) = store(&reads) {
                            p.id = s.add_pr(&p).unwrap_or_else(|e| {
                                crate::log::error(format_args!("saving a pull request suggestion: {e}"));
                                0
                            });
                        }
                        call.respond(McpResult::text(pr_tool::reply(&p)));
                        let _ = tx.send(Msg::Pr(p));
                    }
                    Err(e) => call.respond(McpResult::error(e)),
                };
            }
            match commit_tool::suggest(&call.directory, &root, &call.arguments, chrono::Utc::now().timestamp()) {
                Ok(mut c) => {
                    if let Ok(s) = store(&reads) {
                        c.id = s.add_commit(&c).unwrap_or_else(|e| {
                            crate::log::error(format_args!("saving a commit suggestion: {e}"));
                            0
                        });
                    }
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

    const MASTER: &str = "/Users/sam/Library/Application Support/Junction/master";

    fn names(dir: &str) -> Vec<String> {
        tools_in(dir, Path::new(MASTER), false).0.iter().map(|t| t.name.clone()).collect()
    }

    #[test]
    fn install_build_is_served_in_a_junction_checkout_only() {
        let here = env!("CARGO_MANIFEST_DIR");
        assert_eq!(names(here), [commit_tool::TOOL, pr_tool::TOOL, retract_tool::TOOL, context_tool::TOOL, tell_master_tool::TOOL, self_update::TOOL]);
        assert!(tools_in(here, Path::new(MASTER), false).1.contains("install_build"));
        assert_eq!(names("/Users/sam/work/lumen"), [commit_tool::TOOL, pr_tool::TOOL, retract_tool::TOOL, context_tool::TOOL, tell_master_tool::TOOL]);
        let instructions = tools_in("/Users/sam/work/lumen", Path::new(MASTER), false).1;
        assert!(instructions.contains("session_context") && instructions.contains("suggest_pr") && instructions.contains("retract_suggestion") && instructions.contains("tell_master"));
    }

    #[test]
    fn react_is_served_while_reactions_are_on_but_not_to_the_master() {
        let (tools, instructions) = tools_in("/Users/sam/work/lumen", Path::new(MASTER), true);
        assert!(tools.iter().any(|t| t.name == react_tool::TOOL) && instructions.contains("`react`"));
        assert!(!names("/Users/sam/work/lumen").contains(&react_tool::TOOL.to_owned()), "off");
        assert!(tools_in(MASTER, Path::new(MASTER), true).0.iter().all(|t| t.name != react_tool::TOOL));
    }

    #[test]
    fn the_master_folder_has_the_master_tools_and_only_there() {
        assert_eq!(names(MASTER), master_tool::NAMES);
        assert_eq!(names(&format!("{MASTER}/")), master_tool::NAMES, "however the path is written");
        assert!(tools_in(MASTER, Path::new(MASTER), false).1.contains("start_session"));
        for dir in ["/Users/sam/work/lumen", env!("CARGO_MANIFEST_DIR")] {
            let names = names(dir);
            assert!(names.iter().all(|n| !master_tool::NAMES.contains(&n.as_str())), "no master tools in {dir}: {names:?}");
            assert!(names.iter().any(|n| n == tell_master_tool::TOOL), "every other folder can tell the master");
        }
    }
}
