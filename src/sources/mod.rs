//! One module per integration. Each produces normalised `model` items; the sync worker runs them
//! off the UI thread and writes the results to the store.

pub mod commit_tool;
pub mod git;
pub mod github;
pub mod google;
pub mod jira;
pub mod oauth;
pub mod opencode;
pub mod opencode_live;
pub mod opencode_service;
pub mod shell_env;
pub mod usage;
