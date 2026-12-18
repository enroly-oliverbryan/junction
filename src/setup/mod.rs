//! Setup and Settings. Setup is the whole window on first run (and whenever Jira or GitHub isn't
//! picked): one page with a section per integration. Settings is a dialog over the board
//! afterwards: a sidebar of pages (`SettingsPage`) in groups, with a search over their names and
//! what's on them, and the picked page's sections beside it.

use rune::{Cx, El, ScrollSpec, TextEdit, col, el, row, text};
use rune_kit::{ColorPicker, Dialog, Hsv, Kit, Sidebar, SidebarRow, SortableState, Spinner, Switch, TextInput, glyphs};

use crate::settings::{Settings, valid_project_key};
use crate::sources::github::Account;
use crate::sources::google;
use crate::sources::jira::Site;
use crate::sources::{opencode_install, session_folders};
use crate::sync::Command;
use crate::theme;
use crate::view::button;
use crate::State;

mod appearance;
mod board;
mod chat;
mod checkouts;
mod connections;
mod jira_moves;
mod models;
mod notifications;

use appearance::{code_font_section, theme_section};
use board::columns_section;
use chat::chat_section;
use checkouts::{checkouts_section, session_folders_section};
use connections::{calendar_section, github_section, jira_section, opencode_section};
use models::models_sections;
use notifications::{notify_section, sounds_section};

/// Settings' pages, one per row of its sidebar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SettingsPage {
    #[default]
    Appearance,
    Board,
    Chat,
    Notifications,
    Jira,
    GitHub,
    Calendar,
    OpenCode,
    Checkouts,
    Models,
    Master,
    Automations,
    PrWatch,
    Usage,
    Updates,
}

/// The sidebar's groups, in order: a title and its pages.
const GROUPS: [(&str, &[SettingsPage]); 4] = [
    ("General", &[SettingsPage::Appearance, SettingsPage::Board, SettingsPage::Chat, SettingsPage::Notifications]),
    ("Connections", &[SettingsPage::Jira, SettingsPage::GitHub, SettingsPage::Calendar, SettingsPage::OpenCode]),
    ("Agents", &[SettingsPage::Checkouts, SettingsPage::Models, SettingsPage::Master, SettingsPage::Automations, SettingsPage::PrWatch, SettingsPage::Usage]),
    ("Junction", &[SettingsPage::Updates]),
];

impl SettingsPage {
    fn all() -> impl Iterator<Item = SettingsPage> {
        GROUPS.iter().flat_map(|(_, pages)| pages.iter().copied())
    }

    fn label(self) -> &'static str {
        match self {
            SettingsPage::Appearance => "Appearance",
            SettingsPage::Board => "Board",
            SettingsPage::Chat => "Chat",
            SettingsPage::Notifications => "Notifications",
            SettingsPage::Jira => "Jira",
            SettingsPage::GitHub => "GitHub",
            SettingsPage::Calendar => "Google Calendar",
            SettingsPage::OpenCode => "OpenCode",
            SettingsPage::Checkouts => "Checkouts",
            SettingsPage::Models => "Models",
            SettingsPage::Master => "Master",
            SettingsPage::Automations => "Automations",
            SettingsPage::PrWatch => "PR watching",
            SettingsPage::Usage => "Usage limits",
            SettingsPage::Updates => "Updates",
        }
    }

    /// Its row's key in the sidebar, and its scroll position's.
    fn key(self) -> &'static str {
        match self {
            SettingsPage::Appearance => "appearance",
            SettingsPage::Board => "board",
            SettingsPage::Chat => "chat",
            SettingsPage::Notifications => "notifications",
            SettingsPage::Jira => "jira",
            SettingsPage::GitHub => "github",
            SettingsPage::Calendar => "calendar",
            SettingsPage::OpenCode => "opencode",
            SettingsPage::Checkouts => "checkouts",
            SettingsPage::Models => "models",
            SettingsPage::Master => "master",
            SettingsPage::Automations => "automations",
            SettingsPage::PrWatch => "pr-watching",
            SettingsPage::Usage => "usage",
            SettingsPage::Updates => "updates",
        }
    }

    /// What's on the page, for the sidebar's search: lowercase words beyond its name.
    fn keywords(self) -> &'static str {
        match self {
            SettingsPage::Appearance => "theme light dark accent colour color code font monospace typeface",
            SettingsPage::Board => "columns status statuses jira todo doing waiting release",
            SettingsPage::Chat => "editor open files in links wrap code blocks lines media images video audio gallery suggest next prompt suggestions emoji reactions react auto accept approve permissions",
            SettingsPage::Notifications => "sounds volume permission question run finishes fails events actions errors bell",
            SettingsPage::Jira => "atlassian site project key board type scrum kanban sprints tickets sign in move status transition in progress code review",
            SettingsPage::GitHub => "gh account pull requests cli login",
            SettingsPage::Calendar => "meetings oauth client id secret sign in",
            SettingsPage::OpenCode => "service cli install update version start serve",
            SettingsPage::Checkouts => "repositories repos folders order agents worktree no checkout standalone sessions data purge clean up delete",
            SettingsPage::Models => "providers start agent picker show hide",
            SettingsPage::Master => "coordinator orchestrator agent sessions model",
            SettingsPage::Automations => "schedule scheduled cron interval every daily weekdays recurring jobs approve approval allow list permissions pause resume run now runs cleanup keep",
            SettingsPage::PrWatch => "pull requests github watch wake review feedback comments ci checks failing conflicts rebase merge merged closed pause auto fix",
            SettingsPage::Usage => "claude code codex plan limits",
            SettingsPage::Updates => "version build master restart repository check",
        }
    }

    /// Whether the sidebar lists it under `query` (lowercase, trimmed): every word of the query is
    /// in its name or what's on it.
    fn matches(self, query: &str) -> bool {
        let label = self.label().to_lowercase();
        query.split_whitespace().all(|w| label.contains(w) || self.keywords().contains(w))
    }
}

/// The page Settings shows: the picked one while the search lists it, else the search's first
/// match. None when nothing matches.
fn shown_page(picked: SettingsPage, query: &str) -> Option<SettingsPage> {
    if picked.matches(query) { Some(picked) } else { SettingsPage::all().find(|p| p.matches(query)) }
}

/// Setup's form state: text being typed, open menus, and what the sources reported.
pub struct Form {
    pub project: TextEdit,
    pub google_id: TextEdit,
    pub google_secret: TextEdit,
    pub google_error: Option<String>,
    /// The Google client ID in use (None: none saved).
    pub google_client: Option<String>,
    /// Showing the steps and fields to swap the saved client for another.
    pub replace_client: bool,
    /// The `Select` that's open, by key.
    pub open: Option<String>,
    pub sites: Vec<Site>,
    /// Whether the Jira sign-in may move tickets; None until a connect said, or when it can't tell.
    pub jira_may_write: Option<bool>,
    /// None until `gh` answered.
    pub accounts: Option<Result<Vec<Account>, String>>,
    pub page: SettingsPage,
    /// The sidebar's search.
    pub search: TextEdit,
    /// The accent picker's colour (it keeps the hue through greys, which a hex code can't), and
    /// its hex field.
    pub accent_hsv: Hsv,
    pub accent_hex: TextEdit,
    /// Each checkout's name field, by its index in `Settings::checkouts`.
    pub checkout_names: Vec<TextEdit>,
    /// The checkouts' drag (or keyboard lift) to reorder them.
    pub checkout_order: SortableState,
    /// Why the last folder picked couldn't be added.
    pub checkout_error: Option<String>,
    /// The installed editors, by `open-in` id; None until looked for.
    pub editors: Option<Vec<&'static str>>,
    /// The installed monospace families, by name; None until looked for.
    pub mono_fonts: Option<Vec<String>>,
    /// Settings › Models' filter.
    pub model_filter: TextEdit,
    /// When the accent picker last changed the accent not saved yet: a drag changes it every
    /// frame, so it's saved once the picker rests (`save_accent_if_rested`).
    pub accent_unsaved: Option<std::time::Instant>,
    /// The `opencode` CLI and the newest release; None until looked for.
    pub opencode_cli: Option<opencode_install::Cli>,
    /// An install or update of OpenCode is under way.
    pub opencode_installing: bool,
    /// Why the last install or update didn't take.
    pub opencode_install_error: Option<String>,
    /// What the folders of sessions without a checkout hold; None until read.
    pub session_folders: Option<session_folders::Usage>,
    /// Purge's "are you sure" is open.
    pub confirm_purge: bool,
    /// A purge is under way.
    pub purging: bool,
}

impl Form {
    pub fn new(settings: &Settings) -> Form {
        let mut form = Form {
            project: TextEdit::new(&settings.jira_project),
            google_id: TextEdit::new(""),
            google_secret: TextEdit::new(""),
            google_error: None,
            google_client: None,
            replace_client: false,
            open: None,
            sites: Vec::new(),
            jira_may_write: None,
            accounts: None,
            page: SettingsPage::default(),
            search: TextEdit::new(""),
            accent_hsv: Hsv::new(0.0, 0.0, 0.0),
            accent_hex: TextEdit::new(""),
            checkout_names: checkout_names(settings),
            checkout_order: SortableState::new(),
            checkout_error: None,
            editors: None,
            mono_fonts: None,
            model_filter: TextEdit::new(""),
            accent_unsaved: None,
            opencode_cli: None,
            opencode_installing: false,
            opencode_install_error: None,
            session_folders: None,
            confirm_purge: false,
            purging: false,
        };
        form.show_accent(settings);
        form
    }

    /// Points the accent picker at the accent on screen: the one picked, else the theme's own.
    pub(crate) fn show_accent(&mut self, settings: &Settings) {
        let hsv = Hsv::from_color(theme::kit(&settings.look()).c.bg_accent).keep_hue(self.accent_hsv);
        self.accent_hsv = hsv;
        ColorPicker::sync_hex(&mut self.accent_hex, hsv);
    }
}

fn checkout_names(settings: &Settings) -> Vec<TextEdit> {
    settings.checkouts.iter().map(|c| TextEdit::new(&c.name)).collect()
}
impl State {
    /// Changes the settings, saves them and tells the sync worker.
    pub fn update_settings(&mut self, f: impl FnOnce(&mut Settings)) {
        let before = self.settings.clone();
        f(&mut self.settings);
        if self.settings == before {
            return;
        }
        self.save_settings();
    }

    /// Saves the settings as they are and tells the sync worker.
    pub(crate) fn save_settings(&mut self) {
        self.form.accent_unsaved = None;
        let json = self.settings.to_json();
        self.persist(|db| db.set_setting(crate::settings::STORE_KEY, &json));
        let next = self.settings.clone();
        self.send(Command::Settings(Box::new(next)));
    }

    /// Takes the project key field's text when it's a valid key.
    fn commit_project(&mut self) {
        let key = self.form.project.text.trim().to_ascii_uppercase();
        if valid_project_key(&key) {
            self.update_settings(|s| s.jira_project = key);
        }
    }

    /// Closes Settings (the close button, Escape). Everything else saved as it changed; a project
    /// key still being typed saves now if it's valid, and goes back to the saved one if not.
    pub fn close_settings(&mut self) {
        self.commit_project();
        self.form.project = TextEdit::new(&self.settings.jira_project);
        self.form.open = None;
        self.form.search = TextEdit::new("");
        self.settings_open = false;
    }

    /// Opens Settings on its first page (or brings setup up to date), asking `gh` for its accounts
    /// again. Already open, it stays on its page.
    pub fn open_settings(&mut self) {
        let page = if self.settings_open { self.form.page } else { SettingsPage::default() };
        self.open_settings_at(page);
    }

    /// Opens Settings on `page`.
    pub fn open_settings_at(&mut self, page: SettingsPage) {
        self.form.search = TextEdit::new("");
        self.settings_open = true;
        self.show_settings_page(page);
        self.refresh_setup();
    }

    /// Shows `page` in Settings, from its sidebar.
    fn show_settings_page(&mut self, page: SettingsPage) {
        self.form.page = page;
        self.form.open = None;
        if page == SettingsPage::Models && self.settings.opencode {
            self.send(Command::ListModels);
        }
        if page == SettingsPage::Checkouts {
            self.form.confirm_purge = false;
            self.send(Command::ReadSessionFolders);
        }
    }

    /// Enter in the sidebar's search: its first match becomes the picked page.
    fn take_settings_search(&mut self) {
        let query = self.form.search.text.trim().to_lowercase();
        if let Some(page) = shown_page(self.form.page, &query) {
            self.show_settings_page(page);
        }
    }

    /// What setup shows that isn't pushed by the worker: `gh`'s accounts, OpenCode, the Google client.
    pub fn refresh_setup(&mut self) {
        self.send(Command::GhAccounts);
        self.send(Command::DetectEditors);
        if self.form.mono_fonts.is_none() {
            self.send(Command::DetectMonoFonts);
        }
        if self.settings.opencode && self.agents.models.is_none() {
            self.send(Command::ListModels);
        }
        if self.settings.opencode {
            self.send(Command::CheckOpenCode);
        }
        if !self.form.opencode_installing {
            self.send(Command::CheckOpenCodeCli);
        }
        if crate::live() {
            self.form.google_client = google::client_id();
        }
    }

    fn finish_setup(&mut self) {
        self.commit_project();
        if setup_blocker(self).is_none() {
            // OpenCode is required: setup turns it on.
            self.update_settings(|s| {
                s.onboarded = true;
                s.opencode = true;
            });
            self.settings_open = false;
            self.form.open = None;
        }
    }

}

/// Why setup can't finish yet, if it can't.
fn setup_blocker(s: &State) -> Option<&'static str> {
    if s.settings.jira_site.is_none() {
        Some("Connect Jira to continue")
    } else if !valid_project_key(&s.settings.jira_project) {
        Some("Enter a Jira project key")
    } else if s.settings.github_account.is_none() {
        Some("Pick a GitHub account to continue")
    } else if s.form.opencode_installing {
        Some("Installing OpenCode")
    } else if let Some(cli) = s.form.opencode_cli.as_ref().filter(|c| !c.usable()) {
        Some(if cli.installed.is_some() { "Update OpenCode to continue" } else { "Install OpenCode to continue" })
    } else if s.form.opencode_cli.is_none() {
        Some("Looking for OpenCode")
    } else {
        None
    }
}

/// First-run setup, the whole window: what Junction needs connected, then Finish.
pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    let k = theme::kit(&s.settings.look());
    let c = &k.c;
    let mut layer = Vec::new();
    let heading = col()
        .w_full()
        .gap(6.0)
        .child(text("Set up Junction").font(rune::TextStyle { size: 20.0, weight: 600.0, line_height: 28.0, ..k.ty.ui }).color(c.text_base))
        .child(
            text("Junction needs Jira, GitHub and OpenCode. Calendar is optional, and everything here can be changed later in Settings.")
                .font(k.ty.ui)
                .color(c.text_muted)
                .wrap(),
        );
    // Setup is for what Junction needs: models and updates can wait for Settings.
    let panel = col()
        .key(PANEL)
        .w_full()
        .gap(20.0)
        .child(jira_section(s, &k, &mut layer))
        .child(github_section(s, &k, &mut layer))
        .child(calendar_section(s, &k))
        .child(opencode_section(s, &k))
        .child(crate::usage::settings_section(s, &k));
    let page = col().w_full().max_w(680.0).gap(20.0).child(heading).child(panel).child(footer(s, &k));

    let body = col()
        .key("setup")
        .w_full()
        .h_full()
        .fill(c.bg_base)
        .child(el().w_full().h(cx.titlebar_inset().max(28.0)).window_drag())
        .child(
            col()
                .key("setup-scroll")
                .w_full()
                .grow(1.0)
                .shrink()
                .scroll(ScrollSpec { stick_bottom: false })
                .child(row().w_full().justify_center().px(24.0).pb(32.0).child(page)),
        );
    crate::shortcuts::dialog(s, &k, &mut layer);
    rune_kit::root(body, layer)
}

/// The shown page's sections, in Settings and in setup.
const PANEL: &str = "settings-panel";

/// The Settings dialog's width, and its sidebar's.
const DIALOG_W: f32 = 940.0;
const NAV_W: f32 = 208.0;
/// The height of the dialog under its header; it shrinks in a shorter window.
const DIALOG_BODY_H: f32 = 620.0;

/// The Settings dialog, while open (and setup is done): the sidebar of pages, then the shown
/// page's sections, scrolling. Changes save as they're made, so it has no buttons of its own.
pub fn dialog(s: &State, k: &Kit, layer: &mut Vec<El>) {
    if !s.settings_open || !s.settings.ready() {
        return;
    }
    let c = &k.c;
    let query = s.form.search.text.trim().to_lowercase();
    let shown = shown_page(s.form.page, &query);
    let mut menus = Vec::new();

    let mut search = TextInput::new(&s.form.search).label("Search settings").placeholder("Search").leading_icon(&glyphs::SEARCH).width(None);
    if !s.form.search.text.is_empty() {
        search = search.clear_button();
    }
    let search = search
        .on_edit(|s: &mut State| &mut s.form.search)
        .on_submit(|s: &mut State, _| s.take_settings_search())
        .build(k)
        .key("settings-search");
    let mut nav = Sidebar::new().label("Settings").header_padding(12.0, 8.0).header(search);
    for (group, pages) in GROUPS {
        let rows: Vec<El> = pages
            .iter()
            .filter(|p| p.matches(&query))
            .map(|&p| {
                SidebarRow::new(p.label())
                    .selected(shown == Some(p))
                    .on_select(move |s: &mut State, _| s.show_settings_page(p))
                    .build(k)
                    .key(format!("settings-page-{}", p.key()))
            })
            .collect();
        if !rows.is_empty() {
            // Fainter and smaller than the rows, so a group's title doesn't read as one of them.
            let title = row().w_full().h(26.0).px(8.0).pt(8.0).center_y().role("heading").child(text(group).font(k.ty.small_medium).color(c.text_faint));
            nav = nav.child(col().key(format!("settings-group-{group}")).role("group").label(group).w_full().gap(2.0).pt(6.0).child(title).children(rows));
        }
    }
    if shown.is_none() {
        nav = nav.child(el().w_full().px(8.0).pt(8.0).child(note("No settings match", k)));
    }
    let nav = nav.build(k);

    let panel = col().key(PANEL).w_full().padding(20.0).gap(16.0);
    let panel = match shown {
        Some(p) => panel.children(page(s, p, k, &mut menus)),
        None => panel,
    };
    // Each page keeps its own scroll position.
    let pane = col()
        .key(format!("settings-scroll-{}", shown.map_or("none", SettingsPage::key)))
        .w(0.0)
        .grow(1.0)
        .shrink()
        .h_full()
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(panel);
    let radius = k.metrics.dialog.unwrap_or_else(|| rune_kit::DialogMetrics::kit(k)).radius;
    let body = row()
        .key("settings")
        .w_full()
        .h(DIALOG_BODY_H)
        .shrink()
        .min_h(0.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], c.border_muted)
        .child(el().key("settings-nav").w(NAV_W).h_full().min_h(0.0).child(nav))
        .child(
            row()
                .w(0.0)
                .grow(1.0)
                .shrink()
                .h_full()
                .min_h(0.0)
                .fill(c.bg_base)
                .corners([0.0, 0.0, radius, 0.0])
                .clip_corners([0.0, 0.0, radius, 0.0])
                .child(pane),
        );
    Dialog::new("settings", "Settings")
        .width(DIALOG_W)
        .fit()
        .open(true)
        .close_label("Close settings")
        .on_close(|s: &mut State| s.close_settings())
        .child(body)
        .build(k, layer);
    layer.extend(menus);
}

/// A page's sections.
fn page(s: &State, page: SettingsPage, k: &Kit, layer: &mut Vec<El>) -> Vec<El> {
    match page {
        SettingsPage::Appearance => vec![theme_section(s, k), code_font_section(s, k)],
        SettingsPage::Board => vec![columns_section(s, k, layer)],
        SettingsPage::Chat => vec![chat_section(s, k)],
        SettingsPage::Notifications => vec![notify_section(s, k), sounds_section(s, k)],
        SettingsPage::Jira => vec![jira_section(s, k, layer), jira_moves::moves_section(s, k, layer)],
        SettingsPage::GitHub => vec![github_section(s, k, layer)],
        SettingsPage::Calendar => vec![calendar_section(s, k)],
        SettingsPage::OpenCode => vec![opencode_section(s, k)],
        SettingsPage::Checkouts => vec![checkouts_section(s, k), session_folders_section(s, k, layer)],
        SettingsPage::Models => models_sections(s, k),
        SettingsPage::Master => vec![crate::master::settings_section(s, k, layer)],
        SettingsPage::Automations => crate::automations::settings_sections(s, k),
        SettingsPage::PrWatch => vec![crate::pr_watch::settings_section(s, k)],
        SettingsPage::Usage => vec![crate::usage::settings_section(s, k)],
        SettingsPage::Updates => vec![crate::update::settings_section(s, k)],
    }
}

/// One integration: a title with its state on the right, then its controls.
pub(crate) fn section(key: &str, title: &str, state: Option<(String, rune::Color)>, k: &Kit) -> El {
    let c = &k.c;
    let mut head = row().w_full().center_y().justify_between().child(text(title.to_owned()).font(k.ty.body_medium).color(c.text_base).role("heading"));
    if let Some((label, color)) = state {
        head = head.child(text(label).font(k.ty.small_medium).color(color));
    }
    col()
        .key(key.to_owned())
        .w_full()
        .padding(16.0)
        .gap(14.0)
        .radius(k.radius.md)
        .fill(c.layer_01)
        .border(1.0, c.border_muted)
        .child(head)
}

/// Keeps a button at its own width inside a column.
pub(crate) fn left(e: El) -> El {
    row().child(e)
}

/// A setting's switch, as a row: `label` on the left, the switch at the row's right edge, so a
/// section's switches line up whatever their labels' lengths. The whole row toggles.
pub(crate) fn setting_switch(on: bool, label: impl Into<String>, key: impl Into<String>, k: &Kit, toggle: impl Fn(&mut State) + 'static) -> El {
    Switch::new(on).label(label).on_toggle(toggle).build(k).w_full().justify_between().key(key.into())
}

/// A spinner beside what's under way.
fn busy(msg: &str, k: &Kit) -> El {
    row().gap(8.0).center_y().child(Spinner::new().size(14.0).build(k)).child(note(msg, k))
}

pub(crate) fn note(msg: impl Into<String>, k: &Kit) -> El {
    text(msg.into()).font(k.ty.caption()).color(k.c.text_muted).wrap()
}

pub(crate) fn error(msg: impl Into<String>, k: &Kit) -> El {
    text(msg.into()).font(k.ty.caption()).color(crate::view::red(k)).wrap()
}

/// A shell command to copy, in the code face.
fn command(cmd: &str, k: &Kit) -> El {
    el().px(8.0).py(4.0).radius(k.radius.sm).fill(k.c.layer_02).child(
        text(cmd.to_owned()).font(k.ty.mono).color(k.c.text_base).selectable(true).selection_color(k.selection()),
    )
}

fn toggle(s: &mut State, key: &str) {
    s.form.open = if s.form.open.as_deref() == Some(key) { None } else { Some(key.to_string()) };
}

/// First-run setup's Finish button, with why it can't finish yet.
fn footer(s: &State, k: &Kit) -> El {
    let mut r = row().w_full().center_y().justify_end().gap(12.0);
    let blocker = setup_blocker(s);
    if let Some(why) = blocker {
        r = r.child(note(why, k));
    }
    r.child(button("Finish setup").disabled(blocker.is_some()).on_press(|s: &mut State| s.finish_setup()).build(k).key("finish-setup"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_finds_pages_by_what_is_on_them() {
        let hits = |q: &str| SettingsPage::all().filter(|p| p.matches(q)).collect::<Vec<_>>();
        assert_eq!(hits("").len(), 15, "no query lists every page");
        assert_eq!(hits("orchestrator"), [SettingsPage::Master]);
        assert_eq!(hits("cron"), [SettingsPage::Automations]);
        assert_eq!(hits("conflicts"), [SettingsPage::PrWatch]);
        assert_eq!(hits("accent"), [SettingsPage::Appearance]);
        assert_eq!(hits("volume"), [SettingsPage::Notifications]);
        assert_eq!(hits("usage"), [SettingsPage::Usage]);
        assert!(hits("zzz").is_empty());
        // The picked page stays while it matches; else the first match shows.
        assert_eq!(shown_page(SettingsPage::Models, "model"), Some(SettingsPage::Models));
        assert_eq!(shown_page(SettingsPage::Jira, "model"), Some(SettingsPage::Models));
        assert_eq!(shown_page(SettingsPage::Jira, "zzz"), None);
    }

}
