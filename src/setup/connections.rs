//! Settings' connections, and first-run setup's sections: Jira, GitHub, Google Calendar and
//! OpenCode.

use rune::{El, TextEdit, Tx, col, row, text};
use rune_kit::{Divider, Field, Kit, SegmentedControl, Select, TextInput};

use crate::settings::valid_project_key;
use crate::sources::github::{self, Account};
use crate::sources::google;
use crate::sources::jira::{self, Site};
use crate::sources::opencode_install;
use crate::sync::{Command, Source};
use crate::view::button;
use crate::{SourceStatus, State};

use super::checkouts::checkouts;
use super::{busy, command, error, left, note, section, setting_switch, toggle};

impl State {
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

fn connected(k: &Kit) -> Option<(String, rune::Color)> {
    Some(("Connected".into(), crate::view::green(k)))
}

pub(super) fn jira_section(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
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

pub(super) fn github_section(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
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

pub(super) fn calendar_section(s: &State, k: &Kit) -> El {
    let st = &s.calendar;
    let state = if !s.settings.calendar {
        Some(("Off".into(), k.c.text_faint))
    } else if st.last_ok.is_some() && st.error.is_none() && !st.needs_sign_in {
        connected(k)
    } else {
        Some(("Not connected".into(), k.c.text_faint))
    };
    let on = setting_switch(s.settings.calendar, "Show today's meetings over the board", "calendar-enabled", k, |s: &mut State| s.update_settings(|st| st.calendar = !st.calendar));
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
                .on_press(|_: &mut State, tx: &mut rune::Tx| {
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

pub(super) fn opencode_section(s: &State, k: &Kit) -> El {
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
        return opencode_service(sec, s, k).child(Divider::horizontal().build(k)).child(checkouts(s, k, true));
    }
    let switch = setting_switch(s.settings.opencode, "Connect to OpenCode on this Mac", "opencode-enabled", k, |s: &mut State| {
        s.opencode = None;
        s.update_settings(|st| st.opencode = !st.opencode);
        s.reset_agent_live();
    });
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

/// The service's half of the OpenCode section: starting it and its state.
fn opencode_service(mut sec: El, s: &State, k: &Kit) -> El {
    use crate::sources::opencode::Status;
    let start = setting_switch(s.settings.opencode_start, "Start the service when it isn't running", "opencode-start", k, |s: &mut State| s.update_settings(|st| st.opencode_start = !st.opencode_start));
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
    sec
}
