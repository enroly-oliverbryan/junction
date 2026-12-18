//! Per-user configuration: everything that used to be hardcoded for one person. Stored as one
//! JSON row in the store's `settings` table; secrets (the Google OAuth client) live in the
//! Keychain instead (`sources::google`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::model::Column;
use crate::theme::{Appearance, Look};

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
    /// Appearance › Code font). None: OpenMono, which Junction bundles.
    pub mono_font: Option<String>,
    /// Settings › Models' switches, by `provider/id`: shown (true) or hidden in the Start agent
    /// dialog and the chat's model picker. A model not here is hidden (`ModelOption::shown`), so
    /// models OpenCode adds later (its free tier changes often) stay off until switched on.
    pub model_visibility: BTreeMap<String, bool>,
    /// `model_visibility` was filled in from OpenCode Desktop's default list, once, from the
    /// first listing of the service's models (`seed_models`).
    pub models_seeded: bool,
    /// Suggest each OpenCode session's next prompt as its run finishes, as the composer's
    /// placeholder (Tab or → takes it). Costs a short generation on the session's model.
    pub prompt_suggestions: bool,
    /// Agents react to my prompts with emoji (`react_tool`, shown by `reactions.rs`). Off, the
    /// `react` tool isn't served, briefings don't mention it and reactions aren't shown.
    pub reactions: bool,
    /// Approve sessions' permissions without asking (`auto_accept.rs`): the default for a
    /// checkout without its own choice.
    pub auto_accept: bool,
    /// Checkouts' own auto-accept choices (⇧⌘A in one of their sessions), by checkout name.
    pub auto_accept_checkouts: BTreeMap<String, bool>,
    /// Which OpenCode events post a system notification while Junction isn't focused.
    pub notify: opencode_feature_notifications::Kinds,
    /// Which groups of sound effects play, and how loud (`sounds.rs`).
    pub sounds: crate::sounds::Sounds,
    /// PR watching (`pr_watch.rs`): whether my open pull requests are watched by default, what
    /// wakes their sessions, and after how many wakes in a row watching pauses.
    pub pr_watch: PrWatch,
    /// Moving my tickets in Jira as work progresses (`sources/jira_moves.rs`).
    pub jira_moves: JiraMoves,
    /// Soft-wrap code blocks in the OpenCode chat (each block's wrap button overrides it).
    pub wrap_code: bool,
    /// Images, video and audio a reply names in inline code, or a tool call saved, drawn as a
    /// gallery in the chat (session-view's media, `transcript_media`). Video and audio load on Play.
    pub transcript_media: bool,
    /// Soft-wrap long lines in the Commit popover's diff (its wrap button).
    pub wrap_diff: bool,
    /// Status (lower-case) to column, on top of `model::DEFAULT_COLUMNS`.
    pub columns: BTreeMap<String, Column>,
    /// The board as status columns of cards, or as one list grouped by column.
    pub board: BoardLayout,
    /// The list layout's folded sections. All open until folded.
    pub folded: Vec<Column>,
    /// Setup was finished once. Until then (or while Jira or GitHub isn't picked) the app shows
    /// setup instead of the board.
    pub onboarded: bool,
    /// The main window's UI zoom (⌘= / ⌘- / ⌘0), 1 unzoomed. One of `ZOOM_STEPS`.
    pub zoom: f32,
    /// The calendar widget shows the day's list under the next meeting. Folded until opened.
    pub agenda_open: bool,
    /// The widget lists the sessions under its Sessions header. Open until folded.
    pub sessions_open: bool,
    /// The widget's Master section lists Master's sessions. Open until folded.
    pub master_open: bool,
    /// The model the Master session is created on (`master/`). None: the Start agent dialog's
    /// last (`agent_model`).
    pub master_model: Option<ModelChoice>,
    /// The widget's Automations section lists automations' latest runs. Open until folded.
    pub automations_open: bool,
    /// Days a finished automation run is kept before cleanup deletes its session
    /// (`sources/automations.rs`). None: kept until deleted.
    pub automation_keep_days: Option<u32>,
    /// The side pane's width (a ticket's detail and its chat) as last dragged. None until
    /// resized. (`inspector_width` and `chat_width`, from when the chat had a pane of its own,
    /// are left to go: the pane is wider now.)
    pub pane_width: Option<f32>,
    /// The review beside the chat (`review/`): its width as last dragged (None until dragged),
    /// its diffs split side by side or unified, whether its file list shows, and whether long
    /// lines wrap (off: they scroll sideways, and the overview rail lines up with the diff, as it
    /// counts rows, not their heights); the file list's width as last dragged (None: the default).
    pub review_width: Option<f32>,
    pub review_split: bool,
    pub review_tree: bool,
    pub review_tree_width: Option<f32>,
    pub review_wrap: bool,
    /// Light or Dark.
    pub appearance: Appearance,
    /// The accent, `#rrggbb`. None: the theme's own.
    pub accent: Option<String>,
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

/// Settings › PR watching (`pr_watch.rs`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PrWatch {
    /// Watch a pull request whose eye was never pressed.
    pub default_on: bool,
    /// What wakes a watched pull request's session: new review feedback, a newly failing check
    /// on its head, and its turning conflicted. A merge or close always does.
    pub feedback: bool,
    pub ci: bool,
    pub conflicts: bool,
    /// Watching pauses after this many wakes in a row with no prompt from me between. 0 never.
    pub pause_after: u32,
}

impl Default for PrWatch {
    fn default() -> Self {
        PrWatch { default_on: true, feedback: true, ci: true, conflicts: true, pause_after: 5 }
    }
}

/// Settings › Jira › Move tickets as work progresses (`sources/jira_moves.rs`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct JiraMoves {
    pub on: bool,
    /// The status a ticket moves to when a session starts on it.
    pub started: String,
    /// The status a ticket moves to when a pull request of mine naming it is ready for review.
    pub ready: String,
}

impl Default for JiraMoves {
    fn default() -> Self {
        JiraMoves { on: false, started: "In Progress".into(), ready: "Code Review".into() }
    }
}

/// Settings › PR watching's choices for `PrWatch::pause_after`, 0 being Never.
pub const PAUSE_STEPS: [u32; 5] = [3, 5, 10, 20, 0];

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
            models_seeded: false,
            wrap_code: true,
            transcript_media: true,
            wrap_diff: false,
            prompt_suggestions: true,
            reactions: true,
            auto_accept: false,
            auto_accept_checkouts: BTreeMap::new(),
            // As OpenCode Desktop, but a finished run notifies too: agents run while you're elsewhere.
            notify: opencode_feature_notifications::Kinds { agent: true, ..Default::default() },
            sounds: crate::sounds::Sounds::default(),
            pr_watch: PrWatch::default(),
            jira_moves: JiraMoves::default(),
            columns: BTreeMap::new(),
            board: BoardLayout::default(),
            folded: Vec::new(),
            onboarded: false,
            zoom: 1.0,
            agenda_open: false,
            sessions_open: true,
            master_open: true,
            master_model: None,
            automations_open: true,
            automation_keep_days: Some(7),
            pane_width: None,
            review_width: None,
            review_split: true,
            review_tree: true,
            review_tree_width: None,
            review_wrap: false,
            appearance: Appearance::default(),
            accent: None,
            updates: true,
            update_auto_build: true,
            update_repo: None,
        }
    }
}

impl Settings {
    /// The settings as `store` has them, defaults where it has none: for threads away from the
    /// UI's copy (the `junction` MCP's calls, a session's first prompt).
    pub fn stored(store: &crate::store::Store) -> Settings {
        store.setting(STORE_KEY).ok().flatten().map(|j| Settings::from_json(&j)).unwrap_or_default()
    }

    /// The first listing of the service's models switches each one not switched yet as OpenCode
    /// Desktop's default list has it (before this, an unswitched model followed that list, so
    /// what was shown stays shown). Only once: models listed later start hidden. An empty
    /// listing (a service still loading its catalogue) waits for the next.
    pub fn seed_models(&mut self, list: &[crate::sources::opencode::ModelOption]) {
        if self.models_seeded || list.is_empty() {
            return;
        }
        for m in list {
            self.model_visibility.entry(m.key()).or_insert(m.shown_by_default);
        }
        self.models_seeded = true;
    }

    pub fn from_json(s: &str) -> Settings {
        Self::parse(s).0
    }

    /// The stored settings, and the fields that no longer read (their defaults are used). A field
    /// that doesn't deserialise (an enum variant renamed, say) costs only itself, not the rest.
    pub fn parse(s: &str) -> (Settings, Vec<String>) {
        let Ok(serde_json::Value::Object(mut stored)) = serde_json::from_str::<serde_json::Value>(s) else {
            return (Settings::default(), vec!["(not a JSON object)".into()]);
        };
        // Before Sounds, the Needs me chime had a switch of its own: off turns the events off.
        let chime_off = !stored.contains_key("sounds") && stored.get("needs_me_sound") == Some(&serde_json::Value::Bool(false));
        from_custom_theme(&mut stored);
        let (mut settings, dropped) = match serde_json::from_value::<Settings>(serde_json::Value::Object(stored.clone())) {
            Ok(settings) => (settings, Vec::new()),
            Err(_) => Self::field_by_field(stored),
        };
        if chime_off {
            settings.sounds.events = false;
        }
        (settings, dropped)
    }

    /// Takes each stored field onto the defaults on its own, keeping the ones that read.
    fn field_by_field(stored: serde_json::Map<String, serde_json::Value>) -> (Settings, Vec<String>) {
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
        Look { appearance: self.appearance, accent: self.accent.clone() }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("Settings serialises")
    }

    /// Jira and GitHub are picked and setup was finished: the board can show.
    pub fn ready(&self) -> bool {
        self.onboarded && self.jira_site.is_some() && self.github_account.is_some() && valid_project_key(&self.jira_project)
    }
}

/// Custom themes (a `theme` of colours, in use when `appearance` was `custom` or, before
/// Light/Dark/Custom, missing) went for an accent: a custom theme in use becomes Light or Dark
/// by its text against its panel, with its accent. A theme kept while Light or Dark was picked
/// is dropped.
fn from_custom_theme(stored: &mut serde_json::Map<String, serde_json::Value>) {
    use serde_json::Value;
    let Some(Value::Object(theme)) = stored.remove("theme") else { return };
    let in_use = match stored.get("appearance") {
        None => true,
        Some(a) => a == "custom",
    };
    if !in_use {
        return;
    }
    let shade = |key: &str| theme.get(key).and_then(Value::as_str).and_then(crate::theme::color).map(|c| c.luminance());
    let light = matches!((shade("fg"), shade("bg")), (Some(fg), Some(bg)) if fg < bg);
    stored.insert("appearance".into(), Value::String(if light { "light" } else { "dark" }.into()));
    if let Some(accent) = theme.get("accent").and_then(Value::as_str).filter(|a| crate::theme::color(a).is_some()) {
        stored.insert("accent".into(), Value::String(accent.to_owned()));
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
    fn the_first_listing_seeds_the_model_switches_and_later_models_start_hidden() {
        let mut models = crate::model_fixtures();
        let mut s = Settings::from_json(r#"{"model_visibility": {"openai/gpt-6.2-astra": false}}"#);
        assert!(!s.models_seeded, "stored before seeding");
        s.seed_models(&[]);
        assert!(!s.models_seeded, "an empty listing waits");
        s.seed_models(&models.list);
        assert!(s.models_seeded);
        let shown = |s: &Settings, list: &[crate::sources::opencode::ModelOption]| list.iter().filter(|m| m.shown(&s.model_visibility)).map(|m| m.choice.id.clone()).collect::<Vec<_>>();
        assert_eq!(shown(&s, &models.list), ["gpt-6.2-sol", "opus", "sonnet", "big-pickle"], "Desktop's list, the switch made kept");

        let mut added = models.list[5].clone();
        added.choice.id = "kestrel-free".into();
        models.list.push(added);
        s.seed_models(&models.list);
        assert!(!shown(&s, &models.list).contains(&"kestrel-free".to_owned()), "a model listed later starts hidden");
    }

    #[test]
    fn a_custom_theme_in_use_becomes_its_appearance_and_accent() {
        let s = Settings::from_json(r##"{"jira_project":"ENROLY","theme":{"bg":"#101010","fg":"#ffffff","accent":"#ff0000"}}"##);
        assert_eq!((s.appearance, s.accent.as_deref()), (Appearance::Dark, Some("#ff0000")), "saved before Light/Dark/Custom");
        assert_eq!(s.jira_project, "ENROLY", "the rest still loads");
        let (s, dropped) = Settings::parse(
            r##"{"appearance":"custom","theme":{"window":"#e9dfcf","bg":"#f6efe3","card":"#fffaf1","fg":"#2b2118","accent":"#1f7a6b"}}"##,
        );
        assert_eq!((s.appearance, s.accent.as_deref()), (Appearance::Light, Some("#1f7a6b")));
        assert!(dropped.is_empty());
        let s = Settings::from_json(r##"{"appearance":"light","theme":{"bg":"#101010","fg":"#ffffff","accent":"#ff0000"}}"##);
        assert_eq!((s.appearance, s.accent), (Appearance::Light, None), "a theme kept while Light was picked goes");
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
