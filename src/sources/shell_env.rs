//! The login shell's environment, and finding a CLI with it. A Finder launch has a bare PATH, so
//! the CLIs Junction runs (`opencode`, `claude`, `codex`) are found on the user's login shell's
//! PATH and run with its environment, as OpenCode Desktop's sidecar does
//! (`apps/desktop/src/workspace/servers/sidecar/shell_env.rs` in anomalyco/opencode's `packages/desktop`).

use std::collections::HashMap;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{OnceLock, mpsc};
use std::time::Duration;

/// How long the login shell gets to print its environment (Desktop's `PROBE_TIMEOUT`).
const SHELL_TIMEOUT: Duration = Duration::from_secs(5);

pub fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default()
}

/// The login shell's environment (`$SHELL -il -c 'env -0'`, else `-l`), read once per run; None
/// if it didn't answer in time. Blocking the first time (about half a second).
pub fn login_env() -> Option<&'static HashMap<String, String>> {
    static ENV: OnceLock<Option<HashMap<String, String>>> = OnceLock::new();
    ENV.get_or_init(|| {
        let shell = std::env::var("SHELL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/zsh".into());
        ["-il", "-l"].into_iter().find_map(|mode| shell_env(&shell, mode))
    })
    .as_ref()
}

/// Printed before `env -0`, so what a profile prints to stdout first is told apart.
const MARKER: &str = "__JUNCTION_ENV__";

fn shell_env(shell: &str, mode: &str) -> Option<HashMap<String, String>> {
    let mut child = Command::new(shell)
        .args([mode, "-c", &format!("printf '\\0{MARKER}\\0'; env -0")])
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
        // The whole group (it's the shell's own): something the profile started may hold the
        // pipe open after the shell goes.
        let _ = Command::new("/bin/kill").args(["-KILL", &format!("-{}", child.id())]).status();
        let _ = child.kill();
        let _ = child.wait();
        return None;
    };
    let ok = child.wait().is_ok_and(|s| s.success());
    let env = parse_env(&String::from_utf8_lossy(&buf));
    (ok && env.contains_key("PATH")).then_some(env)
}

/// `env -0`'s output after the marker (anything a profile printed before it is dropped).
fn parse_env(out: &str) -> HashMap<String, String> {
    let marker = format!("\0{MARKER}\0");
    let env = out.split_once(&marker).map_or(out, |(_, env)| env);
    env.split('\0').filter_map(|kv| kv.split_once('=').map(|(k, v)| (k.to_owned(), v.to_owned()))).collect()
}

/// The login shell's PATH, else Junction's own.
pub fn path() -> Option<String> {
    login_env().and_then(|e| e.get("PATH").cloned()).or_else(|| std::env::var("PATH").ok())
}

/// The CLI `name`: on `path`, else in `installs` (relative to home: where its installer puts
/// it), else Homebrew's and `/usr/local/bin`.
pub fn find_cli(name: &str, path: Option<&str>, installs: &[&str]) -> Option<PathBuf> {
    let on_path = path.into_iter().flat_map(|p| p.split(':')).map(|dir| Path::new(dir).join(name));
    let installs = installs.iter().map(|p| home().join(p));
    let system = ["/opt/homebrew/bin", "/usr/local/bin"].map(|dir| Path::new(dir).join(name));
    on_path.chain(installs).chain(system).find(|p| p.is_file())
}

/// `cli` run from home with the login shell's environment (when it answered), and Junction's own
/// `XDG_*` and `OPENCODE_*` on top: where OpenCode keeps its state is Junction's to say, so the
/// CLIs it runs find the same service it does.
pub fn command(cli: &Path) -> Command {
    let mut cmd = Command::new(cli);
    cmd.current_dir(home());
    if let Some(env) = login_env() {
        cmd.env_clear().envs(env).envs(std::env::vars().filter(|(k, _)| k.starts_with("XDG_") || k.starts_with("OPENCODE_")));
    }
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_cli_on_the_given_path_first() {
        let dir = std::env::temp_dir().join(format!("junction-cli-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("opencode"), "").unwrap();
        let found = find_cli("opencode", Some(&format!("/nowhere:{}", dir.display())), &[]);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(found, Some(dir.join("opencode")));
    }

    #[test]
    fn what_a_profile_prints_first_is_dropped() {
        let out = format!("Welcome!\nlast login\0{MARKER}\0PATH=/bin\0HOME=/Users/sam\0");
        let env = parse_env(&out);
        assert_eq!(env.get("PATH").map(String::as_str), Some("/bin"));
        assert_eq!(env.len(), 2);
        assert_eq!(parse_env("PATH=/bin\0").get("PATH").map(String::as_str), Some("/bin"), "no marker: all of it");
    }

    /// Reads this Mac's login shell: `cargo test login_shell -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_login_shell_env() {
        let env = login_env().expect("the login shell answers");
        println!("PATH={}", env["PATH"]);
        for name in ["opencode", "claude", "codex"] {
            println!("{name}={:?}", find_cli(name, path().as_deref(), &[]));
        }
    }
}
