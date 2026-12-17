//! Junction updating itself, the UI's half (`sources::self_update` is the worker's): the
//! toolbar's update button and its popover, Settings › Updates, and putting the
//! window back as it was after the restart.
//!
//! An update is built from one of two places: master, when a check finds commits the installed
//! build doesn't have (every 30 minutes, built straight away unless that's off), or an agent's
//! folder, when an agent in a Junction checkout calls the `junction` MCP's `install_build`. One
//! build at a time: a new one replaces the one under way. A finished build waits for Restart,
//! which saves what's open (`Restore`) and starts the staged build as Rune's `--apply-update`
//! helper, then quits (`Updates::quit`): the helper swaps the bundle in as Junction exits and
//! opens the new build (`self_update::hand_off`; `scripts/install-app` when that can't run). That
//! build reads `Restore` back and says what it is; a build that didn't start is put back, which
//! the old build, opened again, says instead.

use std::time::{Duration, Instant};

use rune::{El, col, row, text};
use rune_kit::{Kit, Placement, Popover, Spinner};
use serde::{Deserialize, Serialize};

use crate::sounds::Sound;
use crate::sources::self_update::{self, Job, Remote, Source, Staged, Update, Version};
use crate::sync::Command;
use crate::view::{amber, button, green, red};
use crate::State;

/// Where `Restore` is kept between the old build and the new.
const RESTORE_KEY: &str = "update.restore";
/// The installer quits Junction within seconds (it waits up to 10 for the quit, then 15 for the
/// new build): longer, and it stopped first.
const INSTALL_WITHIN: Duration = Duration::from_secs(90);

/// Where a build comes from.
#[derive(Clone, Debug, PartialEq)]
pub enum Origin {
    /// The remote's default branch.
    Master,
    /// An agent's folder (`install_build`), from the recorded root session `session`.
    Session { session: String, directory: String },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Phase {
    /// What it's doing ("Compiling rune-kit").
    Building(String),
    Ready(Staged),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Build {
    pub id: u64,
    pub origin: Origin,
    /// Unix seconds.
    pub started: i64,
    pub phase: Phase,
}

/// What the toolbar says after a restart onto an update.
pub struct Updates {
    /// The running build's revision (None for `cargo run`).
    pub installed: Option<Version>,
    pub remote: Option<Result<Remote, String>>,
    pub checking: bool,
    pub build: Option<Build>,
    /// When Restart started the installer: Junction quits any moment.
    pub installing: Option<Instant>,
    /// The `--apply-update` helper waits on Junction: `poll` quits.
    quit: bool,
    pub open: bool,
    /// The master head last built automatically, so a failed or discarded one isn't built
    /// again on every check.
    auto_built: Option<String>,
    next_id: u64,
}

impl Default for Updates {
    fn default() -> Self {
        Updates {
            installed: self_update::installed(),
            remote: None,
            checking: false,
            build: None,
            installing: None,
            quit: false,
            open: false,
            auto_built: None,
            next_id: 1,
        }
    }
}

impl Updates {
    /// The running build as it reads now: as the last check found master has it
    /// (`Remote::installed_as`, its changes committed or pushed since), else as it was stamped.
    pub fn running(&self) -> Option<&Version> {
        self.remote.as_ref().and_then(|r| r.as_ref().ok()).and_then(|r| r.installed_as.as_ref()).or(self.installed.as_ref())
    }
}

/// What's open when Restart is pressed, for the new build to open again.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Restore {
    /// The revision being installed, and how it reads.
    rev: String,
    label: String,
    /// The ticket whose detail was open.
    selected: Option<String>,
    /// The session whose chat was open, and what was typed in it.
    chat: Option<String>,
    draft: String,
}

impl State {
    /// Asks the worker to check master now.
    pub fn check_updates(&mut self) {
        self.updates.checking = true;
        self.send(Command::Update(Job::Check { repo: self.settings.update_repo.clone() }));
    }

    /// Builds an update from `origin`, in place of the build under way (or ready).
    pub fn start_build(&mut self, origin: Origin) {
        self.cancel_build();
        let id = self.updates.next_id;
        self.updates.next_id += 1;
        let source = match &origin {
            Origin::Master => Source::Master { repo: self.settings.update_repo.clone() },
            Origin::Session { directory, .. } => Source::Folder(directory.clone()),
        };
        if origin == Origin::Master
            && let Some(Ok(r)) = &self.updates.remote
        {
            self.updates.auto_built = Some(r.head.clone());
        }
        self.updates.build = Some(Build { id, origin, started: chrono::Utc::now().timestamp(), phase: Phase::Building("Starting".into()) });
        self.send(Command::Update(Job::Build { id, source }));
    }

    /// Stops the build under way, or forgets the finished one.
    pub fn cancel_build(&mut self) {
        if let Some(b) = self.updates.build.take()
            && matches!(b.phase, Phase::Building(_))
        {
            self.send(Command::Update(Job::Cancel(b.id)));
        }
    }

    /// Restart: saves what's open and hands the staged update to the installer, which quits
    /// Junction and opens the new build.
    pub fn restart_to_update(&mut self) {
        let Some(Build { phase: Phase::Ready(staged), .. }) = &self.updates.build else { return };
        let (dir, version) = (staged.dir.clone(), staged.version.clone());
        let live = &self.agents.live;
        let restore = Restore {
            rev: version.rev.clone(),
            label: version.label(),
            selected: self.selected.clone().filter(|_| self.inspector.is_open()),
            chat: self.pane_chat().map(|a| a.id.clone()).filter(|_| self.inspector.is_open()),
            draft: live.composer.text.clone(),
        };
        let json = serde_json::to_string(&restore).unwrap_or_default();
        self.persist(|db| db.set_setting(RESTORE_KEY, &json));
        self.updates.installing = Some(Instant::now());
        self.updates.open = false;
        self.send(Command::Update(Job::Install(dir)));
    }

    pub fn got_update(&mut self, u: Update) {
        let u_ = &mut self.updates;
        match u {
            Update::Checked(result) => {
                u_.checking = false;
                let found = result.as_ref().ok().map(|r| r.repo.clone());
                // Running an agent's build (another branch, or uncommitted changes), master
                // would replace its work: it's offered, not built.
                // One whose changes are on master since counts as master's.
                let on_branch = |r: &Remote| r.installed_as.as_ref().or(u_.installed.as_ref()).is_some_and(|v| v.branch.as_deref() == Some(r.branch.as_str()) && !v.dirty);
                let auto = result.as_ref().is_ok_and(|r| r.newer() && on_branch(r) && u_.auto_built.as_deref() != Some(r.head.as_str()));
                u_.remote = Some(result);
                // The repository found from the build is kept, so a removed worktree doesn't lose it.
                if self.settings.update_repo.is_none()
                    && let Some(repo) = found
                {
                    self.update_settings(|s| s.update_repo = Some(repo));
                }
                if auto && self.settings.update_auto_build && self.updates.build.is_none() {
                    self.start_build(Origin::Master);
                }
            }
            Update::Step { id, line } => {
                if let Some(Build { phase: phase @ Phase::Building(_), .. }) = u_.build.as_mut().filter(|b| b.id == id) {
                    *phase = Phase::Building(line);
                }
            }
            Update::Built { id, result } => {
                if let Some(b) = u_.build.as_mut().filter(|b| b.id == id) {
                    let sound = if result.is_ok() { Sound::UpdateReady } else { Sound::Error };
                    b.phase = match result {
                        Ok(staged) => Phase::Ready(staged),
                        Err(e) => Phase::Failed(e),
                    };
                    self.sound(sound);
                }
            }
            Update::HandedOff => u_.quit = true,
            Update::Installing(e) => {
                u_.installing = None;
                if let Some(b) = u_.build.as_mut() {
                    b.phase = Phase::Failed(format!("The installer didn't start: {e}"));
                }
                self.sound(Sound::Error);
            }
        }
    }

    /// After a restart onto an update: opens what was open, and says whether the update went
    /// in. From `setup`, once the worker runs.
    pub fn restore_after_update(&mut self) {
        let Some(db) = &self.db else { return };
        let Some(json) = db.setting(RESTORE_KEY).ok().flatten() else { return };
        self.persist(|db| db.delete_setting(RESTORE_KEY));
        let Ok(r) = serde_json::from_str::<Restore>(&json) else { return };
        self.apply_restore(r);
    }

    fn apply_restore(&mut self, r: Restore) {
        if let Some(key) = r.selected.as_deref().filter(|k| self.tickets.iter().any(|t| t.key == *k) && !self.shows_selected(k)) {
            self.select(key);
        }
        if let Some(id) = r.chat.as_deref().filter(|id| self.agents.sessions.iter().any(|s| s.id == *id)) {
            self.open_chat(id);
            self.agents.live.composer = rune::TextEdit::new(&r.draft);
        }
        // A toast says whether the new build went in, or the installer put this one back.
        let went_in = self.updates.installed.as_ref().is_some_and(|v| v.rev == r.rev);
        if went_in {
            let title = self.updates.running().and_then(|v| v.number).map_or_else(|| "Updated".to_owned(), |n| format!("Updated to Version {n}"));
            // The label says more than the title only for a branch's or a dirty build.
            let more = if title.ends_with(&r.label) { String::new() } else { r.label };
            self.toast_succeed(title, more);
        } else {
            self.toast_file(format!("{} didn't start", r.label), "The installer put this build back.", "Open the installer's log", self_update::last_install_log());
        }
    }

    pub(crate) fn open_update_log(&self, path: std::path::PathBuf) {
        crate::editor::open(&crate::editor::Target { path, line: None, column: None }, self.settings.editor.as_deref());
    }
}

/// Gives up on an installer that hasn't quit Junction in `INSTALL_WITHIN`. From `poll`: whether
/// that changed what shows.
pub fn poll(s: &mut State, tx: &mut rune::Tx) -> bool {
    let mut changed = false;
    if std::mem::take(&mut s.updates.quit) {
        tx.quit();
        return false;
    }
    if let Some(at) = s.updates.installing {
        match INSTALL_WITHIN.checked_sub(at.elapsed()) {
            Some(left) if !left.is_zero() => tx.wake_after(left),
            _ => {
                s.updates.installing = None;
                if let Some(b) = s.updates.build.as_mut() {
                    b.phase = Phase::Failed(format!("The installer stopped before restarting Junction. Its output is in {}.", tilde(&self_update::install_log())));
                }
                changed = true;
            }
        }
    }
    changed
}

/// The session a build came from, by its title.
fn session_title(s: &State, session: &str) -> String {
    s.agents.sessions.iter().find(|a| a.id == session).map_or_else(|| session.to_owned(), |a| a.title.clone())
}

/// What the toolbar's update button says when there's something to say: its label, colour and
/// whether a spinner goes beside it.
fn status(s: &State, k: &Kit) -> Option<(String, rune::Color, bool)> {
    let u = &s.updates;
    let c = &k.c;
    let newer = u.remote.as_ref().is_some_and(|r| r.as_ref().is_ok_and(Remote::newer));
    Some(match &u.build {
        _ if u.installing.is_some() => ("Restarting".into(), c.text_muted, true),
        Some(b) => match &b.phase {
            Phase::Building(_) => ("Building update".into(), c.text_muted, true),
            Phase::Ready(_) => ("Restart to update".into(), green(k), false),
            Phase::Failed(_) => ("Update failed".into(), red(k), false),
        },
        None if newer => ("Update available".into(), amber(k), false),
        None if u.checking => ("Checking for updates".into(), c.text_muted, true),
        None if u.open && matches!(u.remote, Some(Err(_))) => ("Couldn't check for updates".into(), red(k), false),
        None => return None,
    })
}

/// "Junction v171": the running build, as the quiet button says it.
fn running_name(u: &Updates) -> String {
    match u.running() {
        Some(Version { number: Some(n), .. }) => format!("Junction v{n}"),
        Some(v) => format!("Junction {}", v.short()),
        None => "Junction (development build)".into(),
    }
}

/// The space the quiet update button has, in window points as last laid out: the toolbar's
/// leading controls' right edge, its trailing controls' left edge, the window's middle and the
/// button's own width (0 until it's been laid out).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Room {
    pub lead_end: f32,
    pub trail_start: f32,
    pub middle: f32,
    pub button_w: f32,
}

impl Room {
    /// Keeps the button off the controls beside it.
    const GAP: f32 = 8.0;

    /// The quiet button, centred in the window, falls between the toolbar's controls. With the
    /// chat and review open the board's toolbar is narrow and the window's middle is past it,
    /// so the button would sit over the side pane's header. Unmeasured, it fits, so it's laid
    /// out and measured.
    pub fn fits(&self) -> bool {
        if self.button_w <= 0.0 || self.trail_start <= 0.0 {
            return true;
        }
        let half = self.button_w / 2.0;
        self.middle - half >= self.lead_end + Self::GAP && self.middle + half <= self.trail_start - Self::GAP
    }
}

/// The toolbar's update button and its popover. With nothing to say, the button names the
/// running build ("Junction v171") and shows only while hovered or its popover is open, and
/// only where it fits between the toolbar's controls (`Room::fits`).
pub fn toolbar_button(s: &State, k: &Kit, layer: &mut Vec<El>) -> Option<El> {
    let u = &s.updates;
    let said = status(s, k);
    let quiet = said.is_none();
    if quiet && !u.open && !s.update_room.fits() {
        return None;
    }
    let (label, color, busy, help) = match said {
        Some((label, color, busy)) => (label.clone(), color, busy, Some(label)),
        // The whole label on hover when there's more to it than the number.
        None => (running_name(u), k.c.text_muted, false, u.running().filter(|v| v.dirty || v.past > 0 || v.number.is_none()).map(Version::label)),
    };
    let kit = k.clone();
    let mut trigger = button(label.clone())
        .label_with(move |font, _| {
            let mut r = row().gap(6.0).center_y();
            if busy {
                r = r.child(Spinner::new().size(12.0).color(color).build(&kit));
            }
            r.child(text(label).font(font).color(color))
        })
        .expanded(u.open)
        .on_press(|s: &mut State| s.updates.open = !s.updates.open);
    if let Some(help) = help {
        trigger = trigger.help(help);
    }
    let trigger = trigger.build(k).key("open-update");
    let wide = crate::theme::popover_kit(k, 200.0, 460.0);
    let pop = Popover::new("update")
        .trigger(trigger)
        .title("Junction updates")
        .label("Junction updates")
        .placement(Placement::Bottom)
        .padding(12.0)
        .child(popover_body(s, k))
        .open(u.open)
        .on_close(|s: &mut State| s.updates.open = false);
    let button = crate::view::popover(pop, &wide, layer);
    if !quiet || u.open {
        return Some(button);
    }
    // Hidden until the pointer comes over the toolbar's middle (or Tab reaches it).
    let measured = rune::el().on_layout(|s: &mut State, r| s.update_room.button_w = r[2]).child(button.group_opacity(0.0, 1.0));
    Some(row().key("update-reveal").hover_group_pointer().px(48.0).h_full().center_y().child(measured))
}

fn small(t: impl Into<String>, k: &Kit) -> El {
    text(t.into()).font(k.ty.small).color(k.c.text_muted).wrap()
}

fn popover_body(s: &State, k: &Kit) -> El {
    let u = &s.updates;
    let c = &k.c;
    let mut body = col().key("update-popover").w(420.0).gap(12.0);
    let installed = u.running().map_or_else(|| "a development build".to_owned(), Version::label);
    body = body.child(row().gap(6.0).child(text("Running").font(k.ty.small).color(c.text_faint)).child(text(installed).font(k.ty.small_medium).color(c.text_base)));
    if let Some(b) = &u.build {
        body = body.child(build_section(s, b, k));
    }
    body.child(master_section(s, k))
}

/// The build under way or done: where it's from, then its progress, its Restart or its error.
fn build_section(s: &State, b: &Build, k: &Kit) -> El {
    let c = &k.c;
    let (from, folder) = match &b.origin {
        Origin::Master => match &s.updates.remote {
            Some(Ok(r)) => (remote_label(r), None),
            _ => ("master".into(), None),
        },
        Origin::Session { session, directory } => (session_title(s, session), Some(tilde(std::path::Path::new(directory)))),
    };
    let mut sec = col().key("update-build").w_full().gap(8.0).padding(10.0).radius(k.radius.md).fill(c.layer_02).child(
        row().gap(6.0).child(text("Build of").font(k.ty.small).color(c.text_faint)).child(text(from).font(k.ty.small_medium).color(c.text_base).truncate().shrink().min_w(0.0)),
    );
    if let Some(folder) = folder {
        sec = sec.child(text(folder).font(k.ty.small).color(c.text_faint).truncate());
    }
    match &b.phase {
        Phase::Building(step) => {
            let mins = (s.now - b.started).max(0) / 60;
            let took = if mins > 0 { format!(" · {mins}m") } else { String::new() };
            sec = sec
                .child(row().gap(8.0).center_y().child(Spinner::new().size(12.0).build(k)).child(text(format!("{step}{took}")).font(k.ty.small).color(c.text_muted).truncate().shrink().min_w(0.0)))
                .child(row().gap(8.0).child(
                    button("Cancel").on_press(|s: &mut State| s.cancel_build()).build(k).key("update-cancel"),
                ));
        }
        Phase::Ready(staged) => {
            sec = sec
                .child(small(format!("{} is built. Restart to switch to it: what's open in Junction opens again, and agents keep running.", staged.version.label()), k))
                .child(row().gap(8.0).child(
                    button(if s.updates.installing.is_some() { "Restarting" } else { "Restart now" })
                        .disabled(s.updates.installing.is_some())
                        .on_press(|s: &mut State| s.restart_to_update())
                        .build(k)
                        .key("update-restart"),
                ).child(button("Discard").disabled(s.updates.installing.is_some()).on_press(|s: &mut State| s.cancel_build()).build(k).key("update-discard")));
        }
        Phase::Failed(e) => {
            let origin = b.origin.clone();
            sec = sec
                // Scrolled in its 160pt: a capped text alone overflows onto the buttons.
                .child(
                    col().key("update-error").w_full().max_h(160.0).scroll(rune::ScrollSpec { stick_bottom: false }).child(
                        text(e.clone()).font(rune::TextStyle { size: 11.0, line_height: 16.0, ..k.ty.mono }).color(red(k)).wrap().selectable(true).selection_color(k.selection()),
                    ),
                )
                .child(
                    row()
                        .gap(8.0)
                        .child(button("Open the build log").on_press(|s: &mut State| s.open_update_log(self_update::build_log())).build(k).key("update-build-log"))
                        .child(button("Try again").on_press(move |s: &mut State| s.start_build(origin.clone())).build(k).key("update-retry"))
                        .child(button("Dismiss").on_press(|s: &mut State| s.cancel_build()).build(k).key("update-dismiss")),
                );
        }
    }
    sec
}

/// Master's head: "Version 172", else "master @ 4b1e9a0".
fn remote_label(r: &Remote) -> String {
    match r.version {
        Some(v) => format!("Version {v}"),
        None => format!("{} @ {}", r.branch, &r.head[..r.head.len().min(7)]),
    }
}

/// Master against the running build, with Check now and Build.
fn master_section(s: &State, k: &Kit) -> El {
    let u = &s.updates;
    let c = &k.c;
    let mut sec = col().key("update-master").w_full().gap(8.0);
    let building_master = u.build.as_ref().is_some_and(|b| b.origin == Origin::Master);
    match &u.remote {
        None if u.checking => sec = sec.child(row().gap(8.0).center_y().child(Spinner::new().size(12.0).build(k)).child(small("Checking master", k))),
        None => sec = sec.child(small(if s.settings.updates { "Master hasn't been checked yet." } else { "Checking master is off in Settings › Updates." }, k)),
        Some(Err(e)) => sec = sec.child(text(format!("Couldn't check master: {e}")).font(k.ty.small).color(red(k)).wrap()),
        Some(Ok(r)) => {
            let commits = |n: u32| if n == 1 { "1 commit".to_owned() } else { format!("{n} commits") };
            let head = match (r.ahead, r.version) {
                (Some(0), _) => format!("Up to date with {}.", r.branch),
                (Some(n), Some(v)) => format!("Version {v} is on {}: {} this build doesn't have.", r.branch, commits(n)),
                (Some(n), None) => format!("{} has {} this build doesn't.", r.branch, commits(n)),
                (None, _) => format!("{} is at {}; this build's commit isn't in {}.", r.branch, remote_label(r), r.repo),
            };
            sec = sec.child(text(head).font(k.ty.small_medium).color(c.text_base).wrap());
            let more = r.ahead.map_or(0, |n| n as usize).saturating_sub(r.subjects.len());
            for subject in &r.subjects {
                sec = sec.child(row().gap(6.0).child(text("•").font(k.ty.small).color(c.text_faint)).child(text(subject.clone()).font(k.ty.small).color(c.text_muted).truncate().shrink().min_w(0.0)));
            }
            if more > 0 {
                sec = sec.child(small(format!("and {more} more"), k));
            }
            sec = sec.child(small(format!("Checked {}", crate::view::synced_at(r.checked_at, s.now)), k));
        }
    }
    let can_build = !building_master && u.remote.as_ref().is_some_and(|r| r.as_ref().is_ok_and(|r| r.newer() || r.ahead.is_none()));
    let mut actions = row().gap(8.0).child(
        button(if u.checking { "Checking" } else { "Check now" }).disabled(u.checking).on_press(|s: &mut State| s.check_updates()).build(k).key("update-check"),
    );
    if can_build {
        actions = actions.child(button("Build master").on_press(|s: &mut State| s.start_build(Origin::Master)).build(k).key("update-build-master"));
    }
    sec.child(actions)
}

/// Settings › Updates.
pub fn settings_section(s: &State, k: &Kit) -> El {
    let installed = s.updates.running().map_or_else(|| "Development build".to_owned(), Version::label);
    let mut sec = crate::setup::section("setup-updates", "Updates", Some((installed, k.c.text_muted)), k).child(crate::setup::note(
        "Junction builds updates in the background and installs one when you press Restart. Agents working on Junction offer their changes the same way, with the junction MCP's install_build.",
        k,
    ));
    let check = crate::setup::setting_switch(s.settings.updates, "Check master for updates", "updates-enabled", k, |s: &mut State| s.update_settings(|st| st.updates = !st.updates));
    sec = sec.child(check);
    if s.settings.updates {
        let auto = crate::setup::setting_switch(s.settings.update_auto_build, "Build new commits straight away", "updates-auto-build", k, |s: &mut State| s.update_settings(|st| st.update_auto_build = !st.update_auto_build));
        sec = sec.child(auto);
    }
    let repo = s.settings.update_repo.clone().unwrap_or_else(|| "The checkout this build came from".into());
    let choose = button("Choose")
        .on_press(|_: &mut State, tx: &mut rune::Tx| {
            let options = rune::FileDialogOptions { title: "Choose Junction's repository".into(), ..Default::default() };
            tx.open_folder(options, |s: &mut State, picked, _| {
                if let Ok(Some(path)) = picked {
                    s.updates.remote = None;
                    s.update_settings(|st| st.update_repo = Some(path.to_string_lossy().into_owned()));
                }
            });
        })
        .build(k)
        .key("updates-repo-choose");
    sec = sec.child(
        row()
            .w_full()
            .center_y()
            .gap(12.0)
            .child(text("Repository").font(k.ty.ui).color(k.c.text_base))
            .child(text(repo).font(k.ty.small).color(k.c.text_muted).truncate().grow(1.0).shrink().w(0.0).key("updates-repo"))
            .child(choose),
    );
    if let Some(Err(e)) = &s.updates.remote {
        sec = sec.child(text(e.clone()).font(k.ty.caption()).color(red(k)).wrap());
    }
    sec.child(crate::setup::note(
        format!("Builds go in ~/Library/Caches/Junction (a few GB once built); their output in {}.", tilde(&self_update::build_log())),
        k,
    ))
}

/// `path` with the home folder as `~`.
fn tilde(path: &std::path::Path) -> String {
    let home = crate::sources::shell_env::home();
    match path.strip_prefix(&home) {
        Ok(rest) if !home.as_os_str().is_empty() => format!("~/{}", rest.display()),
        _ => path.display().to_string(),
    }
}

/// The scenes' state: master two commits ahead of the running build.
pub fn fixture_remote(now: i64) -> Remote {
    Remote {
        repo: "/Users/sam/work/junction".into(),
        branch: "master".into(),
        head: "4b1e9a07c2d5f1e8a3b6c9d0e7f2a5b8c1d4e7f0".into(),
        version: Some(172),
        ahead: Some(2),
        subjects: vec!["the calendar widget remembers its day list".into(), "Settings › Models lists models by provider".into()],
        installed_as: None,
        checked_at: now - 4 * 60,
    }
}

pub fn fixture_installed() -> Version {
    Version { rev: "07fec3f9d2b4a6c8e0f1a3b5c7d9e1f2a4b6c8d0".into(), branch: Some("master".into()), number: Some(170), ..Version::default() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn state() -> State {
        let mut s = crate::init();
        crate::scene_board(&mut s);
        s.updates.installed = Some(fixture_installed());
        s
    }

    fn staged(rev: &str) -> Staged {
        Staged { dir: PathBuf::from("/tmp/staged"), version: Version { rev: rev.into(), branch: Some("LUM-268".into()), dirty: true, number: Some(170), past: 1, ..Version::default() } }
    }

    #[test]
    fn a_check_finding_newer_commits_builds_them_once() {
        let mut s = state();
        s.got_update(Update::Checked(Ok(fixture_remote(s.now))));
        let b = s.updates.build.clone().expect("built straight away");
        assert_eq!(b.origin, Origin::Master);
        assert_eq!(s.settings.update_repo.as_deref(), Some("/Users/sam/work/junction"), "the repository found is kept");

        s.got_update(Update::Built { id: b.id, result: Err("error[E0425]".into()) });
        s.cancel_build();
        s.got_update(Update::Checked(Ok(fixture_remote(s.now))));
        assert!(s.updates.build.is_none(), "the same head isn't built again after a failure");

        s.update_settings(|st| st.update_auto_build = false);
        s.got_update(Update::Checked(Ok(Remote { head: "other".into(), ..fixture_remote(s.now) })));
        assert!(s.updates.build.is_none(), "off: a check only says so");
    }

    #[test]
    fn running_an_agents_build_master_is_offered_not_built() {
        let mut s = state();
        s.updates.installed = Some(Version { rev: "9c2d41e".into(), branch: Some("LUM-268".into()), dirty: true, number: Some(170), past: 1, ..Version::default() });
        s.got_update(Update::Checked(Ok(fixture_remote(s.now))));
        assert!(s.updates.build.is_none());
        let k = crate::theme::kit(&s.settings.look());
        assert!(status(&s, &k).is_some(), "Update available");
    }

    #[test]
    fn a_build_whose_changes_landed_on_master_reads_and_updates_as_masters() {
        let mut s = state();
        s.updates.installed = Some(Version { rev: "07fec3f".into(), branch: Some("master".into()), dirty: true, number: Some(170), ..Version::default() });
        let as_master = Version { rev: "5d1c0a2".into(), branch: Some("master".into()), number: Some(171), ..Version::default() };
        s.got_update(Update::Checked(Ok(Remote { installed_as: Some(as_master), ahead: Some(1), ..fixture_remote(s.now) })));
        assert_eq!(s.updates.running().map(Version::label).as_deref(), Some("Version 171"));
        assert!(s.updates.build.is_some(), "master's next commit is built straight away");
    }

    #[test]
    fn an_installer_that_never_quits_junction_is_given_up_on() {
        let mut s = state();
        s.updates.build = Some(Build { id: 1, origin: Origin::Master, started: 0, phase: Phase::Ready(staged("abc")) });
        s.updates.installing = Some(Instant::now() - INSTALL_WITHIN);
        assert!(poll(&mut s, &mut rune::Tx::default()));
        assert!(s.updates.installing.is_none());
        assert!(matches!(&s.updates.build.as_ref().unwrap().phase, Phase::Failed(e) if e.contains("update.log")));
    }

    #[test]
    fn an_agents_build_replaces_the_one_under_way_and_stale_reports_are_dropped() {
        let mut s = state();
        s.start_build(Origin::Master);
        let first = s.updates.build.as_ref().unwrap().id;
        let origin = Origin::Session { session: "ses_t2".into(), directory: "/Users/sam/work/junction".into() };
        s.start_build(origin.clone());
        let b = s.updates.build.clone().unwrap();
        assert_ne!(b.id, first);
        assert_eq!(b.origin, origin);

        s.got_update(Update::Built { id: first, result: Ok(staged("old")) });
        s.got_update(Update::Step { id: first, line: "Compiling old".into() });
        assert_eq!(s.updates.build.as_ref().unwrap().phase, Phase::Building("Starting".into()), "the replaced build's reports go nowhere");
        s.got_update(Update::Step { id: b.id, line: "Compiling junction".into() });
        assert_eq!(s.updates.build.as_ref().unwrap().phase, Phase::Building("Compiling junction".into()));
        s.got_update(Update::Built { id: b.id, result: Ok(staged("abc1234")) });
        assert!(matches!(s.updates.build.as_ref().unwrap().phase, Phase::Ready(_)));
    }

    #[test]
    fn restart_keeps_the_open_ticket_chat_and_draft_for_the_new_build() {
        let mut s = crate::init();
        crate::scene_agent_chat(&mut s);
        s.updates.build = Some(Build { id: 1, origin: Origin::Master, started: 0, phase: Phase::Ready(staged("abc1234def")) });
        s.restart_to_update();
        assert!(s.updates.installing.is_some());
        let r = Restore {
            rev: "abc1234def".into(),
            label: "Version 170 + LUM-268 @ abc1234 + uncommitted changes".into(),
            selected: s.selected.clone().filter(|_| s.inspector.is_open()),
            chat: Some("ses_2".into()),
            draft: s.agents.live.composer.text.clone(),
        };
        assert!(!r.draft.is_empty());

        let mut next = crate::init();
        crate::scene_agents(&mut next);
        next.updates.installed = Some(Version { rev: "abc1234def".into(), branch: Some("LUM-268".into()), dirty: true, number: Some(170), past: 1, ..Version::default() });
        next.apply_restore(Restore { ..r });
        assert_eq!(next.agents.live.chat.as_deref(), Some("ses_2"));
        assert!(next.inspector.is_open() && next.shows_selected("LUM-268"));
        assert_eq!(next.agents.live.focused.as_deref(), Some("ses_2"));
        assert_eq!(next.agents.live.composer.text, "Filter in the menu's query, and add a test for archived tags.");
        let t = next.toasts.current().unwrap();
        assert_eq!((t.title.as_str(), t.description.as_deref()), ("Updated to Version 170", Some("Version 170 + LUM-268 @ abc1234 + uncommitted changes")));

        let mut old = crate::init();
        crate::scene_agents(&mut old);
        old.updates.installed = Some(fixture_installed());
        old.apply_restore(Restore { rev: "abc1234def".into(), label: "x".into(), ..Restore::default() });
        let t = old.toasts.current().unwrap();
        assert!(t.title == "x didn't start" && t.persistent, "the old build opened again: the update didn't start, until closed");
    }

    #[test]
    fn the_toolbar_says_nothing_until_theres_something_to_say() {
        let mut s = state();
        let k = crate::theme::kit(&s.settings.look());
        assert!(status(&s, &k).is_none());
        s.updates.remote = Some(Ok(Remote { ahead: Some(0), ..fixture_remote(s.now) }));
        assert!(status(&s, &k).is_none(), "up to date");
        s.updates.remote = Some(Ok(fixture_remote(s.now)));
        assert!(status(&s, &k).is_some());
    }

    #[test]
    fn the_quiet_button_names_the_running_build() {
        let mut s = state();
        assert_eq!(running_name(&s.updates), "Junction v170");
        s.updates.installed = Some(Version { number: None, ..fixture_installed() });
        assert_eq!(running_name(&s.updates), "Junction 07fec3f");
        s.updates.installed = None;
        assert_eq!(running_name(&s.updates), "Junction (development build)");
    }
}
