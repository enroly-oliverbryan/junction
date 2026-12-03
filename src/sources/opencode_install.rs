//! The `opencode` CLI on this Mac: which version is installed, the newest OpenCode 2 release, and
//! installing or updating it. Junction needs OpenCode 2 (its V2 service); OpenCode 1's installer
//! (`opencode.ai/install`) and npm package (`opencode-ai`) stop at 1.x, so a missing or 1.x CLI
//! gets OpenCode 2's installer (`opencode.ai/v2/install`, into `~/.opencode/bin`), and a 2.x one
//! updates itself (`opencode upgrade`, which keeps to however it was installed: curl, brew, npm).
//! An update restarts a running service so it runs the new version.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use super::opencode::{self, Status};
use super::shell_env::{self, home};

/// OpenCode 2's installer.
const INSTALLER: &str = "https://opencode.ai/v2/install";
/// The newest OpenCode 2 CLI release, as OpenCode 2's installer asks for it.
const LATEST: &str = "https://opencode.ai/update/api/latest/cli/npm";
/// The major version Junction's client speaks to.
pub const REQUIRED_MAJOR: u64 = 2;
/// Where OpenCode's installers put the CLI, relative to home.
const INSTALLS: [&str; 3] = [".opencode/bin/opencode", ".bun/bin/opencode", ".local/bin/opencode"];
/// How long an install or update gets (a download and an unpack).
const INSTALL_TIMEOUT: Duration = Duration::from_secs(300);
/// How long a restarted service gets to answer on its new version.
const RESTART_TIMEOUT: Duration = Duration::from_secs(30);

/// What Settings knows about the CLI.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cli {
    /// None: not installed.
    pub installed: Option<Installed>,
    /// The newest release; None when opencode.ai couldn't be asked.
    pub latest: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installed {
    pub path: PathBuf,
    /// As `opencode --version` says it, without the `v`; empty when it didn't say.
    pub version: String,
}

impl Cli {
    /// Installed, and OpenCode 2 or later: what Junction needs.
    pub fn usable(&self) -> bool {
        self.installed.as_ref().is_some_and(|i| major(&i.version).is_some_and(|m| m >= REQUIRED_MAJOR))
    }

    /// A release newer than the installed one is out.
    pub fn outdated(&self) -> bool {
        match (&self.installed, &self.latest) {
            (Some(i), Some(latest)) => newer(latest, &i.version),
            _ => false,
        }
    }
}

/// Where the installer's or the update's output goes, for when it fails.
pub fn log_path() -> PathBuf {
    home().join("Library/Logs/Junction/opencode-install.log")
}

/// The `opencode` CLI: on the login shell's PATH, else where its installers put it.
pub fn find() -> Option<PathBuf> {
    shell_env::find_cli("opencode", shell_env::path().as_deref(), &INSTALLS)
}

/// The installed CLI and its version. Blocking (it runs `opencode --version`).
pub fn installed() -> Option<Installed> {
    let path = find()?;
    let out = shell_env::command(&path).arg("--version").stdin(Stdio::null()).stderr(Stdio::null()).output().ok();
    let version = out.and_then(|o| parse_version(&String::from_utf8_lossy(&o.stdout))).unwrap_or_default();
    Some(Installed { path, version })
}

/// The newest OpenCode 2 release's version.
pub async fn latest(http: &reqwest::Client) -> Result<String, String> {
    let v: serde_json::Value = http.get(LATEST).send().await.and_then(|r| r.error_for_status()).map_err(|e| e.to_string())?.json().await.map_err(|e| e.to_string())?;
    v["version"].as_str().map(|s| s.trim_start_matches('v').to_owned()).filter(|s| !s.is_empty()).ok_or_else(|| "opencode.ai didn't say".into())
}

/// Installs OpenCode 2, or updates the installed one to `latest` (the newest when None), then
/// restarts a service running an older version. Blocking (minutes at worst): run it on its own
/// thread. The installed CLI after, or why it didn't take.
pub fn install(latest: Option<&str>) -> Result<Installed, String> {
    let log = log_path();
    if let Some(dir) = log.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let before = installed();
    let upgrade = before.as_ref().and_then(|i| major(&i.version)).is_some_and(|m| m >= REQUIRED_MAJOR);
    let mut cmd = match (&before, upgrade) {
        (Some(i), true) => {
            let mut c = shell_env::command(&i.path);
            c.arg("upgrade").args(latest);
            c
        }
        // Not installed, or OpenCode 1: OpenCode 2's installer, which `opencode upgrade` on 1.x
        // wouldn't move to.
        _ => {
            let mut c = shell_env::command(Path::new("/bin/bash"));
            c.args(["-c", &format!("curl -fsSL {INSTALLER} | bash")]);
            c
        }
    };
    run(&mut cmd, &log, INSTALL_TIMEOUT)?;
    let after = installed().ok_or("the installer finished, but no opencode CLI is on PATH or in ~/.opencode/bin")?;
    if major(&after.version).is_none_or(|m| m < REQUIRED_MAJOR) {
        let found = if after.version.is_empty() { "a version it didn't say".to_owned() } else { after.version.clone() };
        return Err(format!("{} is {found}, not OpenCode {REQUIRED_MAJOR}", after.path.display()));
    }
    restart_service(&after, &log)?;
    Ok(after)
}

/// A running service on another version than `cli`'s restarts onto it. One that isn't running is
/// left to Junction's own start (`opencode_service`).
fn restart_service(cli: &Installed, log: &Path) -> Result<(), String> {
    let Status::Connected { version, .. } = opencode::check() else { return Ok(()) };
    if version.trim_start_matches('v') == cli.version {
        return Ok(());
    }
    let mut cmd = shell_env::command(&cli.path);
    cmd.args(["service", "restart"]);
    run(&mut cmd, log, RESTART_TIMEOUT).map_err(|e| format!("OpenCode {} is installed, but its service didn't restart: {e}", cli.version))?;
    let deadline = Instant::now() + RESTART_TIMEOUT;
    while Instant::now() < deadline {
        if matches!(opencode::check(), Status::Connected { version, .. } if version.trim_start_matches('v') == cli.version) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Err(format!("OpenCode {} is installed, but the service still runs {version}: restart it with opencode service restart", cli.version))
}

/// Runs `cmd` to the end with its output in `log`, killing it after `timeout`.
fn run(cmd: &mut std::process::Command, log: &Path, timeout: Duration) -> Result<(), String> {
    let out = std::fs::OpenOptions::new().create(true).append(true).open(log).map_err(|e| format!("opening {}: {e}", log.display()))?;
    let err = out.try_clone().map_err(|e| e.to_string())?;
    let start = std::fs::metadata(log).map(|m| m.len()).unwrap_or(0);
    let mut child = cmd.stdin(Stdio::null()).stdout(out).stderr(err).spawn().map_err(|e| format!("running {:?}: {e}", cmd.get_program()))?;
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("it didn't finish within {}s (see {})", timeout.as_secs(), log.display()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(250)),
            Err(e) => return Err(e.to_string()),
        }
    };
    if status.success() {
        return Ok(());
    }
    let text = std::fs::read(log).map(|b| String::from_utf8_lossy(&b[(start as usize).min(b.len())..]).into_owned()).unwrap_or_default();
    let why = last_line(&text);
    Err(if why.is_empty() { format!("it exited ({status}); see {}", log.display()) } else { format!("{why} (see {})", log.display()) })
}

/// The output's last line with something in it, colour codes dropped.
fn last_line(out: &str) -> String {
    let plain = strip_ansi(out);
    plain.lines().map(str::trim).filter(|l| !l.is_empty()).next_back().unwrap_or("").to_owned()
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            // CSI: ESC [ ... final byte in @..~
            if chars.next() == Some('[') {
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// `opencode --version`'s version: its last word, without a `v` (`opencode v2.4.3`, `2.4.3`).
fn parse_version(out: &str) -> Option<String> {
    let word = out.lines().map(str::trim).rfind(|l| !l.is_empty())?.split_whitespace().next_back()?;
    let v = word.trim_start_matches('v');
    v.starts_with(|c: char| c.is_ascii_digit()).then(|| v.to_owned())
}

/// The numbers before any `-` (`2.4.3-beta` → [2, 4, 3]); None when it doesn't start with one.
fn numbers(v: &str) -> Option<Vec<u64>> {
    let core = v.trim_start_matches('v').split(['-', '+']).next()?;
    core.split('.').map(|p| p.parse().ok()).collect()
}

pub fn major(v: &str) -> Option<u64> {
    numbers(v)?.first().copied()
}

/// `a` is a later release than `b`.
fn newer(a: &str, b: &str) -> bool {
    match (numbers(a), numbers(b)) {
        (Some(a), Some(b)) => a > b,
        (Some(_), None) => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_version_opencode_prints() {
        assert_eq!(parse_version("opencode v2.4.3\n").as_deref(), Some("2.4.3"));
        assert_eq!(parse_version("1.19.6").as_deref(), Some("1.19.6"));
        assert_eq!(parse_version("Welcome\nopencode v2.4.3"), Some("2.4.3".into()), "the last line");
        assert_eq!(parse_version("error: no"), None);
        assert_eq!(parse_version(""), None);
    }

    #[test]
    fn compares_versions_by_number() {
        assert!(newer("2.4.4", "2.4.3"));
        assert!(newer("2.10.0", "2.9.9"), "numerically, not as text");
        assert!(!newer("2.4.3", "2.4.3"));
        assert!(newer("2.4.4", ""), "anything beats a version that didn't read");
        assert_eq!(major("v1.19.6"), Some(1));
        assert_eq!(major("2.4.3-beta.1"), Some(2));
        assert_eq!(major(""), None);
    }

    #[test]
    fn opencode_2_is_usable_and_1_isnt() {
        let cli = |v: &str, latest: Option<&str>| Cli { installed: Some(Installed { path: "/x/opencode".into(), version: v.into() }), latest: latest.map(Into::into) };
        assert!(cli("2.4.3", None).usable());
        assert!(!cli("1.19.6", None).usable());
        assert!(!cli("", None).usable(), "a version that didn't read isn't trusted");
        assert!(!Cli::default().usable(), "not installed");
        assert!(cli("2.4.3", Some("2.4.4")).outdated());
        assert!(!cli("2.4.4", Some("2.4.4")).outdated());
        assert!(!cli("2.4.4", None).outdated(), "no latest: nothing to say");
    }

    #[test]
    fn the_failure_line_is_the_last_one_without_colour() {
        assert_eq!(last_line("Installing\n\u{1b}[0;31mError: Failed to fetch version information\u{1b}[0m\n\n"), "Error: Failed to fetch version information");
        assert_eq!(last_line(""), "");
    }
}
