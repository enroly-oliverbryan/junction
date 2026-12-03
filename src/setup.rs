//! Setup and Settings: one page with a section per integration. It's the whole window on first
//! run (and whenever Jira or GitHub isn't picked), and the Settings page afterwards, which splits
//! into tabs: Customisation (theme, chat, notifications, sounds, the status-to-column map), Connections
//! (the integrations) and Models.

use rune::{Cx, El, Icon, ScrollSpec, TextEdit, Tx, col, el, icon, row, text};
use rune_kit::{
    ColorPicker, Divider, Field, Hsv, IconButton, IconButtonVariant, Kit, SegmentedControl, Select, Slider,
    SortableItem, SortableList, SortableState, Spinner, Switch, TextInput, glyphs,
};

use crate::model::{Column, DEFAULT_COLUMNS, STATUS_COLUMNS, column_for_status};
use crate::settings::{Checkout, Settings, valid_project_key};
use crate::sources::github::{self, Account};
use crate::sources::google;
use crate::sources::jira::{self, Site};
use crate::sources::opencode_install;
use crate::sync::{Command, Source};
use crate::theme::{self, Appearance, Role, Theme};
use crate::view::button;
use opencode_ui::popup::{self, Item, Menu, MenuButton, PopupHost};
use crate::{SourceStatus, State};

/// The Settings page's tabs. First-run setup has none: it's only connections.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SettingsTab {
    #[default]
    Customisation,
    Connections,
    Models,
}

impl SettingsTab {
    const ALL: [SettingsTab; 3] = [SettingsTab::Customisation, SettingsTab::Connections, SettingsTab::Models];

    fn label(self) -> &'static str {
        match self {
            SettingsTab::Customisation => "Customisation",
            SettingsTab::Connections => "Connections",
            SettingsTab::Models => "Models",
        }
    }
}

/// How long the theme maker's colours rest before they're saved.
const THEME_SAVE_AFTER: std::time::Duration = std::time::Duration::from_millis(400);

/// Six dots: a checkout's handle, dragged to reorder the list.
static GRIP: Icon = Icon {
    name: "junction-grip",
    view: 16.0,
    body: r#"<circle cx="6" cy="4" r="1.1" fill="currentColor"/><circle cx="10" cy="4" r="1.1" fill="currentColor"/><circle cx="6" cy="8" r="1.1" fill="currentColor"/><circle cx="10" cy="8" r="1.1" fill="currentColor"/><circle cx="6" cy="12" r="1.1" fill="currentColor"/><circle cx="10" cy="12" r="1.1" fill="currentColor"/>"#,
};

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
    /// None until `gh` answered.
    pub accounts: Option<Result<Vec<Account>, String>>,
    pub tab: SettingsTab,
    /// The theme maker's colours by `Role`: what each picker shows (it keeps the hue through
    /// greys, which a hex code can't), and its hex field.
    pub theme_hsv: [Hsv; 5],
    pub theme_hex: [TextEdit; 5],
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
    /// When the theme maker last changed a colour not saved yet: a drag changes it every
    /// frame, so it's saved once the pickers rest (`save_theme_if_rested`).
    pub theme_unsaved: Option<std::time::Instant>,
    /// The `opencode` CLI and the newest release; None until looked for.
    pub opencode_cli: Option<opencode_install::Cli>,
    /// An install or update of OpenCode is under way.
    pub opencode_installing: bool,
    /// Why the last install or update didn't take.
    pub opencode_install_error: Option<String>,
}

impl Form {
    pub fn new(settings: &Settings) -> Form {
        Form {
            project: TextEdit::new(&settings.jira_project),
            google_id: TextEdit::new(""),
            google_secret: TextEdit::new(""),
            google_error: None,
            google_client: None,
            replace_client: false,
            open: None,
            sites: Vec::new(),
            accounts: None,
            tab: SettingsTab::default(),
            theme_hsv: [Hsv::new(0.0, 0.0, 0.0); 5],
            theme_hex: std::array::from_fn(|_| TextEdit::new("")),
            checkout_names: checkout_names(settings),
            checkout_order: SortableState::new(),
            checkout_error: None,
            editors: None,
            mono_fonts: None,
            model_filter: TextEdit::new(""),
            theme_unsaved: None,
            opencode_cli: None,
            opencode_installing: false,
            opencode_install_error: None,
        }
        .with_theme(settings.theme.as_ref())
    }

    fn with_theme(mut self, theme: Option<&Theme>) -> Form {
        if let Some(t) = theme {
            self.show_theme(t);
        }
        self
    }

    /// Points the theme maker's pickers at `theme`.
    fn show_theme(&mut self, shown: &Theme) {
        for (i, role) in Role::ALL.into_iter().enumerate() {
            let hsv = Hsv::from_hex(shown.get(role)).unwrap_or(Hsv::new(0.0, 0.0, 0.0)).keep_hue(self.theme_hsv[i]);
            self.theme_hsv[i] = hsv;
            ColorPicker::sync_hex(&mut self.theme_hex[i], hsv);
        }
    }
}

fn checkout_names(settings: &Settings) -> Vec<TextEdit> {
    settings.checkouts.iter().map(|c| TextEdit::new(&c.name)).collect()
}

impl State {
    /// Adds a picked folder as a checkout, named after it. A folder already there isn't added twice.
    pub(crate) fn add_checkout(&mut self, path: std::path::PathBuf) {
        self.form.checkout_error = None;
        if !path.is_dir() {
            self.form.checkout_error = Some(format!("{} isn't a folder", path.display()));
            return;
        }
        let path = path.to_string_lossy().into_owned();
        if self.settings.checkouts.iter().any(|c| c.path == path) {
            self.form.checkout_error = Some(format!("{path} is already a checkout"));
            return;
        }
        self.update_settings(|s| s.checkouts.push(Checkout::at(&path)));
        self.form.checkout_names = checkout_names(&self.settings);
    }

    fn remove_checkout(&mut self, i: usize) {
        if i < self.settings.checkouts.len() {
            self.update_settings(|s| {
                s.checkouts.remove(i);
            });
        }
        self.form.checkout_names = checkout_names(&self.settings);
    }

    /// Moves checkout `from` to `to` (its place once it's out of the list). The order is the one
    /// the Start agent dialog offers them in.
    fn move_checkout(&mut self, from: usize, to: usize) {
        let len = self.settings.checkouts.len();
        if from < len && to < len {
            self.update_settings(|s| {
                let c = s.checkouts.remove(from);
                s.checkouts.insert(to, c);
            });
        }
        self.form.checkout_names = checkout_names(&self.settings);
    }

    /// Takes checkout `i`'s name field. A blank name goes back to the saved one.
    fn rename_checkout(&mut self, i: usize) {
        let Some(edit) = self.form.checkout_names.get(i) else { return };
        let name = edit.text.trim().to_owned();
        if !name.is_empty() && i < self.settings.checkouts.len() {
            self.update_settings(|s| s.checkouts[i].name = name);
        }
        self.form.checkout_names = checkout_names(&self.settings);
    }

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
        self.form.theme_unsaved = None;
        let json = self.settings.to_json();
        self.persist(|db| db.set_setting(crate::settings::STORE_KEY, &json));
        let next = self.settings.clone();
        self.send(Command::Settings(Box::new(next)));
    }

    /// Saves the theme maker's colours once it hasn't changed them for `THEME_SAVE_AFTER`; else
    /// wakes when it will have. From `poll`.
    pub fn save_theme_if_rested(&mut self, tx: &mut rune::Tx) {
        let Some(at) = self.form.theme_unsaved else { return };
        match THEME_SAVE_AFTER.checked_sub(at.elapsed()) {
            Some(left) if !left.is_zero() => tx.wake_after(left),
            _ => self.save_settings(),
        }
    }

    /// Light, Dark or Custom. The first time Custom is picked, it starts from the colours on
    /// screen, so the maker opens on the theme you were looking at.
    pub fn set_appearance(&mut self, appearance: Appearance) {
        let theme = match (&self.settings.theme, appearance) {
            (None, Appearance::Custom) => Some(Theme::from_kit(&theme::kit(&self.settings.look()))),
            (t, _) => t.clone(),
        };
        if let Some(t) = &theme {
            self.form.show_theme(t);
        }
        self.update_settings(|s| {
            s.appearance = appearance;
            s.theme = theme;
        });
    }

    /// One colour from the theme maker's pickers: shown at once, saved once the pickers rest.
    pub(crate) fn set_theme_color(&mut self, role: Role, hsv: Hsv, tx: &mut rune::Tx) {
        self.form.theme_hsv[role.index()] = hsv;
        let mut theme = self.settings.theme.clone().unwrap_or_else(|| Theme::from_kit(&theme::kit(&self.settings.look())));
        theme.set(role, hsv.hex());
        self.settings.appearance = Appearance::Custom;
        self.settings.theme = Some(theme);
        self.form.theme_unsaved = Some(std::time::Instant::now());
        tx.wake_after(THEME_SAVE_AFTER);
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
        self.settings_open = false;
    }

    /// Opens Settings on its first tab (or brings setup up to date), asking `gh` for its accounts
    /// again. Already open, it stays on its tab.
    pub fn open_settings(&mut self) {
        let tab = if self.settings_open { self.form.tab } else { SettingsTab::default() };
        self.open_settings_at(tab);
    }

    /// Opens Settings on `tab`.
    pub fn open_settings_at(&mut self, tab: SettingsTab) {
        self.form.tab = tab;
        self.settings_open = true;
        self.refresh_setup();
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

    /// Jira listed its sites: keep them, and pick the suggested one if none is picked.
    pub fn got_sites(&mut self, sites: Vec<Site>) {
        if self.settings.jira_site.is_none()
            && let Some(site) = jira::default_site(&sites)
        {
            let url = site.url.clone();
            self.update_settings(|s| s.jira_site = Some(url));
        }
        self.form.sites = sites;
    }

    /// `gh` answered: keep its accounts, and pick the active one if none is picked.
    pub fn got_accounts(&mut self, accounts: Result<Vec<Account>, String>) {
        if self.settings.github_account.is_none()
            && let Ok(list) = &accounts
            && let Some(a) = list.first()
        {
            let login = a.login.clone();
            self.update_settings(|s| s.github_account = Some(login));
        }
        self.form.accounts = Some(accounts);
    }

    /// Installs OpenCode 2, or updates the installed CLI to the newest release.
    fn install_opencode(&mut self) {
        self.form.opencode_installing = true;
        self.form.opencode_install_error = None;
        let latest = self.form.opencode_cli.as_ref().and_then(|c| c.latest.clone());
        self.send(Command::InstallOpenCode(latest));
    }

    /// An install or update finished: on success, look at the service again (it may have
    /// restarted onto the new version) and its models.
    pub(crate) fn opencode_installed(&mut self, result: Result<opencode_install::Installed, String>) {
        self.form.opencode_installing = false;
        match result {
            Ok(installed) => {
                let latest = self.form.opencode_cli.take().and_then(|c| c.latest);
                self.form.opencode_cli = Some(opencode_install::Cli { installed: Some(installed), latest });
                if self.settings.opencode {
                    self.opencode = None;
                    self.send(Command::CheckOpenCode);
                    self.send(Command::ListModels);
                }
            }
            Err(e) => {
                self.form.opencode_install_error = Some(e);
                self.send(Command::CheckOpenCodeCli);
            }
        }
    }

    fn save_google_client(&mut self) {
        match google::save_client(&self.form.google_id.text, &self.form.google_secret.text) {
            Ok(signed_in) => {
                self.form.google_client = Some(self.form.google_id.text.trim().to_string());
                self.form.google_id = TextEdit::new("");
                self.form.google_secret = TextEdit::new("");
                self.form.google_error = None;
                self.form.replace_client = false;
                self.calendar.error = None;
                self.send(if signed_in { Command::Sync } else { Command::SignIn(Source::Calendar) });
            }
            Err(e) => self.form.google_error = Some(e.to_string()),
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

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    let k = theme::kit(&s.settings.look());
    let c = &k.c;
    let mut layer = Vec::new();
    let first_run = !s.settings.ready();
    let (title, intro) = if first_run {
        ("Set up Junction", "Junction needs Jira, GitHub and OpenCode. Calendar is optional, and everything here can be changed later in Settings.")
    } else {
        ("Settings", "Changes apply straight away.")
    };

    let heading = col()
        .grow(1.0)
        .shrink()
        .gap(6.0)
        .child(text(title).font(rune::TextStyle { size: 20.0, weight: 600.0, line_height: 28.0, ..k.ty.ui }).color(c.text_base))
        .child(text(intro).font(k.ty.ui).color(c.text_muted).wrap());
    let mut head = row().w_full().items_start().gap(12.0).child(heading);
    if !first_run {
        head = head.child(
            IconButton::new(&glyphs::CLOSE)
                .variant(IconButtonVariant::GhostMuted)
                .label("Close settings")
                .help("Close (Esc)")
                .on_press(|s: &mut State| s.close_settings())
                .build(&k)
                .key("settings-close"),
        );
    }
    let mut page = col().w_full().max_w(680.0).gap(20.0).child(head);
    let tab = if first_run { SettingsTab::Connections } else { s.form.tab };
    if !first_run {
        page = page.child(tabs(tab, &k));
    }
    let panel = col().key(PANEL).w_full().gap(20.0);
    let panel = match tab {
        SettingsTab::Customisation => {
            panel.child(theme_section(s, &k)).child(editor_section(s, &k)).child(notify_section(s, &k)).child(sounds_section(s, &k)).child(columns_section(s, &k, &mut layer))
        }
        SettingsTab::Models => panel.children(models_sections(s, &k)),
        SettingsTab::Connections => panel
            .child(jira_section(s, &k, &mut layer))
            .child(github_section(s, &k, &mut layer))
            .child(calendar_section(s, &k))
            .child(opencode_section(s, &k))
            .child(crate::usage::settings_section(s, &k))
            // Setup is for what Junction needs; updates can wait for Settings.
            .children((!first_run).then(|| crate::update::settings_section(s, &k))),
    };
    page = page.child(panel);
    if first_run {
        page = page.child(footer(s, &k));
    }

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
    // The editor picker's menu.
    layer.extend(popup::view(s, crate::chat::palette(&k)));
    crate::shortcuts::dialog(s, &k, &mut layer);
    rune_kit::root(body, layer)
}

/// The tab's content, which the tabs control.
const PANEL: &str = "settings-panel";

fn tabs(tab: SettingsTab, k: &Kit) -> El {
    let labels = SettingsTab::ALL.map(SettingsTab::label);
    let selected = SettingsTab::ALL.iter().position(|t| *t == tab);
    let mut control = SegmentedControl::new(&labels, selected).label("Settings").as_tabs().fit();
    for i in 0..SettingsTab::ALL.len() {
        control = control.controls(i, PANEL);
    }
    let control = control
        .on_pick(|s: &mut State, i, _| {
            s.form.tab = SettingsTab::ALL[i];
            s.form.open = None;
            if s.form.tab == SettingsTab::Models && s.settings.opencode {
                s.send(Command::ListModels);
            }
        })
        .build(k)
        .key("settings-tabs");
    left(control)
}

/// A sun: the Light theme.
static SUN: rune::Icon = rune::Icon {
    name: "junction-sun",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="2.8" fill="none" stroke="currentColor" stroke-width="1.3"/><path d="M8 1.5V2.8M8 13.2V14.5M1.5 8H2.8M13.2 8H14.5M3.4 3.4L4.3 4.3M11.7 11.7L12.6 12.6M3.4 12.6L4.3 11.7M11.7 4.3L12.6 3.4" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" fill="none"/>"#,
};

/// A crescent moon: the Dark theme.
static MOON: rune::Icon = rune::Icon {
    name: "junction-moon",
    view: 16.0,
    body: r#"<path d="M13.2 9.6A5.5 5.5 0 1 1 6.4 2.8A4.4 4.4 0 0 0 13.2 9.6Z" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round" fill="none"/>"#,
};

/// A painter's palette: the Custom theme.
static PALETTE: rune::Icon = rune::Icon {
    name: "junction-palette",
    view: 16.0,
    body: r#"<path d="M8 2.2C4.8 2.2 2.2 4.7 2.2 7.8C2.2 10.9 4.7 13.8 7.6 13.8C8.6 13.8 9 13.1 8.7 12.3C8.4 11.5 8.8 10.7 9.8 10.7H11.2C12.6 10.7 13.8 9.6 13.8 7.9C13.8 4.7 11.2 2.2 8 2.2Z" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round" fill="none"/><circle cx="5.2" cy="7.6" r="0.95" fill="currentColor"/><circle cx="6.9" cy="5" r="0.95" fill="currentColor"/><circle cx="9.9" cy="5.2" r="0.95" fill="currentColor"/>"#,
};

/// The theme: Light, Dark, or Custom with a picker per colour. Changes apply as they're made.
/// Each is an icon in a square segment, its name its tooltip and accessible name.
fn theme_section(s: &State, k: &Kit) -> El {
    let appearance = s.settings.appearance;
    let selected = Appearance::ALL.iter().position(|a| *a == appearance);
    let icon = |a: Appearance| -> &'static rune::Icon {
        match a {
            Appearance::Light => &SUN,
            Appearance::Dark => &MOON,
            Appearance::Custom => &PALETTE,
        }
    };
    let mut choice = SegmentedControl::new(&Appearance::ALL.map(|_| ""), selected).label("Theme").icons(&Appearance::ALL.map(|a| Some(icon(a))));
    for (i, a) in Appearance::ALL.iter().enumerate() {
        choice = choice.help(i, a.label());
    }
    let choice = choice
        .fit()
        .on_pick(|s: &mut State, i, _| s.set_appearance(Appearance::ALL[i]))
        .build(&crate::view::square_segments(k))
        .key("theme-appearance");
    let mut sec = section("setup-theme", "Theme", None, k).child(left(choice));
    if appearance != Appearance::Custom {
        return sec;
    }
    let mut pickers = row().w_full().flex_wrap().gap(20.0);
    for role in Role::ALL {
        let i = role.index();
        let picker = ColorPicker::new(s.form.theme_hsv[i])
            .label(role.label())
            .size(184.0, 110.0)
            .on_change(move |s: &mut State, hsv, tx| s.set_theme_color(role, hsv, tx))
            .hex_field(&s.form.theme_hex[i], move |s: &mut State| &mut s.form.theme_hex[i])
            .build(k)
            .key(format!("theme-{}", role.key()));
        pickers = pickers.child(picker);
    }
    sec = sec
        .child(note("Window is the detail pane and frame; Panel is the board; Card is cards and these sections. Borders, muted text and the rest come from these.", k))
        .child(pickers);
    if let Some(ratio) = s.settings.theme.as_ref().and_then(Theme::contrast).filter(|r| *r < 4.5) {
        sec = sec.child(error(format!("Text contrast is {ratio:.1}:1 on one of the backgrounds. 4.5:1 or more reads comfortably."), k));
    }
    sec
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
fn left(e: El) -> El {
    row().child(e)
}

/// A built `Switch` as a settings row: its label on the left, the switch at the row's right edge,
/// so a section's switches line up whatever their labels' lengths. The whole row still toggles.
pub(crate) fn switch_row(e: El) -> El {
    e.w_full().justify_between()
}

/// A spinner beside what's under way.
fn busy(msg: &str, k: &Kit) -> El {
    row().gap(8.0).center_y().child(Spinner::new().size(14.0).build(k)).child(note(msg, k))
}

pub(crate) fn note(msg: impl Into<String>, k: &Kit) -> El {
    text(msg.into()).font(k.ty.caption()).color(k.c.text_muted).wrap()
}

fn error(msg: impl Into<String>, k: &Kit) -> El {
    text(msg.into()).font(k.ty.caption()).color(crate::view::red(k)).wrap()
}

/// A shell command to copy, in the code face.
fn command(cmd: &str, k: &Kit) -> El {
    el().px(8.0).py(4.0).radius(k.radius.sm).fill(k.c.layer_02).child(
        text(cmd.to_owned()).font(k.ty.mono).color(k.c.text_base).selectable(true).selection_color(k.selection()),
    )
}

fn connected(k: &Kit) -> Option<(String, rune::Color)> {
    Some(("Connected".into(), crate::view::green(k)))
}

fn jira_section(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let st: &SourceStatus = &s.jira;
    let state = if st.signing_in {
        Some(("Signing in".into(), k.c.text_muted))
    } else if st.error.is_some() {
        // Not "Connected" over an error: the error shows under it.
        Some(("Not syncing".into(), crate::view::red(k)))
    } else if !s.form.sites.is_empty() || st.last_ok.is_some() {
        connected(k)
    } else {
        Some(("Not connected".into(), k.c.text_faint))
    };
    let mut sec = section("setup-jira", "Jira", state, k);
    if let Some(err) = &st.error {
        sec = sec.child(error(err.clone(), k));
    }
    if s.form.sites.is_empty() {
        if st.signing_in {
            return sec.child(busy("Finish signing in to Atlassian in your browser", k));
        }
        if st.needs_sign_in || st.error.is_some() {
            return sec.child(note("Sign in with your Atlassian account. Junction reads Jira through Atlassian's MCP server and keeps the sign-in in your Keychain.", k)).child(left(
                button("Connect Jira").on_press(|s: &mut State| s.send(Command::SignIn(Source::Jira))).build(k).key("jira-sign-in")),
            );
        }
        return sec.child(busy("Connecting to Jira", k));
    }

    // Site: a menu when the account reads more than one.
    let site_label = |site: &Site| site.url.trim_start_matches("https://").to_string();
    let current = s.settings.jira_site.as_deref().and_then(|u| s.form.sites.iter().find(|x| x.url == u)).map(site_label);
    let site = if s.form.sites.len() == 1 {
        text(site_label(&s.form.sites[0])).font(k.ty.ui).color(k.c.text_base)
    } else {
        let labels: Vec<String> = s.form.sites.iter().map(site_label).collect();
        let sites = s.form.sites.clone();
        Select::new("jira-site", &labels)
            .current(current.as_deref())
            .placeholder("Pick a site")
            .label("Atlassian site")
            .open(s.form.open.as_deref() == Some("jira-site"))
            .on_toggle(|s: &mut State| toggle(s, "jira-site"))
            .on_close(|s: &mut State| s.form.open = None)
            .on_choose(move |s: &mut State, label: &str, _: &mut Tx| {
                let url = sites.iter().find(|x| site_label(x) == label).map(|x| x.url.clone());
                s.form.open = None;
                s.update_settings(|st| st.jira_site = url);
            })
            .build(k, layer)
    };
    let project_ok = valid_project_key(s.form.project.text.trim().to_ascii_uppercase().as_str());
    let project = TextInput::new(&s.form.project)
        .label("Project key")
        .placeholder("ENROLY")
        .width(Some(200.0))
        .invalid(!project_ok)
        .on_edit(|s: &mut State| &mut s.form.project)
        .on_submit(|s: &mut State, _| s.commit_project())
        .on_blur(|s: &mut State, _| s.commit_project())
        .build(k)
        .key("jira-project");
    let project_help = if project_ok {
        format!("Tickets come from this project, and pull requests and sessions link to tickets by key ({}-123).", s.form.project.text.trim().to_ascii_uppercase())
    } else {
        "A project key is letters, digits or underscores, starting with a letter".into()
    };
    let board = SegmentedControl::new(&["Scrum", "Kanban"], Some(if s.settings.jira_sprints { 0 } else { 1 }))
        .label("Board type")
        .on_pick(|s: &mut State, i: usize, _: &mut Tx| s.update_settings(|st| st.jira_sprints = i == 0))
        .build(k)
        .key("jira-board");
    sec.child(Field::new().label("Site").control(site).build(k))
        .child(Field::new().label("Project").control(project).suffix(project_help).build(k))
        .child(Field::new().label("Board").control(board).suffix("Scrum shows the project's open sprints. Kanban shows every open ticket in the project.").build(k))
}

fn github_section(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let state = match (&s.form.accounts, &s.settings.github_account) {
        (Some(Ok(list)), Some(a)) if list.iter().any(|x| &x.login == a) => connected(k),
        (None, _) => Some(("Checking".into(), k.c.text_muted)),
        _ => Some(("Not connected".into(), k.c.text_faint)),
    };
    let mut sec = section("setup-github", "GitHub", state, k);
    let retry = || left(button("Check again").on_press(|s: &mut State| s.send(Command::GhAccounts)).build(k).key("gh-retry"));
    match &s.form.accounts {
        None => sec.child(busy("Asking the GitHub CLI for its accounts", k)),
        Some(Err(e)) if e == github::NO_GH => sec
            .child(note("Junction reads pull requests with the GitHub CLI's sign-in. Install it, log in, then check again:", k))
            .child(command("brew install gh", k))
            .child(command("gh auth login", k))
            .child(retry()),
        Some(Err(e)) => sec.child(error(e.clone(), k)).child(note("Log in to github.com with the GitHub CLI, then check again:", k)).child(command("gh auth login", k)).child(retry()),
        Some(Ok(list)) if list.is_empty() => sec
            .child(note("The GitHub CLI isn't logged in to github.com. Log in, then check again:", k))
            .child(command("gh auth login", k))
            .child(retry()),
        Some(Ok(list)) => {
            let labels: Vec<String> = list.iter().map(|a| a.login.clone()).collect();
            let picker = Select::new("gh-account", &labels)
                .current(s.settings.github_account.as_deref())
                .placeholder("Pick an account")
                .label("GitHub account")
                .open(s.form.open.as_deref() == Some("gh-account"))
                .on_toggle(|s: &mut State| toggle(s, "gh-account"))
                .on_close(|s: &mut State| s.form.open = None)
                .on_choose(|s: &mut State, login: &str, _: &mut Tx| {
                    let login = login.to_string();
                    s.form.open = None;
                    s.update_settings(|st| st.github_account = Some(login));
                })
                .build(k, layer);
            if let Some(err) = &s.github.error {
                sec = sec.child(error(err.clone(), k));
            }
            sec.child(
                Field::new()
                    .label("Account")
                    .control(picker)
                    .suffix("Pull requests you wrote, were asked to review or reviewed, from the accounts gh auth login added.")
                    .build(k),
            )
        }
    }
}

/// Google Cloud steps for a Desktop OAuth client, in order.
const GOOGLE_STEPS: [&str; 6] = [
    "In the Google Cloud console, create a project (any name, such as Junction).",
    "Under APIs & Services, Library, enable the Google Calendar API.",
    "Under Google Auth Platform, Branding, set an app name and your email. For Audience, pick Internal if you can (a Workspace account); otherwise External, and add yourself as a test user.",
    "Under Data Access, add the scope …/auth/calendar.events.readonly.",
    "Under Clients, create a client with the application type Desktop app.",
    "Paste its client ID and client secret here.",
];

fn calendar_section(s: &State, k: &Kit) -> El {
    let st = &s.calendar;
    let state = if !s.settings.calendar {
        Some(("Off".into(), k.c.text_faint))
    } else if st.last_ok.is_some() && st.error.is_none() && !st.needs_sign_in {
        connected(k)
    } else {
        Some(("Not connected".into(), k.c.text_faint))
    };
    let on = switch_row(
        Switch::new(s.settings.calendar)
            .label("Show today's meetings over the board")
            .on_toggle(|s: &mut State| s.update_settings(|st| st.calendar = !st.calendar))
            .build(k),
    )
    .key("calendar-enabled");
    let mut sec = section("setup-calendar", "Google Calendar", state, k).child(on);
    if !s.settings.calendar {
        return sec;
    }
    if let Some(id) = &s.form.google_client {
        sec = sec.child(note(format!("Using OAuth client {}", short_client(id)), k));
        if st.signing_in {
            sec = sec.child(note("Finish signing in to Google in your browser", k));
        } else if st.needs_sign_in || st.error.is_some() {
            if let Some(err) = st.error.as_deref().filter(|e| *e != google::NOT_CONFIGURED) {
                sec = sec.child(error(err.to_owned(), k));
            }
            sec = sec.child(left(button("Connect Google Calendar").on_press(|s: &mut State| s.send(Command::SignIn(Source::Calendar))).build(k).key("calendar-sign-in")));
        }
    }
    if s.form.google_client.is_some() && !s.form.replace_client {
        return sec.child(left(
            button("Use a different OAuth client").on_press(|s: &mut State| s.form.replace_client = true).build(k).key("google-replace"),
        ));
    }
    let mut steps = col().gap(6.0);
    for (i, step) in GOOGLE_STEPS.iter().enumerate() {
        steps = steps.child(row().gap(8.0).items_start().child(text(format!("{}.", i + 1)).font(k.ty.small_medium).color(k.c.text_faint).w(16.0)).child(note(*step, k).grow(1.0).shrink().w(0.0)));
    }
    let heading = if s.form.google_client.is_some() { "Use a different OAuth client" } else { "Calendar needs your own Google OAuth client" };
    let id = TextInput::new(&s.form.google_id)
        .label("Client ID")
        .placeholder("…apps.googleusercontent.com")
        .width(None)
        .on_edit(|s: &mut State| &mut s.form.google_id)
        .build(k)
        .key("google-client-id");
    let secret = TextInput::new(&s.form.google_secret)
        .label("Client secret")
        .secure()
        .width(None)
        .on_edit(|s: &mut State| &mut s.form.google_secret)
        .on_submit(|s: &mut State, _| s.save_google_client())
        .build(k)
        .key("google-client-secret");
    sec = sec
        .child(Divider::horizontal().build(k))
        .child(text(heading).font(k.ty.ui_medium).color(k.c.text_base))
        .child(steps)
        .child(left(
            button("Open Google Cloud console")
                .on_press_tx(|_: &mut State, tx| {
                    let _ = tx.open_url("https://console.cloud.google.com/auth/clients");
                })
                .build(k)
                .key("open-google-console")),
        )
        .child(Field::new().label("Client ID").control(id).build(k))
        .child(Field::new().label("Client secret").control(secret).suffix("Stored in your Keychain.").build(k));
    if let Some(err) = &s.form.google_error {
        sec = sec.child(error(err.clone(), k));
    }
    let can_save = !s.form.google_id.text.trim().is_empty() && !s.form.google_secret.text.trim().is_empty();
    sec.child(left(button("Save and connect").disabled(!can_save).on_press(|s: &mut State| s.save_google_client()).build(k).key("google-save")))
}

/// "1234-abc…com" → "1234…" plus its tail, enough to tell clients apart.
fn short_client(id: &str) -> String {
    let head: String = id.chars().take(12).collect();
    if id.chars().count() <= 12 { head } else { format!("{head}…") }
}

fn opencode_section(s: &State, k: &Kit) -> El {
    use crate::sources::opencode::Status;
    // First run: OpenCode is required, so there's no switch and it's treated as on.
    let first_run = !s.settings.ready();
    let on = s.settings.opencode || first_run;
    let cli = s.form.opencode_cli.as_ref();
    let state = match (on, &s.opencode) {
        (false, _) => Some(("Off".into(), k.c.text_faint)),
        _ if s.form.opencode_installing => Some(("Installing".into(), k.c.text_muted)),
        _ if cli.is_some_and(|c| c.installed.is_none()) => Some(("Not installed".into(), crate::view::red(k))),
        _ if cli.is_some_and(|c| !c.usable()) => Some(("Update needed".into(), crate::view::red(k))),
        (true, None) => Some(("Checking".into(), k.c.text_muted)),
        (true, Some(Status::Starting)) => Some(("Starting".into(), k.c.text_muted)),
        (true, Some(Status::Connected { .. })) => connected(k),
        (true, Some(_)) => Some(("Not connected".into(), k.c.text_faint)),
    };
    let mut sec = section("setup-opencode", "OpenCode", state, k);
    if first_run {
        sec = sec.child(note("Junction starts its agents in OpenCode 2, through the service OpenCode Desktop and the CLI share.", k)).child(opencode_cli(s, k));
        if !s.form.opencode_cli.as_ref().is_some_and(opencode_install::Cli::usable) || !s.settings.opencode {
            return sec;
        }
        return opencode_service(sec, s, k);
    }
    let switch = switch_row(
        Switch::new(s.settings.opencode)
            .label("Connect to OpenCode on this Mac")
            .on_toggle(|s: &mut State| {
                s.opencode = None;
                s.update_settings(|st| st.opencode = !st.opencode);
                s.reset_agent_live();
            })
            .build(k),
    )
    .key("opencode-enabled");
    sec = sec.child(switch);
    if !s.settings.opencode {
        return sec.child(note("Uses OpenCode's service on this Mac, the one OpenCode Desktop and the CLI share.", k));
    }
    opencode_service(sec.child(opencode_cli(s, k)), s, k)
}

/// The `opencode` CLI: its version, and Install or Update when it's missing, OpenCode 1 or older
/// than the newest release.
fn opencode_cli(s: &State, k: &Kit) -> El {
    let installing = s.form.opencode_installing;
    let mut out = col().key("opencode-cli").w_full().gap(10.0);
    if let Some(err) = &s.form.opencode_install_error {
        out = out.child(error(err.clone(), k));
    }
    let Some(cli) = &s.form.opencode_cli else {
        return out.child(busy("Looking for the opencode CLI", k));
    };
    let latest = cli.latest.as_deref();
    let (msg, action) = match &cli.installed {
        None => ("OpenCode isn't installed on this Mac. Junction installs it with OpenCode's installer, into ~/.opencode/bin.".to_owned(), Some("Install OpenCode")),
        Some(i) if !cli.usable() => {
            let found = if i.version.is_empty() { "a version it can't read".to_owned() } else { format!("OpenCode {}", i.version) };
            (format!("{} is {found}; Junction needs OpenCode {}.", i.path.display(), opencode_install::REQUIRED_MAJOR), Some("Update OpenCode"))
        }
        Some(i) if cli.outdated() => (format!("OpenCode {} is installed; {} is out. Updating restarts OpenCode's service.", i.version, latest.unwrap_or_default()), Some("Update OpenCode")),
        Some(i) => {
            let newest = if latest.is_some() { ", the newest," } else { "" };
            (format!("OpenCode {}{newest} at {}", i.version, i.path.display()), None)
        }
    };
    if installing {
        let doing = match (&cli.installed, latest) {
            (None, _) => "Installing OpenCode".to_owned(),
            (Some(_), Some(v)) => format!("Updating OpenCode to {v}"),
            (Some(_), None) => "Updating OpenCode".to_owned(),
        };
        return out.child(busy(&doing, k));
    }
    out = out.child(note(msg, k));
    let check = button("Check again")
        .on_press(|s: &mut State| {
            s.form.opencode_cli = None;
            s.form.opencode_install_error = None;
            s.send(Command::CheckOpenCodeCli);
        })
        .build(k)
        .key("opencode-cli-check");
    match action {
        Some(label) => out.child(row().gap(8.0).child(button(label).on_press(|s: &mut State| s.install_opencode()).build(k).key("opencode-install")).child(check)),
        None => out,
    }
}

/// The service's half of the OpenCode section: starting it, its state, and the checkouts.
fn opencode_service(mut sec: El, s: &State, k: &Kit) -> El {
    use crate::sources::opencode::Status;
    let start = switch_row(
        Switch::new(s.settings.opencode_start)
            .label("Start the service when it isn't running")
            .on_toggle(|s: &mut State| s.update_settings(|st| st.opencode_start = !st.opencode_start))
            .build(k),
    )
    .key("opencode-start");
    sec = sec.child(start);
    let retry = || {
        left(
            button("Check again")
                .on_press(|s: &mut State| {
                    s.opencode = None;
                    s.send(Command::CheckOpenCode);
                })
                .build(k)
                .key("opencode-retry"),
        )
    };
    let start_now = || {
        left(
            button("Start the service")
                .on_press(|s: &mut State| {
                    s.opencode = Some(Status::Starting);
                    s.send(Command::StartOpenCode);
                })
                .build(k)
                .key("opencode-start-now"),
        )
    };
    sec = match &s.opencode {
        None => sec.child(busy("Looking for the OpenCode service", k)),
        Some(Status::Starting) => sec.child(busy("Starting OpenCode's service (opencode serve --service)", k)),
        Some(Status::Connected { version, url }) => sec.child(note(format!("The service runs OpenCode {version} at {url}"), k)),
        Some(Status::Unauthorized { url }) => {
            sec = sec.child(error(format!("The service at {url} refused the password in its registration."), k));
            sec.child(note("Restart the service so it registers again:", k)).child(command("opencode serve --service", k)).child(retry())
        }
        Some(Status::NotRunning { url, registered, reason }) => {
            let why = if *registered {
                format!("The registered service at {url} isn't answering: {reason}.")
            } else {
                format!("No OpenCode service is registered, and {url} isn't answering: {reason}.")
            };
            sec.child(note(why, k))
                .child(note(format!("Junction runs opencode serve --service; its output goes to {}.", crate::sources::opencode_service::log_path().display()), k))
                .child(row().gap(8.0).child(start_now()).child(retry()))
        }
    };
    sec.child(Divider::horizontal().build(k)).child(checkouts(s, k))
}

/// The checkouts an agent can start in: a grip, a name field, the path and Remove for each, then
/// Add. A row drags by its grip (or lifts with Space from the keyboard) to a new place in the
/// list, the order the Start agent dialog offers them in.
fn checkouts(s: &State, k: &Kit) -> El {
    let mut list = col()
        .key("checkouts")
        .w_full()
        .gap(10.0)
        .child(text("Checkouts").font(k.ty.ui_medium).color(k.c.text_base))
        .child(note("The local repositories an agent can work in. Starting an agent on a ticket asks which one, in this order: drag a checkout to move it.", k));
    let mut rows = Vec::with_capacity(s.settings.checkouts.len());
    for (i, c) in s.settings.checkouts.iter().enumerate() {
        let Some(edit) = s.form.checkout_names.get(i) else { continue };
        let grip = row().key(format!("checkout-grip-{i}")).size(16.0, 28.0).center().cursor(rune::Cursor::Grab).child(icon(&GRIP, 16.0).color(k.c.icon_muted)).a11y_hidden();
        let name = TextInput::new(edit)
            .label(format!("Name of {}", c.path))
            .width(Some(180.0))
            .on_edit(move |s: &mut State| &mut s.form.checkout_names[i])
            .on_submit(move |s: &mut State, _| s.rename_checkout(i))
            .on_blur(move |s: &mut State, _| s.rename_checkout(i))
            .build(k)
            .key(format!("checkout-name-{i}"));
        let path = text(c.path.clone()).font(k.ty.small).color(k.c.text_muted).truncate().grow(1.0).shrink().w(0.0);
        let remove = IconButton::new(&glyphs::CLOSE)
            .variant(IconButtonVariant::GhostMuted)
            .label(format!("Remove {}", c.name))
            .help("Remove")
            .on_press(move |s: &mut State| s.remove_checkout(i))
            .build(k)
            .key(format!("checkout-remove-{i}"));
        let content = row().key(format!("checkout-{i}")).w_full().center_y().gap(12.0).child(grip).child(name).child(path).child(remove);
        rows.push(SortableItem::new(c.path.clone(), c.name.clone(), content));
    }
    if !rows.is_empty() {
        let sortable = SortableList::new("checkout-list")
            .label("Checkouts")
            .gap(6.0)
            .items(rows)
            .state(&s.form.checkout_order, |s: &mut State| &mut s.form.checkout_order)
            .on_move(|s: &mut State, mv| s.move_checkout(mv.from_index, mv.to_index))
            .build(k);
        list = list.child(sortable);
    }
    if let Some(err) = &s.form.checkout_error {
        list = list.child(error(err.clone(), k));
    }
    let add = button("Add checkout")
        .on_press_tx(|_: &mut State, tx| {
            let options = rune::FileDialogOptions { title: "Choose a checkout".into(), ..Default::default() };
            tx.open_folder(options, |s: &mut State, picked, _| match picked {
                Ok(Some(path)) => s.add_checkout(path),
                Ok(None) => {}
                Err(e) => s.form.checkout_error = Some(e.0),
            });
        })
        .build(k)
        .key("checkout-add");
    list.child(left(add))
}

/// Which app file links in the OpenCode chat open in: the system's default for the file, or one
/// of the editors installed (OpenCode Desktop's list).
/// The editor picker's menu, and its row for the system default.
const EDITOR_MENU: &str = "editor-menu";
const SYSTEM_DEFAULT: &str = "default";

/// The editors Settings offers: the installed ones, and the saved one if it isn't found any more,
/// so the choice reads as it is.
fn editor_ids(s: &State) -> Vec<&'static str> {
    let mut ids: Vec<&'static str> = s.form.editors.clone().unwrap_or_default();
    if let Some(saved) = s.settings.editor.as_deref()
        && let Some(id) = crate::editor::known().find(|id| *id == saved)
        && !ids.contains(&id)
    {
        ids.push(id);
    }
    ids
}

fn editor_label(editor: Option<&str>) -> &'static str {
    editor.map_or("System default", crate::editor::label)
}

/// "Open files in": a button with the chosen editor's icon, opening a menu of the editors with
/// theirs (opencode-ui's drawn menu, as macOS's own can't show app icons). The system default
/// shows Finder's.
fn editor_picker(s: &State, k: &Kit) -> El {
    let current = s.settings.editor.as_deref();
    let open = s.popup().open_at(EDITOR_MENU);
    let label = editor_label(current);
    let ink = k.c.icon_muted;
    let mark = match current {
        Some(id) => crate::editor::mark(Some(id), k.dark).map(|m| rune::icon(m, 16.0)),
        None => Some(rune::icon(&glyphs::FILE, 16.0).color(ink)),
    };
    crate::view::button(label)
        .label_with(move |font, color| {
            row()
                .gap(6.0)
                .center_y()
                .children(mark)
                .child(text(label).font(font).color(color))
                .child(rune::icon(&glyphs::CHEVRON_DOWN, 12.0).color(ink))
        })
        .expanded(open)
        .build(k)
        .key(EDITOR_MENU)
        .label(format!("Open files in {label}"))
        .menu_button(EDITOR_MENU, |s: &mut State, tx: &mut Tx| {
            let current = s.settings.editor.clone();
            let rows = std::iter::once(None).chain(editor_ids(s).into_iter().map(Some)).map(|id| {
                let item = Item::new(id.unwrap_or(SYSTEM_DEFAULT), editor_label(id)).checked(id == current.as_deref());
                match id {
                    Some(id) => item.app_icon(crate::editor::icon_name(id)),
                    None => item.slot_icon(&glyphs::FILE),
                }
            });
            let menu = Menu::new("Open files in").min_width(180.0).items(rows);
            popup::open_drawn(s, menu, EDITOR_MENU, tx, |s: &mut State, picked: Option<&str>, _: &mut Tx| {
                let Some(id) = picked else { return };
                let editor = (id != SYSTEM_DEFAULT).then(|| id.to_owned());
                s.update_settings(|st| st.editor = editor);
            });
        })
}

/// The code font picker's menu, and its row for the bundled OpenMono.
const MONO_MENU: &str = "mono-font-menu";
const BUNDLED_MONO: &str = "bundled";

/// The code fonts Settings offers: the installed monospace families, and the saved one if it
/// isn't installed any more, so the choice reads as it is.
fn mono_fonts(s: &State) -> Vec<String> {
    let mut fonts = s.form.mono_fonts.clone().unwrap_or_default();
    if let Some(saved) = &s.settings.mono_font
        && !fonts.contains(saved)
    {
        fonts.push(saved.clone());
    }
    fonts
}

fn mono_label(font: Option<&str>) -> String {
    font.map_or_else(|| format!("{} (built in)", crate::fonts::FAMILIES.1), str::to_owned)
}

/// "Code font": the family code is set in across the app, from the installed monospace ones.
fn mono_picker(s: &State, k: &Kit) -> El {
    let label = mono_label(s.settings.mono_font.as_deref());
    let ink = k.c.icon_muted;
    let shown = label.clone();
    crate::view::button(&label)
        .label_with(move |font, color| {
            row().gap(6.0).center_y().child(text(shown.clone()).font(font).color(color)).child(rune::icon(&glyphs::CHEVRON_DOWN, 12.0).color(ink))
        })
        .expanded(s.popup().open_at(MONO_MENU))
        .build(k)
        .key(MONO_MENU)
        .label(format!("Code font: {label}"))
        .menu_button(MONO_MENU, |s: &mut State, tx: &mut Tx| {
            let current = s.settings.mono_font.clone();
            let rows = std::iter::once(None).chain(mono_fonts(s).into_iter().map(Some)).map(|font| {
                let checked = font == current;
                Item::new(font.as_deref().unwrap_or(BUNDLED_MONO), mono_label(font.as_deref())).checked(checked)
            });
            let menu = Menu::new("Code font").min_width(220.0).items(rows);
            popup::open_drawn(s, menu, MONO_MENU, tx, |s: &mut State, picked: Option<&str>, _: &mut Tx| {
                let Some(id) = picked else { return };
                let font = (id != BUNDLED_MONO).then(|| id.to_owned());
                s.update_settings(|st| st.mono_font = font);
            });
        })
}

/// A line of code in the code font, as the chat sets it.
const MONO_PREVIEW: &str = "const tags = await TagService.list({ archived: false }); // 0O 1lI {}[]";

fn editor_section(s: &State, k: &Kit) -> El {
    let picker = editor_picker(s, k);
    let mut field = Field::new().label("Open files in").control(picker);
    if s.form.editors.is_none() {
        field = field.suffix("Looking for installed editors.");
    }
    let mut mono = Field::new().label("Code font").control(mono_picker(s, k));
    if s.form.mono_fonts.is_none() {
        mono = mono.suffix("Looking for installed fonts.");
    }
    let preview = text(MONO_PREVIEW).font(k.ty.mono).color(k.c.text_muted).wrap().key("mono-font-preview");
    let wrap = switch_row(
        Switch::new(s.settings.wrap_code)
            .label("Wrap long lines in code blocks")
            .on_toggle(|s: &mut State| {
                s.agents.live.code_wrap.clear();
                s.update_settings(|st| st.wrap_code = !st.wrap_code);
            })
            .build(k),
    )
    .key("wrap-code");
    section("setup-editor", "Chat", None, k)
        .child(field.build(k))
        .child(mono.build(k))
        .child(preview)
        .child(wrap)
        .child(
            switch_row(
                Switch::new(s.settings.prompt_suggestions)
                    .label("Suggest the next prompt")
                    .on_toggle(|s: &mut State| s.update_settings(|st| st.prompt_suggestions = !st.prompt_suggestions))
                    .build(k),
            )
            .key("prompt-suggestions"),
        )
}

/// Settings › Models: which of the service's models the Start agent dialog offers. One section
/// to filter them and reset the switches, then one per provider, each model with its switch.
fn models_sections(s: &State, k: &Kit) -> Vec<El> {
    use crate::sources::opencode::ModelOption;
    const ABOUT: &str = "Which of OpenCode's models the Start agent dialog offers. A model you haven't switched follows OpenCode Desktop's default: each provider's newest models, and OpenCode's free ones.";
    let vis = &s.settings.model_visibility;
    let intro = section("setup-models", "Models", None, k).child(note(ABOUT, k));
    let models = match (&s.settings.opencode, &s.agents.models) {
        (false, _) => return vec![intro.child(note("Turn on OpenCode in Connections to choose its models.", k))],
        (true, None) => return vec![intro.child(busy("Listing OpenCode's models", k))],
        (true, Some(Err(e))) => return vec![intro.child(note(format!("Couldn't list OpenCode's models: {e}"), k))],
        (true, Some(Ok(m))) => &m.list,
    };
    let shown = models.iter().filter(|m| m.shown(vis)).count();
    let filter = TextInput::new(&s.form.model_filter)
        .label("Filter models")
        .placeholder("Filter by name or provider")
        .width(Some(280.0))
        .on_edit(|s: &mut State| &mut s.form.model_filter)
        .build(k)
        .key("model-filter");
    let mut tools = row().w_full().gap(10.0).center_y().child(filter);
    if !vis.is_empty() {
        tools = tools.child(button("Reset to defaults").on_press(|s: &mut State| s.update_settings(|x| x.model_visibility.clear())).build(k).key("models-reset"));
    }
    let intro = section("setup-models", "Models", Some((format!("{shown} of {} shown", models.len()), k.c.text_muted)), k)
        .child(note(ABOUT, k))
        .child(tools);
    let query = s.form.model_filter.text.trim().to_lowercase();
    let matches = |m: &ModelOption| query.is_empty() || [&m.name, &m.choice.id, &m.group].iter().any(|t| t.to_lowercase().contains(&query));
    let mut out = vec![intro];
    let mut groups: Vec<(&str, Vec<&ModelOption>)> = Vec::new();
    for m in models.iter().filter(|m| matches(m)) {
        match groups.iter_mut().find(|(g, _)| *g == m.group) {
            Some((_, list)) => list.push(m),
            None => groups.push((&m.group, vec![m])),
        }
    }
    if groups.is_empty() {
        out.push(section("setup-models-none", "No models match", None, k));
    }
    for (group, list) in groups {
        let on = list.iter().filter(|m| m.shown(vis)).count();
        let all_on = on == list.len();
        let keys: Vec<ModelOption> = list.iter().map(|m| (*m).clone()).collect();
        let provider = list[0].choice.provider.clone();
        let bulk = button(if all_on { "Hide all" } else { "Show all" })
            .on_press(move |s: &mut State| {
                s.update_settings(|x| {
                    for m in &keys {
                        set_model_shown(x, m, !all_on);
                    }
                })
            })
            .build(k)
            .key(format!("models-all-{provider}"));
        let mut sec = section(&format!("setup-models-{provider}"), group, Some((format!("{on} of {} shown", list.len()), k.c.text_muted)), k).child(left(bulk));
        for m in list {
            let on = m.shown(vis);
            let changed = vis.contains_key(&m.key());
            let model = m.clone();
            let switch = Switch::new(on)
                .label(format!("Offer {}", m.name))
                .hide_label()
                .on_toggle(move |s: &mut State| s.update_settings(|x| set_model_shown(x, &model, !on)))
                .build(k)
                .key(format!("model-{}", m.key()));
            let mut name = row().gap(8.0).center_y().child(text(m.name.clone()).font(k.ty.ui).color(k.c.text_base));
            if changed {
                name = name.child(text("changed").font(k.ty.small).color(k.c.text_faint));
            }
            let label = col().grow(1.0).shrink().w(0.0).gap(2.0).child(name).child(text(m.choice.id.clone()).font(k.ty.small).color(k.c.text_faint));
            sec = sec.child(row().key(format!("model-row-{}", m.key())).w_full().center_y().gap(12.0).child(label).child(switch));
        }
        out.push(sec);
    }
    out
}

/// Shows or hides `m` in the Start agent dialog, keeping a switch only where it differs from
/// the default (so the default can still change under it).
fn set_model_shown(x: &mut crate::settings::Settings, m: &crate::sources::opencode::ModelOption, shown: bool) {
    if shown == m.shown_by_default {
        x.model_visibility.remove(&m.key());
    } else {
        x.model_visibility.insert(m.key(), shown);
    }
}

/// Which OpenCode events post a system notification (`notifications.rs`).
fn notify_section(s: &State, k: &Kit) -> El {
    use opencode_feature_notifications::Kind;
    let kinds = [
        (Kind::Permission, "A permission is asked", "notify-permissions"),
        (Kind::Question, "A question is asked", "notify-questions"),
        (Kind::Agent, "A run finishes", "notify-agent"),
        (Kind::Error, "A run fails", "notify-errors"),
    ];
    let mut sec = section("setup-notify", "Notifications", None, k);
    for (kind, label, key) in kinds {
        sec = sec.child(
            switch_row(
                Switch::new(s.settings.notify.get(kind))
                    .label(label)
                    .on_toggle(move |s: &mut State| s.update_settings(|st| st.notify.set(kind, !st.notify.get(kind))))
                    .build(k),
            )
            .key(key),
        );
    }
    sec
}

/// Which groups of sound effects play, and how loud (`sounds.rs`). Turning one on, or letting go
/// of the volume, plays a sample.
fn sounds_section(s: &State, k: &Kit) -> El {
    use crate::sounds::{Group, Sound};
    let groups = [
        (Group::Events, "Events: something needs me, an agent waits or finishes, a meeting's near, an update's ready", Sound::NeedsMe, "sounds-events"),
        (Group::Actions, "Actions: committing, pushing, sending, answering, copying", Sound::Committed, "sounds-actions"),
        (Group::Errors, "Errors: a sync, build, commit or push failing", Sound::Error, "sounds-errors"),
    ];
    let mut sec = section("setup-sounds", "Sounds", None, k);
    for (group, label, sample, key) in groups {
        sec = sec.child(
            switch_row(
                Switch::new(s.settings.sounds.on(group))
                    .label(label)
                    .on_toggle(move |s: &mut State| {
                        s.update_settings(|st| {
                            let on = match group {
                                Group::Events => &mut st.sounds.events,
                                Group::Actions => &mut st.sounds.actions,
                                Group::Errors => &mut st.sounds.errors,
                            };
                            *on = !*on;
                        });
                        s.sound(sample);
                    })
                    .build(k),
            )
            .key(key),
        );
    }
    let volume = s.settings.sounds.volume;
    sec.child(
        Slider::new("sounds-volume", volume)
            .label("Volume")
            .value_text(format!("{:.0}%", volume * 100.0))
            .step(0.05)
            // Saved, and a sample played, once let go.
            .on_change(|s: &mut State, v, done| {
                s.settings.sounds.volume = v;
                if done {
                    s.save_settings();
                    // Whichever groups are on: this is the volume's sample.
                    if crate::live() {
                        crate::sounds::play(Sound::NeedsMe, v);
                    }
                }
            })
            .build(k),
    )
}

/// The statuses to map: every status on the board, plus any with an override.
fn statuses(s: &State) -> Vec<(String, String)> {
    let mut out: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    for t in &s.tickets {
        out.entry(t.status.to_ascii_lowercase()).or_insert_with(|| t.status.clone());
    }
    for status in s.settings.columns.keys() {
        out.entry(status.clone()).or_insert_with(|| title_case(status));
    }
    out.into_iter().collect()
}

fn title_case(s: &str) -> String {
    let mut chars = s.chars();
    chars.next().map(|f| f.to_uppercase().collect::<String>() + chars.as_str()).unwrap_or_default()
}

fn columns_section(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let mut sec = section("setup-columns", "Columns", None, k).child(note(
        "Which column each Jira status goes in. Statuses not listed go by their category: To Do in Todo, Done in Release, the rest in Doing. Only statuses on the board right now are listed.",
        k,
    ));
    let labels: Vec<&str> = STATUS_COLUMNS.iter().map(|c| c.title()).collect();
    let list = statuses(s);
    if list.is_empty() {
        sec = sec.child(note("No tickets on the board yet.", k));
    }
    for (status, display) in list {
        let category = s.tickets.iter().find(|t| t.status.eq_ignore_ascii_case(&status)).map(|t| t.status_category.as_str()).unwrap_or("");
        let current = column_for_status(&status, category, &s.settings.columns);
        let overridden = s.settings.columns.contains_key(&status);
        let key = format!("column-{status}");
        let open_key = key.clone();
        let st = status.clone();
        let picker = Select::new(key.clone(), &labels)
            .current(Some(current.title()))
            .label(format!("Column for {display}"))
            .width(140.0)
            .open(s.form.open.as_deref() == Some(key.as_str()))
            .on_toggle(move |s: &mut State| toggle(s, &open_key))
            .on_close(|s: &mut State| s.form.open = None)
            .on_choose(move |s: &mut State, title: &str, _: &mut Tx| {
                s.form.open = None;
                let Some(col) = STATUS_COLUMNS.iter().copied().find(|c| c.title() == title) else { return };
                let st = st.clone();
                s.update_settings(|x| set_column(x, &st, col));
            })
            .build(k, layer);
        let name = text(display).font(k.ty.ui).color(k.c.text_base);
        let mut left = row().grow(1.0).shrink().w(0.0).gap(8.0).center_y().child(name);
        if overridden {
            left = left.child(text("changed").font(k.ty.small).color(k.c.text_faint));
        }
        sec = sec.child(row().key(format!("status-{status}")).w_full().center_y().gap(12.0).child(left).child(picker));
    }
    if !s.settings.columns.is_empty() {
        sec = sec.child(left(
            button("Reset to defaults").on_press(|s: &mut State| s.update_settings(|x| x.columns.clear())).build(k).key("columns-reset")),
        );
    }
    sec
}

/// Maps a status to a column, dropping the override when it matches the default anyway.
fn set_column(settings: &mut Settings, status: &str, col: Column) {
    settings.columns.remove(status);
    let default = DEFAULT_COLUMNS.iter().find(|(s, _)| *s == status).map(|&(_, c)| c);
    if default != Some(col) {
        settings.columns.insert(status.to_string(), col);
    }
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
    fn column_overrides_drop_when_they_match_the_default() {
        let mut s = Settings::default();
        set_column(&mut s, "code review", Column::Doing);
        assert_eq!(s.columns.get("code review"), Some(&Column::Doing));
        set_column(&mut s, "code review", Column::Waiting);
        assert!(s.columns.is_empty(), "back to the default");
        set_column(&mut s, "parked", Column::Waiting);
        assert_eq!(s.columns.get("parked"), Some(&Column::Waiting));
    }
}
