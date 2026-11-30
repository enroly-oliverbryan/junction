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
    if let Some(env) = env {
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
            let tail = std::fs::read_to_string(&log).unwrap_or_default();
            let tail = tail.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_owned();
            return Err(if tail.is_empty() { format!("it exited ({exit})") } else { format!("it exited ({exit}): {tail}") });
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

#[cfg(test)]
mod tests {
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

    /// Reads this Mac's login shell: `cargo test login_shell -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_login_shell_env() {
        let env = login_env().expect("the login shell answers");
        println!("PATH={}", env["PATH"]);
        println!("cli={:?}", find_cli(env.get("PATH").map(String::as_str)));
    }
}
