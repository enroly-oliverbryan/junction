//! Starts OpenCode's background service when it isn't running, as OpenCode Desktop's sidecar
//! does (`apps/desktop/src/workspace/servers/sidecar` in opencode-rune): find the `opencode`
//! CLI, run `opencode serve --service` detached with the login shell's environment (a Finder
//! launch has a bare PATH, and the agent's commands need the user's), and wait for the service
//! to register and answer. The service outlives Junction and is shared with OpenCode Desktop and
//! the CLI, which find it the same way.

use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::opencode::{Status, check};
use super::shell_env::{self, home};

/// How long a started service gets to register and answer.
const START_TIMEOUT: Duration = Duration::from_secs(30);

/// Where the service's output goes, for when it won't start.
pub fn log_path() -> PathBuf {
    home().join("Library/Logs/Junction/opencode-service.log")
}

/// Starts the service and waits until it answers. Blocking (seconds): run it off the UI thread.
pub fn start() -> Result<Status, String> {
    let env = shell_env::login_env().cloned();
    let installs = [".opencode/bin/opencode", ".bun/bin/opencode", ".local/bin/opencode"];
    let cli = shell_env::find_cli("opencode", shell_env::path().as_deref(), &installs).ok_or("the opencode CLI isn't installed (looked on PATH and in ~/.opencode/bin)")?;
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
        let svc: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(std::path::Path::new(&state).join("opencode/service.json")).unwrap()).unwrap();
        let pid = svc["pid"].as_i64().unwrap();
        let _ = Command::new("kill").arg(pid.to_string()).status();
        assert!(matches!(status, Ok(Status::Connected { .. })), "{status:?}");
        let log = std::fs::read_to_string(log_path()).unwrap_or_default();
        println!("log: {} lines", log.lines().count());
    }
}
