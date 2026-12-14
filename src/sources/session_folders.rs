//! Folders for sessions started without a checkout: each gets a fresh, empty folder of its own
//! under `~/Library/Application Support/Junction/sessions/`, named from its prompt
//! (`opencode::worktree_name`), never a repository. Settings › Checkouts reads what they hold
//! and purges them (`purge`). Blocking.

use std::path::{Path, PathBuf};

/// `AgentSession::checkout` for a session in one of these folders.
pub const NAME: &str = "No checkout";

/// The folder they're all in.
pub fn root() -> PathBuf {
    crate::store::app_dir().join("sessions")
}

/// `root` as shown: under `~`.
pub fn root_label() -> String {
    let root = root();
    match std::env::var_os("HOME").map(PathBuf::from).and_then(|h| root.strip_prefix(h).ok().map(Path::to_path_buf)) {
        Some(rest) => format!("~/{}", rest.display()),
        None => root.display().to_string(),
    }
}

/// Whether `dir` is one of the session folders (`root`'s child).
pub fn owns(dir: &str) -> bool {
    owned_by(&root(), Path::new(dir))
}

fn owned_by(root: &Path, dir: &Path) -> bool {
    dir.parent() == Some(root)
}

/// Makes a new, empty folder under `root` for a session named `name` (None: "session"), adding
/// "-2" and on when the name is taken.
pub fn create(name: Option<&str>) -> Result<PathBuf, String> {
    create_in(&root(), name)
}

fn create_in(root: &Path, name: Option<&str>) -> Result<PathBuf, String> {
    std::fs::create_dir_all(root).map_err(|e| format!("making {}: {e}", root.display()))?;
    let base = name.unwrap_or("session");
    for n in 1..1000 {
        let dir = root.join(if n == 1 { base.to_owned() } else { format!("{base}-{n}") });
        match std::fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("making {}: {e}", dir.display())),
        }
    }
    Err(format!("no free folder name for {base} in {}", root.display()))
}

/// What the session folders hold.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub folders: usize,
    pub bytes: u64,
}

/// The session folders' count and size. None there yet: zero.
pub fn usage() -> Usage {
    usage_in(&root())
}

fn usage_in(root: &Path) -> Usage {
    let folders = children(root);
    Usage { folders: folders.len(), bytes: folders.iter().map(|d| size(d)).sum() }
}

/// What a purge did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Purged {
    /// The folders removed.
    pub removed: Vec<String>,
    pub bytes: u64,
    /// Folders left as they're in use (`keep`).
    pub kept: usize,
    /// OpenCode sessions deleted with the folders (`opencode::delete_sessions_in`).
    pub sessions: usize,
    /// Folders that couldn't be removed, and why.
    pub errors: Vec<String>,
}

/// Removes every session folder but those in `keep` (sessions running or waiting on the user).
pub fn purge(keep: &[String]) -> Purged {
    purge_in(&root(), keep)
}

fn purge_in(root: &Path, keep: &[String]) -> Purged {
    let mut out = Purged::default();
    for dir in children(root) {
        if keep.iter().any(|k| Path::new(k) == dir) {
            out.kept += 1;
            continue;
        }
        let bytes = size(&dir);
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => {
                out.bytes += bytes;
                out.removed.push(dir.to_string_lossy().into_owned());
            }
            Err(e) => out.errors.push(format!("{}: {e}", dir.display())),
        }
    }
    out
}

/// `root`'s folders.
fn children(root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(root) else { return Vec::new() };
    let mut dirs: Vec<PathBuf> = entries.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| e.path()).collect();
    dirs.sort();
    dirs
}

/// The bytes of the files under `path`, symlinks not followed.
fn size(path: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else { return 0 };
    if !meta.is_dir() {
        return meta.len();
    }
    std::fs::read_dir(path).map(|entries| entries.flatten().map(|e| size(&e.path())).sum()).unwrap_or(0)
}

/// "1.2 MB", "340 KB", "12 bytes".
pub fn bytes_label(bytes: u64) -> String {
    const KB: f64 = 1000.0;
    let b = bytes as f64;
    match bytes {
        0..1000 => format!("{bytes} bytes"),
        1000..1_000_000 => format!("{:.0} KB", b / KB),
        1_000_000..1_000_000_000 => format!("{:.1} MB", b / KB / KB),
        _ => format!("{:.1} GB", b / KB / KB / KB),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("junction-session-folders-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        root
    }

    #[test]
    fn each_session_gets_a_new_folder_named_from_its_prompt() {
        let root = temp_root("create");
        let a = create_in(&root, Some("fix-the-thing")).unwrap();
        let b = create_in(&root, Some("fix-the-thing")).unwrap();
        let c = create_in(&root, None).unwrap();
        assert_eq!(a, root.join("fix-the-thing"));
        assert_eq!(b, root.join("fix-the-thing-2"), "a taken name goes on");
        assert_eq!(c, root.join("session"));
        assert!(owned_by(&root, &a) && !owned_by(&root, &root) && !owned_by(&root, &a.join("sub")));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn purge_removes_all_but_the_folders_in_use() {
        let root = temp_root("purge");
        let busy = create_in(&root, Some("busy")).unwrap();
        let old = create_in(&root, Some("old")).unwrap();
        std::fs::create_dir_all(old.join("nested")).unwrap();
        std::fs::write(old.join("nested/notes.md"), "hello").unwrap();
        std::fs::write(busy.join("a.txt"), "12").unwrap();
        assert_eq!(usage_in(&root), Usage { folders: 2, bytes: 7 });

        let purged = purge_in(&root, &[busy.to_string_lossy().into_owned()]);
        assert_eq!(purged.removed, [old.to_string_lossy().into_owned()]);
        assert_eq!((purged.bytes, purged.kept), (5, 1));
        assert!(busy.exists() && !old.exists());
        assert_eq!(usage_in(&root), Usage { folders: 1, bytes: 2 });
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn nothing_there_yet_is_nothing_to_purge() {
        let root = temp_root("none");
        assert_eq!(usage_in(&root), Usage::default());
        assert_eq!(purge_in(&root, &[]), Purged::default());
    }

    #[test]
    fn sizes_read_at_a_glance() {
        assert_eq!(bytes_label(12), "12 bytes");
        assert_eq!(bytes_label(340_000), "340 KB");
        assert_eq!(bytes_label(1_240_000), "1.2 MB");
    }
}
