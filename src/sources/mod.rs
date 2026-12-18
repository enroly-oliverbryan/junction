//! One module per integration. Each produces normalised `model` items; the sync worker runs them
//! off the UI thread and writes the results to the store.

pub mod automations;
pub mod commit_tool;
pub mod context_tool;
pub mod git;
pub mod github;
pub mod google;
pub mod jira;
pub mod jira_moves;
pub mod master_tool;
pub mod oauth;
pub mod opencode;
pub mod opencode_install;
pub mod opencode_live;
pub mod opencode_service;
pub mod pr_tool;
pub mod pr_watch;
pub mod react_tool;
pub mod retract_tool;
pub mod self_update;
pub mod session_folders;
pub mod shell_env;
pub mod skills;
pub mod terminal_tool;
pub mod usage;

use std::time::Duration;

/// How long a connection to a source gets to open.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long one request to GitHub or Google gets, start to finish.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a streamed response (Atlassian's MCP) may go quiet.
const READ_TIMEOUT: Duration = Duration::from_secs(60);

/// The HTTP client for one-shot requests: no request outlives `REQUEST_TIMEOUT`, so a stalled
/// one can't hold up a sync.
pub fn http() -> reqwest::Client {
    reqwest::Client::builder().connect_timeout(CONNECT_TIMEOUT).timeout(REQUEST_TIMEOUT).build().unwrap_or_default()
}

/// The HTTP client for a streamed session (MCP over streamable HTTP): no total deadline, which
/// would cut a long-lived stream, but a quiet one times out.
pub fn http_streaming() -> reqwest::Client {
    reqwest::Client::builder().connect_timeout(CONNECT_TIMEOUT).read_timeout(READ_TIMEOUT).build().unwrap_or_default()
}

/// A path (a branch name, a file path) for a URL: `/` stays, anything outside the unreserved set
/// (a space, `#`, `?`, `%`, non-ASCII) is percent-encoded.
pub fn url_path(path: &str) -> String {
    path.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}
