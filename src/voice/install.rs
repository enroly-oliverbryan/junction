//! Installing Caramel-2 for the master's voice, as its README sets it up: its repository cloned
//! at the revision `caramel_server.py` was written against, a Python 3.12 venv made with `uv`
//! (installed first with Astral's installer when it's missing, without touching shell profiles),
//! its requirements, and its weights from Hugging Face (about 2.4 GB). Each step is skipped when
//! it's done already, so a failed install picks up where it stopped. Output goes to
//! `~/Library/Logs/Junction/caramel-install.log`.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use crate::sources::shell_env;

const REPO: &str = "https://github.com/naklecha/caramel-2.git";
/// The revision `assets/voice/caramel_server.py` imports `caramel.py` from.
const REVISION: &str = "f44268ee688ffb1d857c65905e0e35a5e5dd30f8";
const MODEL: &str = "naklecha/caramel-2";
pub const WEIGHTS: [&str; 5] = ["config.json", "tokenizer.json", "model.safetensors", "vocoder.safetensors", "voices.safetensors"];
/// The weights' size, for the download's progress.
const WEIGHT_BYTES: u64 = 2_390_000_000;
const UV_INSTALLER: &str = "https://astral.sh/uv/install.sh";
/// Where Astral's installer puts `uv`, relative to home.
const UV_INSTALLS: [&str; 3] = [".local/bin/uv", ".cargo/bin/uv", ".uv/bin/uv"];
/// Any one step: a clone, a download of 2.4 GB on a slow line.
const STEP_TIMEOUT: Duration = Duration::from_secs(60 * 60);

pub fn log_path() -> PathBuf {
    crate::log::dir().join("caramel-install.log")
}

/// What the install is doing.
#[derive(Clone, Debug, PartialEq)]
pub enum Progress {
    Step(&'static str),
    /// The weights' download: the share done.
    Downloading(f32),
    Done(Result<(), String>),
}

/// An install under way: its news, and the waker its thread calls.
pub struct Install {
    pub progress: Receiver<Progress>,
}

impl Install {
    pub fn start(dir: PathBuf, wake: rune::Waker) -> Install {
        let (tx, progress) = mpsc::channel();
        let tell = move |p: Progress| {
            let _ = tx.send(p);
            wake();
        };
        let _ = std::thread::Builder::new().name("junction-caramel-install".into()).spawn(move || {
            let done = install(&dir, &tell);
            if let Err(e) = &done {
                crate::log::error(format_args!("installing Caramel-2: {e}"));
            }
            tell(Progress::Done(done));
        });
        Install { progress }
    }
}

fn install(dir: &Path, tell: &dyn Fn(Progress)) -> Result<(), String> {
    let log = log_path();
    if let Some(d) = log.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    if !dir.join("caramel.py").exists() {
        if dir.read_dir().is_ok_and(|mut d| d.next().is_some()) {
            return Err(format!("{} has other files in it: pick an empty folder, or remove it", dir.display()));
        }
        tell(Progress::Step("Downloading Caramel-2"));
        if let Some(parent) = dir.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("creating {}: {e}", parent.display()))?;
        }
        run(shell_env::command(Path::new("git")).args(["clone", "--quiet", REPO]).arg(dir), &log, &|| {})?;
        run(shell_env::command(Path::new("git")).arg("-C").arg(dir).args(["checkout", "--quiet", REVISION]), &log, &|| {})?;
    }
    let python = dir.join(".venv/bin/python");
    if !python.exists() || !dir.join(".venv/bin/hf").exists() {
        let uv = match uv() {
            Some(uv) => uv,
            None => {
                tell(Progress::Step("Installing uv"));
                let mut c = shell_env::command(Path::new("/bin/sh"));
                c.args(["-c", &format!("curl -LsSf {UV_INSTALLER} | sh")]).env("UV_NO_MODIFY_PATH", "1");
                run(&mut c, &log, &|| {})?;
                uv().ok_or("uv's installer finished, but uv isn't in ~/.local/bin")?
            }
        };
        tell(Progress::Step("Setting up Python"));
        if !python.exists() {
            run(shell_env::command(&uv).current_dir(dir).args(["venv", "--python", "3.12", ".venv"]), &log, &|| {})?;
        }
        tell(Progress::Step("Installing Caramel-2's packages"));
        run(shell_env::command(&uv).current_dir(dir).args(["pip", "install", "--python", ".venv/bin/python", "-r", "requirements.txt"]), &log, &|| {})?;
    }
    if !weights_present(dir) {
        tell(Progress::Step("Downloading the voice model"));
        let weights = dir.join("weights");
        let tick = || tell(Progress::Downloading((size(&weights) as f32 / WEIGHT_BYTES as f32).min(0.99)));
        run(shell_env::command(&dir.join(".venv/bin/hf")).current_dir(dir).args(["download", MODEL]).args(WEIGHTS).args(["--local-dir", "weights"]), &log, &tick)?;
    }
    if !installed(dir) {
        return Err(format!("the install finished, but Caramel-2 isn't complete at {} (see {})", dir.display(), log.display()));
    }
    Ok(())
}

/// Whether Caramel-2 is ready at `dir`: its code, its venv and its weights.
pub fn installed(dir: &Path) -> bool {
    dir.join(".venv/bin/python").exists() && dir.join("caramel.py").exists() && weights_present(dir)
}

fn weights_present(dir: &Path) -> bool {
    WEIGHTS.iter().all(|w| dir.join("weights").join(w).is_file())
}

fn uv() -> Option<PathBuf> {
    shell_env::find_cli("uv", shell_env::path().as_deref(), &UV_INSTALLS)
}

/// The bytes under `dir`, `hf`'s partial downloads included.
fn size(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else { return 0 };
    entries
        .flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => size(&e.path()),
            Ok(_) => e.metadata().map(|m| m.len()).unwrap_or(0),
            Err(_) => 0,
        })
        .sum()
}

/// Runs `cmd` to the end with its output in `log`, calling `tick` while it runs.
fn run(cmd: &mut Command, log: &Path, tick: &dyn Fn()) -> Result<(), String> {
    let out = std::fs::OpenOptions::new().create(true).append(true).open(log).map_err(|e| format!("opening {}: {e}", log.display()))?;
    let err = out.try_clone().map_err(|e| e.to_string())?;
    let start = std::fs::metadata(log).map(|m| m.len()).unwrap_or(0);
    let what = format!("{} {}", cmd.get_program().to_string_lossy(), cmd.get_args().next().map(|a| a.to_string_lossy().into_owned()).unwrap_or_default());
    let mut child = cmd.stdin(Stdio::null()).stdout(out).stderr(err).spawn().map_err(|e| format!("running {what}: {e}"))?;
    let deadline = Instant::now() + STEP_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{what} didn't finish within an hour (see {})", log.display()));
            }
            Ok(None) => {
                tick();
                std::thread::sleep(Duration::from_millis(500));
            }
            Err(e) => return Err(e.to_string()),
        }
    };
    if status.success() {
        return Ok(());
    }
    let text = std::fs::read(log).map(|b| String::from_utf8_lossy(&b[(start as usize).min(b.len())..]).into_owned()).unwrap_or_default();
    let why = crate::sources::opencode_install::last_line(&text);
    Err(if why.is_empty() { format!("{what} failed ({status}); see {}", log.display()) } else { format!("{what}: {why} (see {})", log.display()) })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Installs Caramel-2 into `JUNCTION_CARAMEL_DIR`, a step at a time as Settings does:
    /// `cargo test installs_caramel -- --ignored --nocapture`.
    #[test]
    #[ignore = "installs Caramel-2 (downloads)"]
    fn installs_caramel() {
        let dir = PathBuf::from(std::env::var("JUNCTION_CARAMEL_DIR").unwrap());
        let started = Instant::now();
        let r = install(&dir, &|p| eprintln!("{:>6.1}s {p:?}", started.elapsed().as_secs_f32()));
        r.unwrap();
        assert!(installed(&dir));
    }

    #[test]
    fn installed_needs_the_code_the_venv_and_every_weight() {
        let dir = std::env::temp_dir().join(format!("junction-caramel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".venv/bin")).unwrap();
        std::fs::create_dir_all(dir.join("weights")).unwrap();
        std::fs::write(dir.join("caramel.py"), "").unwrap();
        std::fs::write(dir.join(".venv/bin/python"), "").unwrap();
        for w in &WEIGHTS[..4] {
            std::fs::write(dir.join("weights").join(w), "").unwrap();
        }
        assert!(!installed(&dir), "a weight is missing");
        std::fs::write(dir.join("weights").join(WEIGHTS[4]), "").unwrap();
        assert!(installed(&dir));
        assert_eq!(size(&dir.join("weights")), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
