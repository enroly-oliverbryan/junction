//! Per-user configuration: everything that used to be hardcoded for one person. Stored as one
//! JSON row in the store's `settings` table; secrets (the Google OAuth client) live in the
//! Keychain instead (`sources::google`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::model::Column;
use crate::theme::{Appearance, Look, Theme};

/// The `settings` row this is stored under.
pub const STORE_KEY: &str = "settings";
/// Where the stored settings are copied when some of their fields no longer read.
pub const BACKUP_KEY: &str = "settings.backup";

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
    /// Whose plan limits the toolbar's usage popover reads (`sources::usage`): Claude Code's,
    /// Codex's, both or neither.
    pub usage: Vec<crate::sources::usage::Provider>,
    /// Connect to the local OpenCode service (`sources::opencode`).
    pub opencode: bool,
    /// Start that service when it isn't running (`sources::opencode_service`).
    pub opencode_start: bool,
    /// Local checkouts an agent can start in, in the order added.
    pub checkouts: Vec<Checkout>,
    /// The Start agent dialog's worktree choice, as last started with.
    pub agent_worktree: bool,
    /// The Start agent dialog's model, as last started with. None until a start picked one.
    pub agent_model: Option<ModelChoice>,
    /// The editor file links in the chat open in, by `open-in` app id (`vscode`, `zed`, ...).
    /// None: the system's default app for the file.
    pub editor: Option<String>,
    /// The family code is set in, app-wide: an installed monospace family by name (Settings ›
    /// Customisation › Code font). None: OpenMono, which Junction bundles.
    pub mono_font: Option<String>,
    /// Settings › Models' switches, by `provider/id`: shown (true) or hidden in the Start agent
    /// dialog. A model not here follows OpenCode Desktop's default list (`ModelOption::shown`).
    pub model_visibility: BTreeMap<String, bool>,
    /// Suggest each OpenCode session's next prompt as its run finishes, as the composer's
    /// placeholder (Tab or → takes it). Costs a short generation on the session's model.
    pub prompt_suggestions: bool,
    /// Which OpenCode events post a system notification while Junction isn't focused.
    pub notify: opencode_feature_notifications::Kinds,
    /// Which groups of sound effects play, and how loud (`sounds.rs`).
    pub sounds: crate::sounds::Sounds,
    /// Soft-wrap code blocks in the OpenCode chat (each block's wrap button overrides it).
    pub wrap_code: bool,
    /// Status (lower-case) to column, on top of `model::DEFAULT_COLUMNS`.
    pub columns: BTreeMap<String, Column>,
    /// The board as status columns of cards, or as one list grouped by column.
    pub board: BoardLayout,
    /// The list layout's folded sections. All open until folded.
    pub folded: Vec<Column>,
    /// Show tickets assigned to other people (ones my pull requests name) in the status columns.
    pub show_others: bool,
    /// Setup was finished once. Until then (or while Jira or GitHub isn't picked) the app shows
    /// setup instead of the board.
    pub onboarded: bool,
    /// The main window's UI zoom (⌘= / ⌘- / ⌘0), 1 unzoomed. One of `ZOOM_STEPS`.
    pub zoom: f32,
    /// The calendar widget shows the day's list under the next meeting. Folded until opened.
    pub agenda_open: bool,
    /// The widget lists the sessions under its Sessions header. Open until folded.
    pub sessions_open: bool,
    /// The detail pane's width as last dragged. None until resized.
    pub inspector_width: Option<f32>,
    /// The OpenCode chat pane's width as last dragged. None until resized.
    pub chat_width: Option<f32>,
    /// Light, Dark, or the custom theme below.
    pub appearance: Appearance,
    /// The theme maker's colours, kept while Light or Dark is picked. None until made.
    pub theme: Option<Theme>,
    /// Check Junction's repository for commits on master the installed build doesn't have
    /// (`update.rs`).
    pub updates: bool,
    /// Build those commits as soon as they're found, so the update is a restart away.
    pub update_auto_build: bool,
    /// Junction's repository, for master's updates. None: the one the installed build came from
    /// (kept here once a check finds it).
    pub update_repo: Option<String>,
}

/// How the board lays out its tickets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BoardLayout {
    /// A column of cards per `Column`, side by side.
    #[default]
    Columns,
    /// One list, a section per `Column`, a row per ticket.
    List,
}

impl BoardLayout {
    pub const ALL: [BoardLayout; 2] = [BoardLayout::Columns, BoardLayout::List];

    pub fn label(self) -> &'static str {
        match self {
            BoardLayout::Columns => "Columns",
            BoardLayout::List => "List",
        }
    }
}

/// A local repository checkout an agent can work in.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Checkout {
    pub name: String,
    /// Absolute path.
    pub path: String,
}

impl Checkout {
    /// A checkout named after its folder.
    pub fn at(path: &str) -> Checkout {
        let name = std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_owned());
        Checkout { name, path: path.to_owned() }
    }
}

/// An OpenCode model: its provider (`openai`, `claude-agent`, ...) and its id there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelChoice {
    pub provider: String,
    pub id: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            jira_site: None,
            jira_project: "ENROLY".into(),
            jira_sprints: true,
            github_account: None,
            calendar: false,
            usage: Vec::new(),
            opencode: true,
            opencode_start: true,
            checkouts: Vec::new(),
            agent_worktree: false,
            agent_model: None,
            editor: None,
            mono_font: None,
            model_visibility: BTreeMap::new(),
            wrap_code: true,
            prompt_suggestions: true,
            // As OpenCode Desktop, but a finished run notifies too: agents run while you're elsewhere.
            notify: opencode_feature_notifications::Kinds { agent: true, ..Default::default() },
            sounds: crate::sounds::Sounds::default(),
            columns: BTreeMap::new(),
            board: BoardLayout::default(),
            folded: Vec::new(),
            show_others: false,
            onboarded: false,
            zoom: 1.0,
            agenda_open: false,
            sessions_open: true,
            inspector_width: None,
            chat_width: None,
            appearance: Appearance::default(),
            theme: None,
            updates: true,
            update_auto_build: true,
            update_repo: None,
        }
    }
}

impl Settings {
    pub fn from_json(s: &str) -> Settings {
        Self::parse(s).0
    }

    /// The stored settings, and the fields that no longer read (their defaults are used). A field
    /// that doesn't deserialise (an enum variant renamed, say) costs only itself, not the rest.
    pub fn parse(s: &str) -> (Settings, Vec<String>) {
        let (mut settings, dropped) = match serde_json::from_str::<Settings>(s) {
            Ok(settings) => (settings, Vec::new()),
            Err(_) => Self::field_by_field(s),
        };
        // Before Light/Dark/Custom, a saved theme was the one in use, with three colours.
        let stored = serde_json::from_str::<serde_json::Value>(s).ok();
        // Before Sounds, the Needs me chime had a switch of its own: off turns the events off.
        if let Some(v) = &stored
            && v.get("sounds").is_none()
            && v.get("needs_me_sound") == Some(&serde_json::Value::Bool(false))
        {
            settings.sounds.events = false;
        }
        let had_appearance = stored.is_some_and(|v| v.get("appearance").is_some());
        if settings.theme.is_some() && !had_appearance {
            settings.appearance = Appearance::Custom;
        }
        settings.theme = settings.theme.map(Theme::filled);
        (settings, dropped)
    }

    /// Takes each stored field onto the defaults on its own, keeping the ones that read.
    fn field_by_field(s: &str) -> (Settings, Vec<String>) {
        let Ok(serde_json::Value::Object(stored)) = serde_json::from_str::<serde_json::Value>(s) else {
            return (Settings::default(), vec!["(not a JSON object)".into()]);
        };
        let mut merged = match serde_json::to_value(Settings::default()) {
            Ok(serde_json::Value::Object(m)) => m,
            _ => return (Settings::default(), stored.keys().cloned().collect()),
        };
        let mut dropped = Vec::new();
        for (key, value) in stored {
            let previous = merged.insert(key.clone(), value);
            if serde_json::from_value::<Settings>(serde_json::Value::Object(merged.clone())).is_err() {
                match previous {
                    Some(p) => merged.insert(key.clone(), p),
                    None => merged.remove(&key),
                };
                dropped.push(key);
            }
        }
        let settings = serde_json::from_value(serde_json::Value::Object(merged)).unwrap_or_default();
        (settings, dropped)
    }

    /// What the windows' kits are built from.
    pub fn look(&self) -> Look {
        Look::new(self.appearance, self.theme.as_ref())
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("Settings serialises")
    }

    /// Jira and GitHub are picked and setup was finished: the board can show.
    pub fn ready(&self) -> bool {
        self.onboarded && self.jira_site.is_some() && self.github_account.is_some() && valid_project_key(&self.jira_project)
    }
}

/// The zoom levels ⌘= and ⌘- step through, as a browser's page zoom.
pub const ZOOM_STEPS: [f32; 11] = [0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0];

/// The next zoom step in (`dir` 1) or out (-1) from `zoom`, clamped at the ends. A zoom between
/// steps (an edited settings row) moves to the nearest step in that direction.
pub fn zoom_step(zoom: f32, dir: i32) -> f32 {
    if dir > 0 {
        ZOOM_STEPS.iter().copied().find(|&z| z > zoom + 0.001).unwrap_or(ZOOM_STEPS[ZOOM_STEPS.len() - 1])
    } else {
        ZOOM_STEPS.iter().rev().copied().find(|&z| z < zoom - 0.001).unwrap_or(ZOOM_STEPS[0])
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
    fn a_theme_saved_before_appearance_loads_as_custom() {
        let s = Settings::from_json(r##"{"jira_project":"ENROLY","theme":{"bg":"#101010","fg":"#ffffff","accent":"#ff0000"}}"##);
        assert_eq!(s.appearance, Appearance::Custom);
        assert_eq!(s.jira_project, "ENROLY", "the rest still loads");
        assert_eq!(s.theme.unwrap().window, "#101010");
        assert_eq!(Settings::from_json(r#"{"jira_project":"ENROLY"}"#).appearance, Appearance::Dark);
    }

    #[test]
    fn zoom_steps_clamp_at_the_ends() {
        assert_eq!(zoom_step(1.0, 1), 1.1);
        assert_eq!(zoom_step(1.0, -1), 0.9);
        assert_eq!(zoom_step(2.0, 1), 2.0);
        assert_eq!(zoom_step(0.5, -1), 0.5);
        assert_eq!(zoom_step(1.2, 1), 1.25);
        assert_eq!(zoom_step(1.2, -1), 1.1);
    }

    #[test]
    fn round_trips_and_fills_missing_fields() {
        let mut s = Settings { jira_site: Some("https://x.atlassian.net".into()), ..Settings::default() };
        s.columns.insert("parked".into(), Column::Waiting);
        assert_eq!(Settings::from_json(&s.to_json()), s);
        let old = Settings::from_json(r#"{"jira_project":"ABC"}"#);
        assert_eq!(old.jira_project, "ABC");
        assert!(old.wrap_code, "a missing field takes its default");
        assert_eq!(Settings::from_json("not json"), Settings::default());
    }

    #[test]
    fn a_field_that_no_longer_reads_costs_only_itself() {
        let (s, dropped) = Settings::parse(
            r#"{"jira_project":"ABC","onboarded":true,"board":"grid","columns":{"parked":"Nowhere"},"zoom":1.5}"#,
        );
        assert_eq!(s.jira_project, "ABC");
        assert!(s.onboarded);
        assert_eq!(s.zoom, 1.5);
        assert_eq!(s.board, BoardLayout::Columns);
        assert!(s.columns.is_empty());
        let mut dropped = dropped;
        dropped.sort();
        assert_eq!(dropped, ["board", "columns"]);
        assert!(Settings::parse(r#"{"jira_project":"ABC"}"#).1.is_empty());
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
