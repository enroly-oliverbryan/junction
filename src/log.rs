//! Junction's log: what goes wrong in the background (a store write, a thread that didn't
//! start) that has no place in the UI. A Finder-launched app's stderr goes nowhere, so each line
//! goes to `~/Library/Logs/Junction/junction.log` too (beside the OpenCode service's log), moved
//! to `junction.log.1` when it passes `MAX_BYTES`.

use std::fmt::Arguments;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

const MAX_BYTES: u64 = 2 * 1024 * 1024;

static FILE: Mutex<Option<File>> = Mutex::new(None);

pub fn dir() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    home.join("Library/Logs/Junction")
}

fn path() -> PathBuf {
    dir().join("junction.log")
}

/// Logs a line: `crate::log::error(format_args!("saving failed: {e}"))`.
pub fn error(args: Arguments) {
    eprintln!("junction: {args}");
    // Tests and headless runs keep to stderr.
    if !crate::live() {
        return;
    }
    let mut file = FILE.lock().unwrap_or_else(|p| p.into_inner());
    if file.is_none() {
        *file = open();
    }
    let Some(f) = file.as_mut() else { return };
    let at = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
    let _ = writeln!(f, "{at} {args}");
    if f.metadata().is_ok_and(|m| m.len() > MAX_BYTES) {
        let _ = std::fs::rename(path(), path().with_extension("log.1"));
        *file = open();
    }
}

fn open() -> Option<File> {
    std::fs::create_dir_all(dir()).ok()?;
    OpenOptions::new().create(true).append(true).open(path()).ok()
}
