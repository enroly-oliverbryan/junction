//! Per-user configuration: everything that used to be hardcoded for one person. Stored as one
//! JSON row in the store's `settings` table; secrets (the Google OAuth client) live in the
//! Keychain instead (`sources::google`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::model::Column;

/// The `settings` row this is stored under.
pub const STORE_KEY: &str = "settings";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The Atlassian site's URL (`https://enroly.atlassian.net`). None until picked.
    pub jira_site: Option<String>,
    /// The Jira project whose tickets the board shows; also the ticket-key prefix (`ENROLY-123`).
    pub jira_project: String,
    /// Only tickets in the project's open sprints (a Scrum board). Off for Kanban.
    pub jira_sprints: bool,
    /// The `gh` account Junction reads pull requests as. None until picked.
    pub github_account: Option<String>,
    pub calendar: bool,
    pub t3: bool,
    /// The quick note's global shortcut, in Rune's accelerator syntax.
    pub hotkey: String,
    /// Status (lower-case) to column, on top of `model::DEFAULT_COLUMNS`.
    pub columns: BTreeMap<String, Column>,
    /// Setup was finished once. Until then (or while Jira or GitHub isn't picked) the app shows
    /// setup instead of the board.
    pub onboarded: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            jira_site: None,
            jira_project: "ENROLY".into(),
            jira_sprints: true,
            github_account: None,
            calendar: false,
            t3: false,
            hotkey: "ctrl+n".into(),
            columns: BTreeMap::new(),
            onboarded: false,
        }
    }
}

impl Settings {
    pub fn from_json(s: &str) -> Settings {
        serde_json::from_str(s).unwrap_or_default()
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("Settings serialises")
    }

    /// Jira and GitHub are picked and setup was finished: the board can show.
    pub fn ready(&self) -> bool {
        self.onboarded && self.jira_site.is_some() && self.github_account.is_some() && valid_project_key(&self.jira_project)
    }
}

/// A Jira project key: a letter, then letters, digits or underscores (Jira's default rule).
pub fn valid_project_key(key: &str) -> bool {
    let mut chars = key.chars();
    chars.next().is_some_and(|c| c.is_ascii_uppercase()) && chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_fills_missing_fields() {
        let mut s = Settings { jira_site: Some("https://x.atlassian.net".into()), ..Settings::default() };
        s.columns.insert("parked".into(), Column::Waiting);
        assert_eq!(Settings::from_json(&s.to_json()), s);
        let old = Settings::from_json(r#"{"jira_project":"ABC"}"#);
        assert_eq!(old.jira_project, "ABC");
        assert_eq!(old.hotkey, "ctrl+n");
        assert_eq!(Settings::from_json("not json"), Settings::default());
    }

    #[test]
    fn ready_needs_jira_github_and_setup() {
        let mut s = Settings::default();
        assert!(!s.ready());
        s.jira_site = Some("https://x.atlassian.net".into());
        s.github_account = Some("me".into());
        assert!(!s.ready(), "setup not finished");
        s.onboarded = true;
        assert!(s.ready());
        s.jira_project = "bad key".into();
        assert!(!s.ready());
    }

    #[test]
    fn project_keys() {
        assert!(valid_project_key("ENROLY"));
        assert!(valid_project_key("AB_2"));
        assert!(!valid_project_key(""));
        assert!(!valid_project_key("2AB"));
        assert!(!valid_project_key("enroly"));
    }
}
