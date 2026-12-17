//! The editor file links open in: one of OpenCode Desktop's macOS editors that's installed
//! (OpenCode Desktop's `open-in`: VS Code, Cursor, Zed, Sublime Text, ...), or the system's default
//! app for the file (`Settings::editor` None). VS Code and Cursor open at the link's line, through
//! their `file` URL scheme; the rest open the file.

use std::path::{Path, PathBuf};

use opencode_feature_open_in::{APPS, Launcher, Mac, icon_of, label_of};

/// Desktop's apps that aren't editors (they open a folder, not a file).
const NOT_EDITORS: [&str; 4] = ["terminal", "iterm2", "ghostty", "warp"];

/// Every editor this Mac could have, by id: what Settings offers once it's found installed.
pub fn known() -> impl Iterator<Item = &'static str> {
    APPS.iter().map(|a| a.id).filter(|id| !NOT_EDITORS.contains(id))
}

pub fn label(id: &str) -> &'static str {
    label_of(id)
}

/// The installed editors, by id (asks Launch Services: run it off the UI thread).
pub fn installed() -> Vec<&'static str> {
    let bundles: Vec<&'static str> = known().filter_map(|id| APPS.iter().find(|a| a.id == id)).map(|a| a.open_with).collect();
    let found = Mac.installed(&bundles);
    known().filter(|id| APPS.iter().any(|a| a.id == *id && found.contains(&a.open_with))).collect()
}

/// A file to open, maybe at a line and column.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub path: PathBuf,
    pub line: Option<u32>,
    pub column: Option<u32>,
}

/// The file a link names: a `file://` URL or a path, with a trailing `:line[:col]` or `#L12`,
/// relative ones read against `dir`. None when there's no such file.
pub fn target(url: &str, dir: Option<&Path>) -> Option<Target> {
    let raw = url.strip_prefix("file://").unwrap_or(url);
    let (raw, anchor_line) = match raw.split_once('#') {
        Some((p, a)) => (p, a.strip_prefix('L').and_then(|l| l.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok())),
        None => (raw, None),
    };
    // `src/main.rs`, `src/main.rs:42`, `src/main.rs:42:7`: the path, and what numbers follow it.
    let mut candidates = vec![(raw.to_owned(), Vec::new())];
    let (mut rest, mut numbers) = (raw, Vec::new());
    while let Some((head, tail)) = rest.rsplit_once(':') {
        let Ok(n) = tail.parse::<u32>() else { break };
        numbers.insert(0, n);
        rest = head;
        candidates.push((rest.to_owned(), numbers.clone()));
    }
    candidates.into_iter().rev().find_map(|(p, nums)| {
        let p = PathBuf::from(p);
        let path = if p.is_relative() { dir?.join(p) } else { p };
        path.exists().then(|| Target { path, line: nums.first().copied().or(anchor_line), column: nums.get(1).copied() })
    })
}

/// What "Open in …" names: the editor, or Finder for the system default (a folder opens there).
pub fn open_in_label(editor: Option<&str>) -> String {
    format!("Open in {}", editor.map_or("Finder", label))
}

/// OpenCode Desktop's mark for `editor` in a dark or light appearance. None for Finder and the
/// editors Desktop draws from PNGs (TextMate, Xcode): those keep "Open in …" as text.
pub fn mark(editor: Option<&str>, dark: bool) -> Option<&'static rune::Icon> {
    rune_theme_opencode::app_icons::named(icon_of(editor?), dark)
}

/// The editor's app icon name, for opencode-ui's menu rows (`Item::app_icon`).
pub fn icon_name(id: &str) -> &'static str {
    icon_of(id)
}

/// Opens the folder `dir` in `editor` (None: Finder), then each of `files` (None: the system
/// default for each), one after another so the editor has the folder's window to put them in.
/// Blocking: run it off the UI thread.
pub fn open_folder(dir: &Path, files: &[PathBuf], editor: Option<&str>) -> Result<(), String> {
    for path in std::iter::once(dir).chain(files.iter().map(PathBuf::as_path)) {
        open_now(&Target { path: path.to_path_buf(), line: None, column: None }, editor).map_err(|e| format!("Opening {}: {e}", path.display()))?;
    }
    Ok(())
}

/// `open_folder` with no files, spawned: never blocks.
pub fn open_dir(dir: &Path, editor: Option<&str>) {
    let dir = dir.to_path_buf();
    let editor = editor.map(str::to_owned);
    let _ = std::thread::Builder::new().name("junction-open-editor".into()).spawn(move || {
        if let Err(e) = open_folder(&dir, &[], editor.as_deref()) {
            crate::log::error(format_args!("{e}"));
        }
    });
}

/// Opens `t` in `editor` (None: the system default for the file). Spawns: never blocks.
pub fn open(t: &Target, editor: Option<&str>) {
    let t = t.clone();
    let editor = editor.map(str::to_owned);
    let _ = std::thread::Builder::new().name("junction-open-editor".into()).spawn(move || {
        if let Err(e) = open_now(&t, editor.as_deref()) {
            crate::log::error(format_args!("opening {}: {e}", t.path.display()));
        }
    });
}

fn open_now(t: &Target, editor: Option<&str>) -> Result<(), String> {
    if !crate::live() {
        return Ok(());
    }
    let path = t.path.to_string_lossy();
    // VS Code and Cursor take a line in their URL scheme (`vscode://file/<path>:<line>:<col>`).
    if let (Some(scheme @ ("vscode" | "cursor")), Some(line)) = (editor, t.line) {
        let url = format!("{scheme}://file{}:{line}:{}", crate::sources::url_path(&path), t.column.unwrap_or(1));
        return run("/usr/bin/open", &[&url]);
    }
    match editor.and_then(|id| APPS.iter().find(|a| a.id == id)) {
        Some(app) => Mac.open(&path, None, Some(app.open_with)),
        None => run("/usr/bin/open", &["--", &path]),
    }
}

fn run(cmd: &str, args: &[&str]) -> Result<(), String> {
    let out = std::process::Command::new(cmd).args(args).output().map_err(|e| e.to_string())?;
    if out.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&out.stderr).trim().to_owned()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_names_a_file_and_its_line() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let main = dir.join("src/main.rs");
        let at = |line, column| Some(Target { path: main.clone(), line, column });
        assert_eq!(target("src/main.rs", Some(dir)), at(None, None));
        assert_eq!(target("src/main.rs:42", Some(dir)), at(Some(42), None));
        assert_eq!(target("src/main.rs:42:7", Some(dir)), at(Some(42), Some(7)));
        assert_eq!(target(&format!("file://{}#L3", main.display()), None), at(Some(3), None));
        assert_eq!(target("src/nope.rs:4", Some(dir)), None);
        assert_eq!(target("src/main.rs", None), None, "relative, with no folder to read it in");
    }

    /// Asks Launch Services on this Mac: `cargo test live_editors -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_editors() {
        let found = installed();
        println!("{:?}", found.iter().map(|id| (*id, label(id))).collect::<Vec<_>>());
    }

    #[test]
    fn paths_are_encoded_for_editor_urls() {
        assert_eq!(crate::sources::url_path("/Users/sam/work/lumen/src/a_b-c.rs"), "/Users/sam/work/lumen/src/a_b-c.rs");
        assert_eq!(crate::sources::url_path("/Users/sam/My Repo/#1?.rs"), "/Users/sam/My%20Repo/%231%3F.rs");
    }

    #[test]
    fn terminals_aren_t_editors() {
        let ids: Vec<&str> = known().collect();
        assert!(ids.contains(&"vscode") && ids.contains(&"zed"));
        assert!(!ids.contains(&"terminal") && !ids.contains(&"iterm2"));
    }
}
