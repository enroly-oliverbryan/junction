//! Starts OpenCode's background service when it isn't running, as OpenCode Desktop's sidecar
//! does (`apps/desktop/src/workspace/servers/sidecar` in opencode-rune): find the `opencode`
//! CLI, run `opencode serve --service` detached with the login shell's environment (a Finder
//! launch has a bare PATH, and the agent's commands need the user's), and wait for the service
//! to register and answer. The service outlives Junction and is shared with OpenCode Desktop and
//! the CLI, which find it the same way.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use super::opencode::{Status, check};

/// How long the login shell gets to print its environment (Desktop's `PROBE_TIMEOUT`).
const SHELL_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a started service gets to register and answer.
const START_TIMEOUT: Duration = Duration::from_secs(30);

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default()
}

/// Where the service's output goes, for when it won't start.
pub fn log_path() -> PathBuf {
    home().join("Library/Logs/Junction/opencode-service.log")
}

/// The login shell's environment (`$SHELL -il -c 'env -0'`, else `-l`), or None if it didn't
/// answer in time.
fn login_env() -> Option<HashMap<String, String>> {
    let shell = std::env::var("SHELL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/zsh".into());
    ["-il", "-l"].into_iter().find_map(|mode| shell_env(&shell, mode))
}

fn shell_env(shell: &str, mode: &str) -> Option<HashMap<String, String>> {
    let mut child = Command::new(shell)
        .args([mode, "-c", "env -0"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .current_dir(home())
        .process_group(0)
        .spawn()
        .ok()?;
    let mut out = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = out.read_to_end(&mut buf);
        let _ = tx.send(buf);
    });
    let Ok(buf) = rx.recv_timeout(SHELL_TIMEOUT) else {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    };
    let ok = child.wait().is_ok_and(|s| s.success());
    let env: HashMap<String, String> = String::from_utf8_lossy(&buf)
        .split('\0')
        .filter_map(|kv| kv.split_once('=').map(|(k, v)| (k.to_owned(), v.to_owned())))
        .collect();
    (ok && env.contains_key("PATH")).then_some(env)
}

/// The `opencode` CLI: on `path` (the login shell's), else where OpenCode installs it.
fn find_cli(path: Option<&str>) -> Option<PathBuf> {
    let on_path = path.into_iter().flat_map(|p| p.split(':')).map(|dir| Path::new(dir).join("opencode"));
    let installs = [".opencode/bin/opencode", ".bun/bin/opencode", ".local/bin/opencode"].map(|p| home().join(p));
    let system = ["/opt/homebrew/bin/opencode", "/usr/local/bin/opencode"].map(PathBuf::from);
    on_path.chain(installs).chain(system).find(|p| p.is_file())
}

/// Starts the service and waits until it answers. Blocking (seconds): run it off the UI thread.
pub fn start() -> Result<Status, String> {
    let env = login_env();
    let path = env.as_ref().and_then(|e| e.get("PATH").cloned()).or_else(|| std::env::var("PATH").ok());
    let cli = find_cli(path.as_deref()).ok_or("the opencode CLI isn't installed (looked on PATH and in ~/.opencode/bin)")?;
    let log = log_path();
    if let Some(dir) = log.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let stderr = std::fs::File::create(&log).map(Stdio::from).unwrap_or_else(|_| Stdio::null());
    let mut cmd = Command::new(&cli);
    cmd.args(["serve", "--service"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(stderr).current_dir(home());
    if let Some(mut env) = env {
        // Junction's own say over where OpenCode keeps its state wins: `check` finds the
        // registration under Junction's `XDG_STATE_HOME`, so the service must write it there.
        env.extend(std::env::vars().filter(|(k, _)| k.starts_with("XDG_") || k.starts_with("OPENCODE_")));
        cmd.env_clear().envs(env);
    }
    // Its own process group: Junction quitting (or a signal to it) doesn't take the service down.
    let mut child = cmd.process_group(0).spawn().map_err(|e| format!("running {}: {e}", cli.display()))?;
    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        if let Status::Connected { .. } = check() {
            // Reap it whenever it exits, so it never lingers as a zombie of Junction's.
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            return Ok(check());
        }
        if let Ok(Some(exit)) = child.try_wait() {
            let why = why_it_exited(&std::fs::read_to_string(&log).unwrap_or_default());
            return Err(if why.is_empty() { format!("it exited ({exit})") } else { format!("it exited ({exit}): {why}") });
        }
        if Instant::now() >= deadline {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            return Err(format!("it didn't answer within {}s (see {})", START_TIMEOUT.as_secs(), log.display()));
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}

/// The line of the service's output that says why it stopped: its first `Error:` (a stack and
/// its causes follow it), else the last line.
fn why_it_exited(log: &str) -> String {
    let lines = || log.lines().map(str::trim).filter(|l| !l.is_empty());
    lines().find_map(|l| l.strip_prefix("Error:")).or_else(|| lines().next_back()).unwrap_or("").trim().to_owned()
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_error_line_says_why_it_exited_not_the_stack_after_it() {
        let log = "Starting\nError: Managed service port 49374 is already in use.\n    at <anonymous> {\n  [cause]: ServeError\n}\n";
        assert_eq!(why_it_exited(log), "Managed service port 49374 is already in use.");
        assert_eq!(why_it_exited("starting\nkilled\n"), "killed");
    }

    use super::*;

    #[test]
    fn finds_the_cli_on_the_given_path_first() {
        let dir = std::env::temp_dir().join(format!("junction-cli-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("opencode"), "").unwrap();
        let found = find_cli(Some(&format!("/nowhere:{}", dir.display())));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(found, Some(dir.join("opencode")));
    }

    /// Starts a second service, isolated from the user's, and stops it. Its state, data and
    /// config go in a scratch folder, with a port of its own (unset, it takes the user's):
    /// `export D=$(mktemp -d) XDG_STATE_HOME=$D/state XDG_DATA_HOME=$D/data XDG_CONFIG_HOME=$D/config;
    /// opencode service set port 49999; cargo test live_service_start -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_service_start() {
        let state = std::env::var("XDG_STATE_HOME").expect("XDG_STATE_HOME set to a scratch folder, not the user's");
        assert!(std::env::var("XDG_DATA_HOME").is_ok() && std::env::var("XDG_CONFIG_HOME").is_ok(), "XDG_DATA_HOME and XDG_CONFIG_HOME too (the config holds the service's port)");
        assert!(state.starts_with(std::env::temp_dir().to_str().unwrap()) || state.starts_with("/var/folders") || state.starts_with("/tmp"), "{state} isn't a scratch folder");
        assert!(matches!(check(), Status::NotRunning { .. }), "nothing runs there yet");
        let started = Instant::now();
        let status = start();
        println!("{status:?} after {:?}", started.elapsed());
        let svc: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(Path::new(&state).join("opencode/service.json")).unwrap()).unwrap();
        let pid = svc["pid"].as_i64().unwrap();
        let _ = Command::new("kill").arg(pid.to_string()).status();
        assert!(matches!(status, Ok(Status::Connected { .. })), "{status:?}");
        let log = std::fs::read_to_string(log_path()).unwrap_or_default();
        println!("log: {} lines", log.lines().count());
    }

    /// Reads this Mac's login shell: `cargo test login_shell -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_login_shell_env() {
        let env = login_env().expect("the login shell answers");
        println!("PATH={}", env["PATH"]);
        println!("cli={:?}", find_cli(env.get("PATH").map(String::as_str)));
    }
}
