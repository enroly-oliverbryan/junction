//! Junction updating itself, the worker's half (`update.rs` is the UI's): which build is
//! installed, whether master has moved past it, building a checkout into a staged update, and
//! installing it on Restart. The build makes and signs the bundle, so the install is only the swap:
//! the staged build runs as Rune's `--apply-update` helper (`hand_off`, as OpenCode Desktop's
//! updater does), which waits for Junction to exit, swaps the bundle in atomically and opens it,
//! putting the old one back if it doesn't draw its first frame. A Junction that isn't a bundle
//! (`cargo run`), or a helper that won't start, falls back to `scripts/install-app --staged`.
//!
//! A build runs the checkout's own `scripts/install-app --stage` into `~/Library/Caches/Junction/
//! updates`, with its own target directory there, so it never waits on the lock of a `cargo` the
//! user runs in the checkout and every worktree's build after the first is incremental. Master
//! is built in a worktree of Junction's own (`master_checkout`), detached at `origin/<branch>`:
//! the user's checkouts are never touched.
//!
//! Agents in a Junction checkout call the `junction` MCP's `install_build` (`TOOL`) to build the
//! folder they work in; the live thread serves it there (`opencode_live::mcp`).

use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use opencode_kit::client_mcp::McpTool;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::git;
use super::shell_env::{self, home};

/// A build's revision: what `scripts/install-app` stamps into it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Version {
    pub rev: String,
    /// None when HEAD was detached.
    pub branch: Option<String>,
    /// Built with uncommitted changes.
    pub dirty: bool,
    /// With uncommitted changes, the tree built (`git::working_tree`): how a check tells that
    /// commits made from those changes since are in the build.
    #[serde(default)]
    pub tree: Option<String>,
    /// The version number: the default branch's commits (first parent) up to where the build
    /// meets it (`numbered`). Master's commit 170 is Version 170. None when it isn't known.
    #[serde(default)]
    pub number: Option<u32>,
    /// Commits the build has past that point: an agent's branch, or unpushed ones.
    #[serde(default)]
    pub past: u32,
}

impl Version {
    pub fn short(&self) -> &str {
        &self.rev[..self.rev.len().min(7)]
    }

    /// "Version 170", "Version 170 + LUM-12 @ 07fec3f + uncommitted changes"; without a number,
    /// "master @ 07fec3f".
    pub fn label(&self) -> String {
        let at = || match &self.branch {
            Some(b) => format!("{b} @ {}", self.short()),
            None => self.short().to_owned(),
        };
        let mut s = match self.number {
            Some(n) if self.past == 0 => format!("Version {n}"),
            Some(n) => format!("Version {n} + {}", at()),
            None => at(),
        };
        if self.dirty {
            s.push_str(" + uncommitted changes");
        }
        s
    }
}

/// The running build's revision; None for one `scripts/install-app` didn't make (`cargo run`).
pub fn installed() -> Option<Version> {
    let rev = option_env!("JUNCTION_REV").filter(|r| !r.is_empty())?;
    Some(Version {
        rev: rev.to_owned(),
        branch: option_env!("JUNCTION_BRANCH").filter(|b| !b.is_empty()).map(str::to_owned),
        dirty: option_env!("JUNCTION_DIRTY") == Some("1"),
        tree: option_env!("JUNCTION_TREE").filter(|t| !t.is_empty()).map(str::to_owned),
        number: option_env!("JUNCTION_VERSION").and_then(|n| n.parse().ok()),
        past: option_env!("JUNCTION_PAST").and_then(|n| n.parse().ok()).unwrap_or(0),
    })
}

/// `rev`'s version number in the checkout `dir` and the commits it has past it: where it meets
/// `origin/<default branch>`, counted along the first parent (`Version::number`). As
/// `scripts/install-app` reads it.
pub fn numbered(dir: &Path, rev: &str) -> (Option<u32>, u32) {
    let upstream = format!("origin/{}", default_branch(dir));
    let count = |args: &[&str]| git::run(dir, args, &[], None).ok().and_then(|n| n.trim().parse().ok());
    let base = git::run(dir, &["merge-base", rev, &upstream], &[], None).map_or_else(|_| rev.to_owned(), |b| b.trim().to_owned());
    (count(&["rev-list", "--count", "--first-parent", &base]), count(&["rev-list", "--count", &format!("{base}..{rev}")]).unwrap_or(0))
}

/// What a check of the repository's remote found.
#[derive(Clone, Debug, PartialEq)]
pub struct Remote {
    /// The repository checked (its main checkout).
    pub repo: String,
    /// The remote's default branch (`master`).
    pub branch: String,
    pub head: String,
    /// The head's version number (`Version::number`).
    pub version: Option<u32>,
    /// Commits on it the installed build doesn't have. None when the installed build's commit
    /// isn't in the repository (or there's no installed revision).
    pub ahead: Option<u32>,
    /// The newest of those commits' subjects, newest first.
    pub subjects: Vec<String>,
    /// The installed build as the default branch has it since (`as_upstream`): its uncommitted
    /// changes committed there, or its unpushed commits pushed. None when nothing changed.
    pub installed_as: Option<Version>,
    /// Unix seconds.
    pub checked_at: i64,
}

impl Remote {
    /// Master has commits the installed build doesn't.
    pub fn newer(&self) -> bool {
        self.ahead.is_some_and(|n| n > 0)
    }
}

/// What to build.
#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    /// The remote's default branch, from the repository in Settings (None: the one this build
    /// came from).
    Master { repo: Option<String> },
    /// A checkout as it is on disk: an agent's folder.
    Folder(String),
}

/// A built update, ready to install.
#[derive(Clone, Debug, PartialEq)]
pub struct Staged {
    pub dir: PathBuf,
    pub version: Version,
}

/// What the UI asks of the worker.
#[derive(Debug)]
pub enum Job {
    /// Fetch and compare the remote with the installed build (`Update::Checked`).
    Check { repo: Option<String> },
    /// Build into a staged update (`Update::Step`s, then `Update::Built`).
    Build { id: u64, source: Source },
    /// Stop build `id`, if it's running.
    Cancel(u64),
    /// Install a staged update: Junction quits and the new build opens (`Update::Installing` on
    /// failure to start).
    Install(PathBuf),
}

/// What the worker reports.
#[derive(Debug)]
pub enum Update {
    Checked(Result<Remote, String>),
    /// What build `id` is doing ("Compiling rune-kit").
    Step { id: u64, line: String },
    Built { id: u64, result: Result<Staged, String> },
    /// The installer didn't start.
    Installing(String),
    /// The `--apply-update` helper is waiting for Junction to exit: quit now.
    HandedOff,
}

/// Runs `job` off the worker's loop: checks and builds take seconds to minutes.
pub fn run(job: Job, emit: impl Fn(Update) + Send + 'static) {
    let spawned = std::thread::Builder::new().name("junction-update".into()).spawn(move || match job {
        Job::Check { repo } => emit(Update::Checked(check(repo.as_deref(), installed().as_ref()))),
        Job::Build { id, source } => {
            let result = build(id, &source, &|line| emit(Update::Step { id, line }));
            emit(Update::Built { id, result });
        }
        Job::Cancel(id) => cancel(id),
        Job::Install(dir) => match hand_off(&dir) {
            Ok(()) => emit(Update::HandedOff),
            Err(why) => {
                crate::log::error(format_args!("update hand-off: {why}; using the installer"));
                if let Err(e) = install(&dir) {
                    emit(Update::Installing(e));
                }
            }
        },
    });
    if let Err(e) = spawned {
        crate::log::error(format_args!("update thread: {e}"));
    }
}

// --- Where things go ---

pub(crate) fn caches() -> PathBuf {
    home().join("Library/Caches/Junction")
}

/// Staged updates, one per build.
fn updates_dir() -> PathBuf {
    caches().join("updates")
}

/// The builds' own target directory, shared by every checkout Junction builds.
fn target_dir() -> PathBuf {
    caches().join("target")
}

/// Junction's worktree of the repository, for building master.
fn master_dir() -> PathBuf {
    caches().join("master")
}

/// The last build's output.
pub fn build_log() -> PathBuf {
    crate::log::dir().join("update-build.log")
}

/// The installer's output (`mac-app`'s swap, relaunch and any rollback).
pub fn install_log() -> PathBuf {
    crate::log::dir().join("update.log")
}

/// Where the `--apply-update` helper keeps its receipts, `apply.log` and `apply-timing.json`.
fn apply_dir() -> PathBuf {
    caches().join("apply")
}

/// What the last install wrote: the helper's log, or the installer's if it ran since.
pub fn last_install_log() -> PathBuf {
    let modified = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let (helper, installer) = (apply_dir().join("apply.log"), install_log());
    if modified(&helper) >= modified(&installer) { helper } else { installer }
}

// --- The repository ---

/// A Junction checkout (or worktree): its install script and its crate.
pub fn is_checkout(dir: &Path) -> bool {
    dir.join("scripts/install-app").is_file()
        && std::fs::read_to_string(dir.join("Cargo.toml")).is_ok_and(|t| t.lines().any(|l| l.trim() == "name = \"junction\""))
}

/// A Junction checkout whose agents build it as an update (`install_build`): the main checkout
/// only. A worktree's `.git` is a file; its work reaches the user through a pull request.
pub fn builds_updates(dir: &Path) -> bool {
    is_checkout(dir) && dir.join(".git").is_dir()
}

/// Junction's repository (its main checkout): `setting`, else the checkout this build was made
/// from. A worktree leads to its repository.
pub fn repo(setting: Option<&str>) -> Result<PathBuf, String> {
    let dir = setting.map_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")), PathBuf::from);
    let choose = "Choose Junction's repository in Settings › Updates.";
    if !dir.is_dir() {
        return Err(format!("{} isn't there any more. {choose}", dir.display()));
    }
    let common = git::run(&dir, &["rev-parse", "--path-format=absolute", "--git-common-dir"], &[], None).map_err(|e| format!("{} isn't a git checkout ({e}). {choose}", dir.display()))?;
    let common = PathBuf::from(common.trim());
    let main = match common.file_name() {
        Some(n) if n == ".git" => common.parent().map(Path::to_path_buf),
        _ => None,
    }
    .unwrap_or(dir);
    if !is_checkout(&main) {
        return Err(format!("{} isn't a Junction checkout. {choose}", main.display()));
    }
    Ok(main)
}

/// The remote's default branch: what `origin/HEAD` names, else `master`.
fn default_branch(repo: &Path) -> String {
    git::run(repo, &["symbolic-ref", "-q", "--short", "refs/remotes/origin/HEAD"], &[], None)
        .ok()
        .and_then(|r| r.trim().strip_prefix("origin/").map(str::to_owned))
        .filter(|b| !b.is_empty())
        .unwrap_or_else(|| "master".into())
}

fn fetch(repo: &Path, branch: &str) -> Result<(), String> {
    let quiet = git::quiet();
    let env: Vec<(&str, &std::ffi::OsStr)> = quiet.iter().map(|(k, v)| (*k, v.as_os_str())).collect();
    git::run(repo, &["fetch", "-q", "origin", branch], &env, None).map(drop).map_err(|e| format!("fetching origin/{branch}: {e}"))
}

/// Fetches the remote's default branch and compares it with `installed`. Blocking (network).
pub fn check(setting: Option<&str>, installed: Option<&Version>) -> Result<Remote, String> {
    let repo = repo(setting)?;
    let branch = default_branch(&repo);
    fetch(&repo, &branch)?;
    compare(&repo, &branch, installed)
}

/// `origin/<branch>` against `installed`, without fetching.
fn compare(repo: &Path, branch: &str, installed: Option<&Version>) -> Result<Remote, String> {
    let upstream = format!("origin/{branch}");
    let head = git::run(repo, &["rev-parse", &upstream], &[], None)?.trim().to_owned();
    let known = installed.filter(|v| git::run(repo, &["cat-file", "-e", &format!("{}^{{commit}}", v.rev)], &[], None).is_ok());
    let (ahead, subjects, installed_as) = match known {
        Some(v) => {
            let matched = contained(repo, v, &upstream);
            let base = matched.clone().unwrap_or_else(|| v.rev.clone());
            let range = format!("{base}..{upstream}");
            let n = git::run(repo, &["rev-list", "--count", &range], &[], None)?.trim().parse().ok();
            let log = git::run(repo, &["log", "--format=%s", "-n", "8", &range], &[], None)?;
            (n, log.lines().map(str::to_owned).collect(), as_upstream(repo, branch, v, &upstream, matched))
        }
        None => (None, Vec::new(), None),
    };
    let version = git::run(repo, &["rev-list", "--count", "--first-parent", &upstream], &[], None).ok().and_then(|n| n.trim().parse().ok());
    Ok(Remote { repo: repo.to_string_lossy().into_owned(), branch: branch.to_owned(), head, version, ahead, subjects, installed_as, checked_at: chrono::Utc::now().timestamp() })
}

/// `installed` as `upstream` has it since, numbered there: a dirty build as the commit its
/// changes went into (`matched`, from `contained`), still dirty if it has changes that commit
/// doesn't; a build of unpushed commits once they're pushed. None when it reads the same.
fn as_upstream(repo: &Path, branch: &str, installed: &Version, upstream: &str, matched: Option<String>) -> Option<Version> {
    let rev = match matched {
        Some(c) => c,
        None if !installed.dirty && installed.past > 0 => {
            git::run(repo, &["merge-base", "--is-ancestor", &installed.rev, upstream], &[], None).ok()?;
            installed.rev.clone()
        }
        None => return None,
    };
    let (number, past) = numbered(repo, &rev);
    // A dirty build's tree against the commit: the same, or with more changes besides.
    let dirty = installed.dirty && installed.tree.as_deref().is_none_or(|t| git::run(repo, &["diff", "--quiet", &rev, t], &[], None).is_err());
    let tree = installed.tree.clone().filter(|_| dirty);
    Some(Version { rev, branch: Some(branch.to_owned()), dirty, tree, number, past })
}

/// At most this many of master's commits are looked at for a dirty build's changes.
const CONTAINED_SCAN: &str = "50";

/// For a build with uncommitted changes: the newest commit on `upstream` past its revision whose
/// changes the build already has (the uncommitted changes, committed since). A commit counts when
/// every file changed between the build's revision and it reads the same in the build's tree.
/// None when there's none, or the build's tree isn't known.
fn contained(repo: &Path, installed: &Version, upstream: &str) -> Option<String> {
    let tree = installed.tree.as_deref().filter(|_| installed.dirty)?;
    git::run(repo, &["cat-file", "-e", &format!("{tree}^{{tree}}")], &[], None).ok()?;
    let range = format!("{}..{upstream}", installed.rev);
    let commits = git::run(repo, &["rev-list", "--max-count", CONTAINED_SCAN, &range], &[], None).ok()?;
    commits.lines().map(str::trim).filter(|c| !c.is_empty()).find_map(|c| {
        let files = git::run(repo, &["diff", "--name-only", "-z", "--no-renames", &installed.rev, c], &[], None).ok()?;
        let files: Vec<&str> = files.split('\0').filter(|f| !f.is_empty()).collect();
        let args: Vec<&str> = ["diff", "--quiet", "--no-renames", c, tree, "--"].into_iter().chain(files).collect();
        git::run(repo, &args, &[], None).is_ok().then(|| c.to_owned())
    })
}

/// Junction's worktree of `repo`, detached at `origin/<branch>` (fetched already). Made the
/// first time; one left from another repository is made again.
fn master_checkout(repo: &Path, branch: &str) -> Result<PathBuf, String> {
    let dir = master_dir();
    let upstream = format!("origin/{branch}");
    git::run(repo, &["worktree", "prune"], &[], None)?;
    let common = |d: &Path| git::run(d, &["rev-parse", "--path-format=absolute", "--git-common-dir"], &[], None).map(|s| s.trim().to_owned());
    let ours = dir.join(".git").exists() && common(&dir).ok() == common(repo).ok();
    if !ours {
        let _ = std::fs::remove_dir_all(&dir);
        if let Some(parent) = dir.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        git::run(repo, &["worktree", "prune"], &[], None)?;
        let path = dir.to_string_lossy();
        git::run(repo, &["worktree", "add", "-q", "--detach", &path, &upstream], &[], None).map_err(|e| format!("making Junction's worktree: {e}"))?;
    } else {
        git::run(&dir, &["checkout", "-q", "--detach", "--force", &upstream], &[], None)?;
        git::run(&dir, &["clean", "-q", "-fd"], &[], None)?;
    }
    Ok(dir)
}

// --- Building ---

/// The build under way: its id and process group, and whether it was asked to stop.
struct Running {
    id: u64,
    pid: u32,
    cancelled: bool,
}

static RUNNING: Mutex<Option<Running>> = Mutex::new(None);

/// Stops build `id` (its whole process group: the script, cargo and rustc).
fn cancel(id: u64) {
    let mut running = RUNNING.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(r) = running.as_mut().filter(|r| r.id == id) {
        r.cancelled = true;
        let _ = std::process::Command::new("/bin/kill").args(["-TERM", &format!("-{}", r.pid)]).status();
    }
}

/// At most this often a build's step goes to the UI.
const STEP_EVERY: Duration = Duration::from_millis(200);

/// Builds `source` into a staged update, reporting its steps. Blocking (minutes).
pub fn build(id: u64, source: &Source, step: &dyn Fn(String)) -> Result<Staged, String> {
    step("Preparing".into());
    let (dir, version) = match source {
        Source::Master { repo: setting } => {
            let repo = repo(setting.as_deref())?;
            let branch = default_branch(&repo);
            step(format!("Fetching origin/{branch}"));
            fetch(&repo, &branch)?;
            let dir = master_checkout(&repo, &branch)?;
            let rev = git::run(&dir, &["rev-parse", "HEAD"], &[], None)?.trim().to_owned();
            let (number, past) = numbered(&dir, &rev);
            (dir, Version { rev, branch: Some(branch), number, past, ..Version::default() })
        }
        Source::Folder(folder) => {
            let dir = PathBuf::from(folder);
            if !is_checkout(&dir) {
                return Err(format!("{folder} isn't a Junction checkout."));
            }
            let rev = git::run(&dir, &["rev-parse", "HEAD"], &[], None)?.trim().to_owned();
            let dirty = !git::run(&dir, &["status", "--porcelain"], &[], None)?.trim().is_empty();
            let branch = git::branch(&dir)?;
            // Not knowing the tree only costs the check's precision: the build goes on.
            let tree = if dirty { git::working_tree(&dir).inspect_err(|e| crate::log::error(format_args!("the working tree of {folder}: {e}"))).ok() } else { None };
            let (number, past) = numbered(&dir, &rev);
            (dir, Version { rev, branch, dirty, tree, number, past })
        }
    };
    let stage = updates_dir().join(format!("{id}-{}", version.short()));
    remove_staged_except(&stage);
    let mut log = open_log(&build_log(), false)?;
    let _ = writeln!(log, "Building {} in {}\n", version.label(), dir.display());

    let script = dir.join("scripts/install-app");
    let mut cmd = shell_env::command(Path::new("/bin/bash"));
    cmd.current_dir(&dir)
        .args(["-c", "exec \"$0\" --stage \"$1\" 2>&1"])
        .arg(&script)
        .arg(&stage)
        .env("CARGO_TARGET_DIR", target_dir())
        .env("JUNCTION_REV", &version.rev)
        .env("JUNCTION_BRANCH", version.branch.as_deref().unwrap_or(""))
        .env("JUNCTION_DIRTY", if version.dirty { "1" } else { "0" })
        .env("JUNCTION_TREE", version.tree.as_deref().unwrap_or(""))
        .env("JUNCTION_VERSION", version.number.map(|n| n.to_string()).unwrap_or_default())
        .env("JUNCTION_PAST", version.past.to_string())
        // Cargo's progress bar is for terminals.
        .env("CARGO_TERM_PROGRESS_WHEN", "never")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = cmd.process_group(0).spawn().map_err(|e| format!("running {}: {e}", script.display()))?;
    *RUNNING.lock().unwrap_or_else(|p| p.into_inner()) = Some(Running { id, pid: child.id(), cancelled: false });

    let mut tail: Vec<String> = Vec::new();
    let mut last_step = Instant::now() - STEP_EVERY;
    if let Some(out) = child.stdout.take() {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            let _ = writeln!(log, "{line}");
            if let Some(s) = step_of(&line)
                && last_step.elapsed() >= STEP_EVERY
            {
                last_step = Instant::now();
                step(s);
            }
            tail.push(line);
            if tail.len() > 200 {
                tail.drain(..100);
            }
        }
    }
    let status = child.wait();
    let cancelled = RUNNING.lock().unwrap_or_else(|p| p.into_inner()).take().is_some_and(|r| r.cancelled);
    if cancelled {
        let _ = std::fs::remove_dir_all(&stage);
        return Err("Cancelled.".into());
    }
    match status {
        Ok(s) if s.success() && staged_complete(&stage) => {
            step("Preparing to restart".into());
            warm(&stage);
            Ok(Staged { dir: stage, version })
        }
        Ok(s) => {
            let _ = std::fs::remove_dir_all(&stage);
            Err(failure(&tail).unwrap_or_else(|| format!("The build exited ({s}).")))
        }
        Err(e) => Err(format!("waiting for the build: {e}")),
    }
}

/// Runs the staged build once (`--stage-warm`: it compiles its Metal pipelines and exits), as
/// OpenCode Desktop's updater does after staging: macOS checks a new executable's signature on its
/// first run, seconds for one this size, and it does that now instead of on Restart's path.
fn warm(stage: &Path) {
    rune_update::macos::bundle::warm_staged_bundle(&stage.join("Junction.app"), Path::new("Contents/MacOS/junction"), &[]);
}

/// A staged update has its signed bundle and the installer for it.
fn staged_complete(stage: &Path) -> bool {
    stage.join("Junction.app/Contents/MacOS/junction").is_file() && stage.join("install-app").is_file()
}

/// The step a line of cargo's output says the build is at.
fn step_of(line: &str) -> Option<String> {
    let l = line.trim();
    let word = l.split_whitespace().next()?;
    match word {
        "Compiling" | "Updating" | "Downloading" | "Locking" => {
            // "Compiling rune-kit v0.1.0 (https://…)": the verb and the crate.
            let mut parts = l.split_whitespace();
            Some(format!("{} {}", parts.next()?, parts.next()?))
        }
        "Finished" => Some("Making the app bundle".into()),
        _ => None,
    }
}

/// Why a build failed: its first compiler error with the lines under it, else its last lines.
fn failure(tail: &[String]) -> Option<String> {
    if let Some(i) = tail.iter().position(|l| l.starts_with("error")) {
        let lines: Vec<&str> = tail[i..].iter().take(8).map(String::as_str).collect();
        return Some(lines.join("\n"));
    }
    let lines: Vec<&str> = tail.iter().rev().filter(|l| !l.trim().is_empty()).take(6).map(String::as_str).collect();
    (!lines.is_empty()).then(|| lines.into_iter().rev().collect::<Vec<_>>().join("\n"))
}

/// Staged updates other than `keep` go: a staged update is only ever installed as the latest.
fn remove_staged_except(keep: &Path) {
    for entry in std::fs::read_dir(updates_dir()).into_iter().flatten().flatten() {
        if entry.path() != keep {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

fn open_log(path: &Path, append: bool) -> Result<std::fs::File, String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).write(true);
    if append {
        opts.append(true);
    } else {
        opts.truncate(true);
    }
    opts.open(path).map_err(|e| format!("{}: {e}", path.display()))
}

// --- Installing ---

/// The bundle Junction runs from: the `.app` its executable is in. None for `cargo run`.
fn running_bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let app = exe.ancestors().find(|p| p.extension().is_some_and(|e| e == "app"))?.to_path_buf();
    (exe.strip_prefix(&app).ok()? == Path::new("Contents/MacOS/junction")).then_some(app)
}

/// Starts the staged build as Rune's `--apply-update` helper, detached, for Junction to quit to:
/// it waits for this process to exit, swaps the staged bundle into the running one's place,
/// opens it, and puts the old one back (opening that) if it doesn't draw. It deletes the stage
/// once the new build is up.
pub fn hand_off(stage: &Path) -> Result<(), String> {
    use rune_update::apply::{MacosApplyArgs, build_macos_apply_argv};
    let dest = running_bundle().ok_or("Junction isn't running from a bundle")?;
    let staged = stage.join("Junction.app");
    let exe_rel = PathBuf::from("Contents/MacOS/junction");
    if !staged.join(&exe_rel).is_file() {
        return Err(format!("{} is gone: build the update again.", staged.display()));
    }
    let updates = apply_dir();
    std::fs::create_dir_all(&updates).map_err(|e| format!("{}: {e}", updates.display()))?;
    let version = std::fs::read_to_string(stage.join("revision")).map(|r| r.trim().to_owned()).unwrap_or_default();
    let args = MacosApplyArgs {
        wait: std::process::id(),
        dest,
        staged: staged.clone(),
        ready_dir: stage.to_path_buf(),
        exe_rel: exe_rel.clone(),
        version,
        sha256: String::new(),
        updates,
        relaunch: true,
        // Opened behind the app in front, as a relaunch while Junction isn't in front was.
        no_activate: !rune_update::macos::ls_fallback::current_app_is_active(),
        rest: Vec::new(),
    };
    let mut log = open_log(&install_log(), true)?;
    let _ = writeln!(log, "\n{} handing off to {}", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"), staged.display());
    let err = log.try_clone().map_err(|e| e.to_string())?;
    let mut cmd = std::process::Command::new(staged.join(&exe_rel));
    cmd.args(build_macos_apply_argv(&args))
        .current_dir("/")
        .env_remove("RUNE_RELAUNCH_AFTER")
        .env_remove("RUNE_INSTANCE_HANDED")
        .stdin(Stdio::null())
        .stdout(log)
        .stderr(err)
        // Its own process group: it outlives the Junction it waits on.
        .process_group(0);
    let mut child = cmd.spawn().map_err(|e| format!("starting the update helper: {e}"))?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Starts the staged update's installer, detached: it asks Junction to quit, swaps the bundle
/// and opens the new build (or puts the old one back if the new one doesn't start).
pub fn install(stage: &Path) -> Result<(), String> {
    let script = stage.join("install-app");
    if !script.is_file() {
        return Err(format!("{} is gone: build the update again.", stage.display()));
    }
    let mut log = open_log(&install_log(), true)?;
    let _ = writeln!(log, "\n{} installing {}", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"), stage.display());
    let err = log.try_clone().map_err(|e| e.to_string())?;
    let mut cmd = shell_env::command(&script);
    cmd.arg("--staged").arg(stage).stdin(Stdio::null()).stdout(log).stderr(err);
    // Its own process group: it outlives the Junction it quits.
    let mut child = cmd.process_group(0).spawn().map_err(|e| format!("running {}: {e}", script.display()))?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

// --- The `junction` MCP's tool ---

pub const TOOL: &str = "install_build";

const DESCRIPTION: &str = "Build this Junction checkout as it is on disk (uncommitted changes included) and offer it to the user as an update of the Junction they're running. \
Call it once a change to Junction is done and `cargo test` passes, so the user can try it: Junction builds a release in the background and shows a Restart button when it's ready. \
Don't run `scripts/install-app` yourself: it would restart Junction under the user without warning. Returns at once; the build's progress and any error show in Junction.";

pub const INSTRUCTIONS: &str = "This folder is a Junction checkout. Once a change to Junction is done and its tests pass, call this server's `install_build` tool: Junction builds the checkout and offers the user a restart onto it. Don't run `scripts/install-app` yourself.";

/// Why a session that isn't Junction's can't use the tool.
pub const NOT_JUNCTION: &str = "Only sessions Junction started or connected can ask it for a build. Tell the user the change is ready to install with scripts/install-app.";

pub fn tool() -> McpTool {
    McpTool::new(TOOL, DESCRIPTION, json!({ "type": "object", "properties": {} }))
}

/// What the agent is told once the build is under way.
pub fn reply(dir: &str) -> String {
    format!("Junction is building {dir} in the background. The user sees its progress and restarts onto it when it's ready; a build error shows there too. Carry on.")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::sources::git::tests::Repo;

    #[test]
    fn a_version_reads_as_its_number_then_what_it_has_past_it() {
        let v = Version { rev: "07fec3f1234567".into(), branch: Some("master".into()), number: Some(170), ..Version::default() };
        assert_eq!(v.label(), "Version 170");
        assert_eq!(Version { dirty: true, ..v.clone() }.label(), "Version 170 + uncommitted changes");
        let branch = Version { branch: Some("LUM-12".into()), past: 2, dirty: true, ..v.clone() };
        assert_eq!(branch.label(), "Version 170 + LUM-12 @ 07fec3f + uncommitted changes");
        assert_eq!(Version { number: None, ..v.clone() }.label(), "master @ 07fec3f", "no number: the revision");
        assert_eq!(Version { number: None, branch: None, dirty: true, ..v }.label(), "07fec3f + uncommitted changes");
    }

    #[test]
    fn a_build_is_numbered_by_where_it_meets_master() {
        let (origin, clone) = with_origin("numbered");
        let head = |r: &Repo| r.git(&["rev-parse", "HEAD"]).trim().to_owned();
        assert_eq!(numbered(&clone.0, &head(&clone)), (Some(2), 0));
        clone.git(&["fetch", "-q", "origin"]);
        clone.git(&["checkout", "-q", "-b", "LUM-12"]);
        clone.write("b.txt", "mine\n");
        clone.git(&["add", "b.txt"]);
        clone.git(&["commit", "-qm", "On a branch"]);
        assert_eq!(numbered(&clone.0, &head(&clone)), (Some(2), 1), "a branch off Version 2");
        let r = check(Some(clone.0.to_str().unwrap()), None).unwrap();
        assert_eq!((r.head, r.version), (head(&origin), Some(3)));
    }

    #[test]
    fn outside_a_bundle_restart_falls_back_to_the_installer() {
        assert_eq!(running_bundle(), None, "cargo test runs from target/, not a .app");
        let stage = std::env::temp_dir().join("junction-hand-off-test");
        assert!(hand_off(&stage).is_err());
    }

    #[test]
    fn cargo_lines_become_steps() {
        assert_eq!(step_of("   Compiling rune-kit v0.1.0 (https://github.com/anomalyco/rune?rev=17d203e#17d203e4)"), Some("Compiling rune-kit".into()));
        assert_eq!(step_of("    Finished `release` profile [optimized] target(s) in 2m 01s"), Some("Making the app bundle".into()));
        assert_eq!(step_of("warning: unused variable"), None);
        assert_eq!(step_of(""), None);
    }

    #[test]
    fn a_failure_is_its_first_error_else_its_last_lines() {
        let lines = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let tail = lines(&["   Compiling junction v0.1.0", "error[E0425]: cannot find value `x`", " --> src/main.rs:3:5", "warning: build failed"]);
        assert!(failure(&tail).unwrap().starts_with("error[E0425]: cannot find value `x`\n --> src/main.rs:3:5"));
        assert_eq!(failure(&lines(&["a", "", "install-app: no Rune checkout"])).as_deref(), Some("a\ninstall-app: no Rune checkout"));
        assert_eq!(failure(&[]), None);
    }

    /// `repo` with an `origin` holding one more commit than it has.
    fn with_origin(name: &str) -> (Repo, Repo) {
        let origin = Repo::new(&format!("{name}-origin"));
        origin.git(&["branch", "-m", "master"]);
        origin.write("Cargo.toml", "[package]\nname = \"junction\"\n");
        origin.write("scripts/install-app", "#!/bin/sh\n");
        origin.git(&["add", "."]);
        origin.git(&["commit", "-qm", "a Junction"]);
        let clone = Repo(std::env::temp_dir().join(format!("junction-git-{name}-clone-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&clone.0);
        git::run(&origin.0, &["clone", "-q", origin.0.to_str().unwrap(), clone.0.to_str().unwrap()], &[], None).unwrap();
        origin.write("a.txt", "newer\n");
        origin.git(&["commit", "-qam", "Newer on master"]);
        (origin, clone)
    }

    #[test]
    fn a_check_counts_the_commits_master_has_past_the_installed_build() {
        let (_origin, clone) = with_origin("check");
        let installed = Version { rev: clone.git(&["rev-parse", "HEAD"]).trim().to_owned(), branch: Some("master".into()), ..Version::default() };
        let dir = clone.0.to_str().unwrap();
        let r = check(Some(dir), Some(&installed)).unwrap();
        assert_eq!((r.branch.as_str(), r.ahead, r.subjects.clone()), ("master", Some(1), vec!["Newer on master".to_owned()]));
        assert!(r.newer());
        assert_eq!(r.repo, clone.0.canonicalize().unwrap().to_string_lossy());

        let unknown = Version { rev: "0".repeat(40), ..installed };
        assert_eq!(check(Some(dir), Some(&unknown)).unwrap().ahead, None, "a revision the repository doesn't have");
        assert!(check(Some("/nowhere/junction"), None).unwrap_err().contains("isn't there any more"));
    }

    #[test]
    fn a_build_reads_as_masters_version_once_its_changes_are_there() {
        let (origin, clone) = with_origin("installed-as");
        let dir = clone.0.to_str().unwrap();
        let rev = clone.git(&["rev-parse", "HEAD"]).trim().to_owned();
        let dirty = |clone: &Repo| Version { rev: rev.clone(), branch: Some("master".into()), dirty: true, tree: Some(git::working_tree(&clone.0).unwrap()), number: Some(2), past: 0 };

        // Built before master's newer commit was committed: Version 3 now.
        clone.write("a.txt", "newer\n");
        let as_master = check(Some(dir), Some(&dirty(&clone))).unwrap().installed_as.unwrap();
        assert_eq!(as_master.label(), "Version 3");
        assert_eq!(as_master.rev, origin.git(&["rev-parse", "HEAD"]).trim());

        clone.write("b.txt", "not committed\n");
        assert_eq!(check(Some(dir), Some(&dirty(&clone))).unwrap().installed_as.unwrap().label(), "Version 3 + uncommitted changes", "more besides");
        clone.write("a.txt", "something else\n");
        assert_eq!(check(Some(dir), Some(&dirty(&clone))).unwrap().installed_as, None, "changes that aren't master's");

        // A build of a commit that wasn't pushed yet, pushed since.
        let pushed = Version { rev: origin.git(&["rev-parse", "HEAD"]).trim().to_owned(), branch: Some("master".into()), number: Some(2), past: 1, ..Version::default() };
        assert_eq!(check(Some(dir), Some(&pushed)).unwrap().installed_as.unwrap().label(), "Version 3");
        assert_eq!(check(Some(dir), Some(&Version { past: 0, number: Some(3), ..pushed })).unwrap().installed_as, None, "already master's");
    }

    #[test]
    fn a_dirty_build_has_the_commits_made_from_its_changes() {
        let (origin, clone) = with_origin("dirty");
        let dir = clone.0.to_str().unwrap();
        let rev = clone.git(&["rev-parse", "HEAD"]).trim().to_owned();
        let build = |clone: &Repo| Version { rev: rev.clone(), branch: Some("master".into()), dirty: true, tree: Some(git::working_tree(&clone.0).unwrap()), ..Version::default() };

        // Master's newer commit, built before it was committed, with other changes beside it.
        clone.write("a.txt", "newer\n");
        clone.write("b.txt", "not committed\n");
        clone.write("notes.txt", "untracked\n");
        let installed = build(&clone);
        assert_eq!(clone.git(&["diff", "--cached", "--name-only"]), "", "the user's index is left alone");
        assert_eq!(check(Some(dir), Some(&installed)).unwrap().ahead, Some(0));
        assert_eq!(check(Some(dir), Some(&Version { tree: None, ..installed.clone() })).unwrap().ahead, Some(1), "no tree: by revision");

        origin.write("c.txt", "newest\n");
        origin.git(&["add", "c.txt"]);
        origin.git(&["commit", "-qm", "Newest on master"]);
        let r = check(Some(dir), Some(&installed)).unwrap();
        assert_eq!((r.ahead, r.subjects), (Some(1), vec!["Newest on master".to_owned()]));

        clone.write("a.txt", "something else\n");
        assert_eq!(check(Some(dir), Some(&build(&clone))).unwrap().ahead, Some(2), "changes that aren't master's");
    }

    /// Builds this checkout as an agent's `install_build` does, without installing it:
    /// `cargo test live_build -- --ignored --nocapture`. Minutes the first time (its own target
    /// directory in ~/Library/Caches/Junction).
    #[test]
    #[ignore]
    fn live_build_of_this_checkout() {
        let staged = build(0, &Source::Folder(env!("CARGO_MANIFEST_DIR").into()), &|s| println!("{s}")).unwrap_or_else(|e| panic!("{e}"));
        println!("{staged:?}");
        assert!(staged_complete(&staged.dir));
        let verify = std::process::Command::new("codesign").args(["--verify", "--strict"]).arg(staged.dir.join("Junction.app")).status().unwrap();
        assert!(verify.success(), "the staged bundle is signed");
        let _ = std::fs::remove_dir_all(&staged.dir);
    }

    #[test]
    fn a_worktree_leads_to_its_repository() {
        let (origin, clone) = with_origin("worktree");
        let wt = clone.0.with_file_name(format!("junction-git-worktree-wt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&wt);
        clone.git(&["worktree", "add", "-q", "--detach", wt.to_str().unwrap()]);
        let found = repo(Some(wt.to_str().unwrap()));
        let _ = std::fs::remove_dir_all(&wt);
        assert_eq!(found.unwrap(), clone.0.canonicalize().unwrap());
        assert!(is_checkout(&clone.0));
        assert!(!is_checkout(&origin.0.join("scripts")));
    }

    /// A Junction repository and a worktree of it, removed on drop.
    pub(crate) struct Checkouts {
        pub main: Repo,
        pub worktree: PathBuf,
    }

    impl Drop for Checkouts {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.worktree);
        }
    }

    pub(crate) fn checkouts(name: &str) -> Checkouts {
        let main = Repo::new(&format!("{name}-junction"));
        main.write("Cargo.toml", "[package]\nname = \"junction\"\n");
        main.write("scripts/install-app", "#!/bin/sh\n");
        main.git(&["add", "."]);
        main.git(&["commit", "-qm", "a Junction"]);
        let worktree = main.0.with_file_name(format!("junction-git-{name}-wt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&worktree);
        main.git(&["worktree", "add", "-q", "--detach", worktree.to_str().unwrap()]);
        Checkouts { main, worktree }
    }

    #[test]
    fn only_the_main_checkout_builds_updates() {
        let c = checkouts("builds");
        assert!(is_checkout(&c.worktree));
        assert!(builds_updates(&c.main.0));
        assert!(!builds_updates(&c.worktree), "a worktree's work goes through a pull request");
        assert!(!builds_updates(Path::new("/nowhere")));
    }
}
