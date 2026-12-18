//! Git in a session's folder, for commit suggestions (`commits.rs`): the diff of a list of files
//! against HEAD, a fingerprint of it, which of them changed, the branch, and the commit itself. Blocking: run off the UI
//! thread.
//!
//! The diff is taken through a temporary index (HEAD's tree, then the files added from the working
//! tree), so new and deleted files are in it and the user's own index is left alone. Git runs with
//! the login shell's environment, since a repository's hooks (husky, lint-staged) need its PATH.

use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

/// Whether a suggestion's files still hold what was suggested.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Freshness {
    /// The diff is the one suggested.
    Same,
    /// The files changed since.
    Changed,
    /// They have no changes left (committed, or put back).
    Clean,
}

/// `files` as paths relative to `dir`: absolute ones inside it lose its prefix, `./` goes. Errors
/// on a path outside it or an empty list.
pub fn relative(dir: &Path, files: &[String]) -> Result<Vec<String>, String> {
    if files.is_empty() {
        return Err("No files given.".into());
    }
    let roots: Vec<PathBuf> = [Some(dir.to_path_buf()), dir.canonicalize().ok()].into_iter().flatten().collect();
    let mut out = Vec::new();
    for f in files {
        let raw = Path::new(f.trim());
        let rel = if raw.is_absolute() { roots.iter().find_map(|r| raw.strip_prefix(r).ok()).ok_or_else(|| format!("{f} isn't in {}", dir.display()))? } else { raw };
        let mut clean = PathBuf::new();
        for c in rel.components() {
            match c {
                Component::Normal(p) => clean.push(p),
                Component::CurDir => {}
                _ => return Err(format!("{f} isn't in {}", dir.display())),
            }
        }
        let s = clean.to_string_lossy().into_owned();
        if s.is_empty() {
            return Err(format!("{f} names the folder itself, not a file in it"));
        }
        if !out.contains(&s) {
            out.push(s);
        }
    }
    Ok(out)
}

/// The diff of `files` (relative to `dir`) against HEAD, as one text, with the files that have
/// changes. A file with none isn't in either.
pub fn diff(dir: &Path, files: &[String]) -> Result<(String, Vec<String>), String> {
    let index = TempIndex::new(dir, files)?;
    // `--relative`: paths from `dir`, as `files` are, rather than from the repository's root.
    let changed = index.git(&["diff", "--cached", "--name-only", "--relative", "--no-renames", "-z", "--"], files)?;
    let changed: Vec<String> = changed.split('\0').filter(|s| !s.is_empty()).map(str::to_owned).collect();
    let text = index.git(&["diff", "--cached", "--no-color", "--no-ext-diff", "--find-renames", "--"], files)?;
    Ok((text, changed))
}

/// A stable fingerprint of a diff (FNV-1a, 64 bits, in hex): equal diffs, equal fingerprints.
pub fn fingerprint(diff: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in diff.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// Whether `files`' diff is still the one fingerprinted.
pub fn freshness(dir: &Path, files: &[String], was: &str) -> Result<Freshness, String> {
    review(dir, files, was).map(|(fresh, _)| fresh)
}

/// `files`' diff as it is now, and whether it's still the one fingerprinted `was`.
pub fn review(dir: &Path, files: &[String], was: &str) -> Result<(Freshness, String), String> {
    let (text, changed) = diff(dir, files)?;
    let fresh = if changed.is_empty() {
        Freshness::Clean
    } else if fingerprint(&text) == was {
        Freshness::Same
    } else {
        Freshness::Changed
    };
    Ok((fresh, text))
}

/// The branch HEAD is on; None when it's detached.
pub fn branch(dir: &Path) -> Result<Option<String>, String> {
    match run(dir, &["symbolic-ref", "-q", "--short", "HEAD"], &[], None) {
        Ok(out) => Ok(Some(out.trim().to_owned()).filter(|b| !b.is_empty())),
        // `-q`: a detached HEAD exits 1 and says nothing.
        Err(e) if e.is_empty() => Ok(None),
        Err(e) => Err(e),
    }
}

/// Commits `files` with `message`, then puts `new_branch` on the commit when given (for a
/// detached HEAD). Only `files` go in: what else the user staged stays staged. `expect`, when
/// given, is the fingerprint the user saw: a diff that changed since isn't committed. A failure
/// (a hook, say) leaves HEAD where it was and `files` unstaged, so the same commit can go again.
/// Returns the commit's short hash.
pub fn commit(dir: &Path, files: &[String], message: &str, new_branch: Option<&str>, expect: Option<&str>) -> Result<String, String> {
    if message.trim().is_empty() {
        return Err("The message is empty.".into());
    }
    let branch = new_branch.map(str::trim);
    if let Some(b) = branch {
        if run(dir, &["check-ref-format", "--branch", b], &[], None).is_err() {
            return Err(format!("“{b}” isn't a valid branch name."));
        }
        if run(dir, &["rev-parse", "-q", "--verify", &format!("refs/heads/{b}")], &[], None).is_ok() {
            return Err(format!("A branch named “{b}” already exists."));
        }
    }
    // The paths with changes: `add` fails on one git doesn't know.
    let (text, files) = diff(dir, files)?;
    if files.is_empty() {
        return Err("These files have no changes left.".into());
    }
    if expect.is_some_and(|f| f != fingerprint(&text)) {
        return Err("These files changed since you opened this: check the diff again.".into());
    }
    // A deletion already staged (`git rm`) is in neither the index nor the working tree, which
    // fails `add`; `commit --only` takes it from HEAD.
    let staging = known(dir, &files, &[])?;
    if !staging.is_empty() {
        run(dir, &with(&["add", "-A", "--"], &staging), &[], None)?;
    }
    if let Err(e) = run(dir, &with(&["commit", "-q", "--only", "--cleanup=strip", "-F", "-", "--"], &files), &[], Some(message)) {
        unstage(dir, &files);
        return Err(e);
    }
    let sha = run(dir, &["rev-parse", "--short", "HEAD"], &[], None)?.trim().to_owned();
    if let Some(b) = branch {
        run(dir, &["switch", "-q", "-c", b], &[], None).map_err(|e| format!("Committed {sha}, but creating the branch failed: {e}"))?;
    }
    Ok(sha)
}

/// What `push` pushed ("ENROLY-1 to origin"), and whether it force-pushed a rewritten branch.
#[derive(Clone, Debug, PartialEq)]
pub struct Pushed {
    pub what: String,
    pub forced: bool,
}

/// Pushes the branch HEAD is on: to its upstream when it has one, else to `origin` (or the only
/// remote) with the upstream set. A branch rebased since it matched its upstream (`rewritten`)
/// is force-pushed with a lease on the upstream as last fetched. Never asks for a password or a
/// host key: a push that would is an error, not a hang.
pub fn push(dir: &Path) -> Result<Pushed, String> {
    let Some(branch) = branch(dir)? else { return Err("HEAD is detached: commit on a branch to push.".into()) };
    let quiet = quiet();
    let env: Vec<(&str, &std::ffi::OsStr)> = quiet.iter().map(|(k, v)| (*k, v.as_os_str())).collect();
    let upstream = run(dir, &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"], &[], None).ok().map(|u| u.trim().to_owned());
    if let Some(up) = upstream.filter(|u| !u.is_empty()) {
        let remote = up.split_once('/').map_or(up.as_str(), |(r, _)| r).to_owned();
        let what = format!("{branch} to {remote}");
        if let Some(lease) = rewritten(dir, &branch)? {
            // The upstream as last fetched: a push made there since then refuses this one.
            let theirs = up.split_once('/').map_or(branch.as_str(), |(_, b)| b);
            let lease = format!("--force-with-lease={theirs}:{lease}");
            run(dir, &["push", "--porcelain", &lease, &remote, &format!("{branch}:{theirs}")], &env, None)?;
            return Ok(Pushed { what, forced: true });
        }
        run(dir, &["push", "--porcelain"], &env, None)?;
        return Ok(Pushed { what, forced: false });
    }
    let remotes = run(dir, &["remote"], &[], None)?;
    let remotes: Vec<&str> = remotes.lines().map(str::trim).filter(|r| !r.is_empty()).collect();
    let remote = match remotes.as_slice() {
        [] => return Err("This repository has no remote to push to.".into()),
        list if list.contains(&"origin") => "origin",
        [only] => only,
        _ => return Err(format!("{branch} has no upstream, and there's no origin among {}.", remotes.join(", "))),
    };
    run(dir, &["push", "--porcelain", "-u", remote, &branch], &env, None)?;
    Ok(Pushed { what: format!("{branch} to {remote}"), forced: false })
}

/// The upstream's commit as last fetched when `branch` was rewritten (rebased) since it held
/// it: HEAD doesn't contain it, but an earlier state of the branch, in its reflog, did. So a force
/// push loses nothing the branch didn't have. None when HEAD contains it (a plain push does), or
/// when no earlier state held it: someone else's commits are there, and the push is refused.
fn rewritten(dir: &Path, branch: &str) -> Result<Option<String>, String> {
    let up = run(dir, &["rev-parse", "@{u}"], &[], None)?.trim().to_owned();
    if run(dir, &["merge-base", "--is-ancestor", &up, "HEAD"], &[], None).is_ok() {
        return Ok(None);
    }
    let states = run(dir, &["reflog", "show", "--format=%H", "-n", "200", &format!("refs/heads/{branch}")], &[], None).unwrap_or_default();
    let held = states.lines().map(str::trim).filter(|s| !s.is_empty()).any(|s| run(dir, &["merge-base", "--is-ancestor", &up, s], &[], None).is_ok());
    Ok(held.then_some(up))
}

/// The remote's default branch as last fetched (`origin/HEAD`, else the only remote's), without
/// its remote's name. None when no remote says.
pub fn default_branch(dir: &Path) -> Option<String> {
    let remotes = run(dir, &["remote"], &[], None).ok()?;
    let remotes: Vec<&str> = remotes.lines().map(str::trim).filter(|r| !r.is_empty()).collect();
    let remote = if remotes.contains(&"origin") { "origin" } else { remotes.first().copied()? };
    let head = run(dir, &["rev-parse", "--abbrev-ref", &format!("{remote}/HEAD")], &[], None).ok()?;
    head.trim().strip_prefix(&format!("{remote}/")).filter(|b| !b.is_empty() && *b != "HEAD").map(str::to_owned)
}

/// How many commits `push` would send, without asking the remote: those ahead of the upstream
/// as last fetched, or, on a branch with none, those on no remote at all. 0 on a detached HEAD,
/// which `push` refuses.
pub fn unpushed(dir: &Path) -> Result<usize, String> {
    if branch(dir)?.is_none() {
        return Ok(0);
    }
    let has_upstream = run(dir, &["rev-parse", "-q", "--verify", "@{u}"], &[], None).is_ok();
    let range: &[&str] = if has_upstream { &["rev-list", "--count", "@{u}..HEAD"] } else { &["rev-list", "--count", "HEAD", "--not", "--remotes"] };
    let out = run(dir, range, &[], None)?;
    out.trim().parse().map_err(|e| format!("counting commits to push: {e}"))
}

/// The files with uncommitted changes in `dir`'s working tree, untracked ones included (ignored
/// ones not), as `git status` names them. Empty when it's clean.
pub fn uncommitted(dir: &Path) -> Result<Vec<String>, String> {
    let out = run(dir, &["status", "--porcelain=v1", "-z", "--untracked-files=all"], &[], None)?;
    // `-z`: each entry is "XY path", a rename's original path following as its own entry.
    let mut files = Vec::new();
    let mut entries = out.split('\0').filter(|e| !e.is_empty());
    while let Some(e) = entries.next() {
        let (status, path) = e.split_at(e.len().min(3));
        files.push(path.to_owned());
        if status.starts_with('R') || status.starts_with('C') {
            entries.next();
        }
    }
    Ok(files)
}

/// The environment for git talking to a remote: never asks for a password or a host key, so one
/// that would is an error, not a hang.
pub(crate) fn quiet() -> Vec<(&'static str, std::ffi::OsString)> {
    let mut env = vec![("GIT_TERMINAL_PROMPT", "0".into())];
    if std::env::var_os("GIT_SSH_COMMAND").is_none() {
        env.push(("GIT_SSH_COMMAND", "ssh -o BatchMode=yes".into()));
    }
    env
}

/// Takes `files` back out of the index after a commit that didn't happen.
fn unstage(dir: &Path, files: &[String]) {
    let born = run(dir, &["rev-parse", "-q", "--verify", "HEAD"], &[], None).is_ok();
    let args: &[&str] = if born { &["reset", "-q", "--"] } else { &["rm", "-q", "-r", "--cached", "--ignore-unmatch", "--"] };
    if let Err(e) = run(dir, &with(args, files), &[], None) {
        crate::log::error(format_args!("unstaging after a failed commit: {e}"));
    }
}

/// The files among `files` (relative to `dir`) with changes that are still on disk, as absolute
/// paths, to open: a deleted one has nothing to open. Errors when none has changes left.
pub fn changed_files(dir: &Path, files: &[String]) -> Result<Vec<PathBuf>, String> {
    let (_, changed) = diff(dir, files)?;
    if changed.is_empty() {
        return Err("These files have no changes left.".into());
    }
    Ok(changed.iter().map(|f| dir.join(f)).filter(|p| p.is_file()).collect())
}

/// The paths among `files` that `add` takes: in the index (`env` picks which) or untracked and
/// not ignored. Any other path (neither there nor on disk) fails `add`.
fn known(dir: &Path, files: &[String], env: &[(&str, &std::ffi::OsStr)]) -> Result<Vec<String>, String> {
    let mut known: Vec<String> = Vec::new();
    for list in [["ls-files", "-z", "--"].as_slice(), ["ls-files", "-z", "--others", "--exclude-standard", "--"].as_slice()] {
        known.extend(run(dir, &with(list, files), env, None)?.split('\0').filter(|s| !s.is_empty()).map(str::to_owned));
    }
    Ok(known)
}

fn with<'a>(args: &[&'a str], files: &'a [String]) -> Vec<&'a str> {
    args.iter().copied().chain(files.iter().map(String::as_str)).collect()
}

/// The tree of `dir`'s repository as it is on disk (uncommitted and untracked files in, ignored
/// ones out), written to its object database: what `git commit -a` with every new file would
/// commit. The user's own index is left alone.
pub fn working_tree(dir: &Path) -> Result<String, String> {
    let index = TempIndex::new(dir, &[])?;
    // The user's index as the start: its stat cache spares hashing every file again.
    let real = run(dir, &["rev-parse", "--path-format=absolute", "--git-path", "index"], &[], None)?;
    let real = PathBuf::from(real.trim());
    if real.is_file() {
        std::fs::copy(&real, &index.path).map_err(|e| format!("copying {}: {e}", real.display()))?;
    }
    // No pathspec: the whole working tree, wherever in it `dir` is.
    index.git(&["add", "-A"], &[])?;
    Ok(index.git(&["write-tree"], &[])?.trim().to_owned())
}

/// An index file of its own, removed on drop: HEAD's tree, with `files` added from the working
/// tree.
struct TempIndex {
    dir: PathBuf,
    path: PathBuf,
}

impl TempIndex {
    fn new(dir: &Path, files: &[String]) -> Result<TempIndex, String> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("junction-index-{}-{n}", std::process::id()));
        let index = TempIndex { dir: dir.to_path_buf(), path };
        let born = run(dir, &["rev-parse", "-q", "--verify", "HEAD"], &[], None).is_ok();
        index.git(&["read-tree", if born { "HEAD" } else { "--empty" }], &[])?;
        if files.is_empty() {
            return Ok(index);
        }
        let known = known(dir, files, &[("GIT_INDEX_FILE", index.path.as_os_str())])?;
        if !known.is_empty() {
            index.git(&["add", "-A", "--"], &known)?;
        }
        Ok(index)
    }

    /// `git args files` on this index.
    fn git(&self, args: &[&str], files: &[String]) -> Result<String, String> {
        run(&self.dir, &with(args, files), &[("GIT_INDEX_FILE", self.path.as_os_str())], None)
    }
}

impl Drop for TempIndex {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Git, with the login shell's environment outside tests. Paths are taken literally (no `*` or
/// `:(...)` magic).
fn git() -> Command {
    if cfg!(test) {
        return Command::new("git");
    }
    let path = super::shell_env::path();
    let cli = super::shell_env::find_cli("git", path.as_deref(), &[]).unwrap_or_else(|| PathBuf::from("/usr/bin/git"));
    super::shell_env::command(&cli)
}

/// `git args` in `dir`: its output, or what it said on stderr (empty when it said nothing).
pub(crate) fn run(dir: &Path, args: &[&str], env: &[(&str, &std::ffi::OsStr)], stdin: Option<&str>) -> Result<String, String> {
    let mut cmd = git();
    cmd.current_dir(dir).arg("--literal-pathspecs").args(args).stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd.stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() });
    for (k, v) in env {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().map_err(|e| format!("running git: {e}"))?;
    if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
        pipe.write_all(text.as_bytes()).map_err(|e| format!("writing to git: {e}"))?;
    }
    let out = child.wait_with_output().map_err(|e| format!("running git: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        // Hooks write to stdout too: keep both, stderr first.
        let said = [&out.stderr, &out.stdout].map(|b| String::from_utf8_lossy(b).trim().to_owned());
        Err(said.into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n"))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn uncommitted_lists_changed_new_and_renamed_files() {
        let r = Repo::new("uncommitted");
        assert!(uncommitted(&r.0).unwrap().is_empty(), "clean");
        r.write("a.txt", "changed\n");
        r.write("new dir/c.txt", "new\n");
        r.git(&["mv", "b.txt", "d.txt"]);
        let mut got = uncommitted(&r.0).unwrap();
        got.sort();
        assert_eq!(got, ["a.txt", "d.txt", "new dir/c.txt"]);
    }

    /// A scratch repository with one commit (`a.txt`, `b.txt`), removed on drop.
    pub(crate) struct Repo(pub PathBuf);

    impl Repo {
        pub(crate) fn new(name: &str) -> Repo {
            let dir = std::env::temp_dir().join(format!("junction-git-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let r = Repo(dir.canonicalize().unwrap());
            r.git(&["init", "-q", "-b", "main"]);
            r.git(&["config", "user.name", "junction"]);
            r.git(&["config", "user.email", "junction@localhost"]);
            r.git(&["config", "commit.gpgsign", "false"]);
            r.write("a.txt", "one\n");
            r.write("b.txt", "two\n");
            r.git(&["add", "."]);
            r.git(&["commit", "-qm", "start"]);
            r
        }

        pub(crate) fn write(&self, file: &str, text: &str) {
            let p = self.0.join(file);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }

        pub(crate) fn git(&self, args: &[&str]) -> String {
            run(&self.0, args, &[], None).unwrap_or_else(|e| panic!("git {args:?}: {e}"))
        }

        pub(crate) fn files(list: &[&str]) -> Vec<String> {
            list.iter().map(|s| s.to_string()).collect()
        }
    }

    impl Drop for Repo {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn paths_are_made_relative_to_the_folder_and_kept_inside_it() {
        let dir = Path::new("/w/repo");
        let ok = relative(dir, &Repo::files(&["src/a.rs", "./b.rs", "/w/repo/c/d.rs", "src/a.rs"])).unwrap();
        assert_eq!(ok, ["src/a.rs", "b.rs", "c/d.rs"], "deduplicated");
        assert!(relative(dir, &Repo::files(&["../x"])).is_err());
        assert!(relative(dir, &Repo::files(&["/elsewhere/x"])).is_err());
        assert!(relative(dir, &Repo::files(&["."])).is_err());
        assert!(relative(dir, &[]).is_err());
    }

    #[test]
    fn the_diff_takes_new_changed_and_deleted_files_and_leaves_the_index_alone() {
        let r = Repo::new("diff");
        r.write("a.txt", "one\nmore\n");
        std::fs::remove_file(r.0.join("b.txt")).unwrap();
        r.write("new/c.txt", "three\n");
        r.write("other.txt", "not asked about\n");
        let files = Repo::files(&["a.txt", "b.txt", "new/c.txt", "untouched.txt"]);
        let (text, changed) = diff(&r.0, &files).unwrap();
        assert_eq!(changed, ["a.txt", "b.txt", "new/c.txt"]);
        assert!(text.contains("+more") && text.contains("deleted file") && text.contains("+three"), "{text}");
        assert!(!text.contains("other.txt"));
        assert_eq!(r.git(&["diff", "--cached", "--name-only"]), "", "nothing staged in the real index");
        assert!(r.git(&["status", "--porcelain"]).contains("?? new/"), "the new file is still untracked");
    }

    #[test]
    fn the_files_to_open_are_the_changed_ones_still_on_disk() {
        let r = Repo::new("open");
        r.write("a.txt", "one\nmore\n");
        std::fs::remove_file(r.0.join("b.txt")).unwrap();
        r.write("new/c.txt", "three\n");
        let files = Repo::files(&["a.txt", "b.txt", "new/c.txt", "untouched.txt"]);
        assert_eq!(changed_files(&r.0, &files).unwrap(), [r.0.join("a.txt"), r.0.join("new/c.txt")], "not the deleted or unchanged ones");
        // A session in a subfolder of the repository: paths from it, not from the root.
        assert_eq!(changed_files(&r.0.join("new"), &Repo::files(&["c.txt"])).unwrap(), [r.0.join("new/c.txt")]);
        r.git(&["add", "-A"]);
        r.git(&["commit", "-qm", "all"]);
        assert!(changed_files(&r.0, &files).is_err(), "nothing left to open");
    }

    #[test]
    fn freshness_follows_the_files() {
        let r = Repo::new("fresh");
        r.write("a.txt", "one\nmore\n");
        let files = Repo::files(&["a.txt"]);
        let (text, _) = diff(&r.0, &files).unwrap();
        let was = fingerprint(&text);
        assert_eq!(freshness(&r.0, &files, &was), Ok(Freshness::Same));
        r.write("b.txt", "elsewhere\n");
        assert_eq!(freshness(&r.0, &files, &was), Ok(Freshness::Same), "another file's change doesn't count");
        r.write("a.txt", "one\nmore\nagain\n");
        assert_eq!(freshness(&r.0, &files, &was), Ok(Freshness::Changed));
        r.write("a.txt", "one\n");
        assert_eq!(freshness(&r.0, &files, &was), Ok(Freshness::Clean));
    }

    #[test]
    fn a_commit_takes_only_its_files_and_leaves_what_the_user_staged() {
        let r = Repo::new("commit");
        r.write("a.txt", "one\nmore\n");
        std::fs::remove_file(r.0.join("b.txt")).unwrap();
        r.write("new/c.txt", "three\n");
        r.write("staged.txt", "mine\n");
        r.git(&["add", "staged.txt"]);
        let sha = commit(&r.0, &Repo::files(&["a.txt", "b.txt", "new/c.txt"]), "Add more\n\nWith a body.\n", None, None).unwrap();
        assert!(!sha.is_empty());
        let shown = r.git(&["show", "--name-status", "--format=%s%n%b", "HEAD"]);
        assert!(shown.starts_with("Add more\nWith a body."), "{shown}");
        assert!(shown.contains("M\ta.txt") && shown.contains("D\tb.txt") && shown.contains("A\tnew/c.txt"), "{shown}");
        assert!(!shown.contains("staged.txt"));
        assert_eq!(r.git(&["diff", "--cached", "--name-only"]).trim(), "staged.txt", "still staged");
        assert_eq!(branch(&r.0), Ok(Some("main".into())));
    }

    #[test]
    fn a_deletion_already_staged_with_git_rm_commits() {
        let r = Repo::new("staged-rm");
        r.git(&["rm", "-q", "b.txt"]);
        r.write("a.txt", "one\nmore\n");
        commit(&r.0, &Repo::files(&["a.txt", "b.txt"]), "Drop b", None, None).unwrap();
        let shown = r.git(&["show", "--name-status", "--format=%s", "HEAD"]);
        assert!(shown.contains("M\ta.txt") && shown.contains("D\tb.txt"), "{shown}");
        assert_eq!(r.git(&["status", "--porcelain"]).trim(), "", "nothing left over");
    }

    #[test]
    fn a_detached_head_commits_on_a_new_branch() {
        let r = Repo::new("detached");
        r.git(&["switch", "-q", "--detach"]);
        assert_eq!(branch(&r.0), Ok(None));
        r.write("a.txt", "changed\n");
        let e = commit(&r.0, &Repo::files(&["a.txt"]), "Change a", Some("bad name"), None).unwrap_err();
        assert!(e.contains("isn't a valid branch name"), "{e}");
        assert_eq!(branch(&r.0), Ok(None), "nothing done");
        r.git(&["branch", "taken", "HEAD"]);
        let e = commit(&r.0, &Repo::files(&["a.txt"]), "Change a", Some("taken"), None).unwrap_err();
        assert!(e.contains("already exists"), "{e}");
        commit(&r.0, &Repo::files(&["a.txt"]), "Change a", Some("ENROLY-1"), None).unwrap();
        assert_eq!(branch(&r.0), Ok(Some("ENROLY-1".into())));
        assert_eq!(r.git(&["log", "-1", "--format=%s", "ENROLY-1"]).trim(), "Change a");
    }

    #[test]
    fn push_sets_the_upstream_then_follows_it() {
        let r = Repo::new("push");
        let remote = std::env::temp_dir().join(format!("junction-git-push-remote-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&remote);
        run(&r.0, &["init", "-q", "--bare", remote.to_str().unwrap()], &[], None).unwrap();
        assert!(push(&r.0).unwrap_err().contains("no remote"));
        assert_eq!(default_branch(&r.0), None, "no remote");
        r.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
        assert_eq!(unpushed(&r.0), Ok(1), "no upstream: the commit no remote has");
        assert_eq!(push(&r.0), Ok(Pushed { what: "main to origin".into(), forced: false }), "the first push sets the upstream");
        assert_eq!(unpushed(&r.0), Ok(0), "nothing left to push");
        assert_eq!(default_branch(&r.0), None, "origin/HEAD not set yet");
        r.git(&["remote", "set-head", "origin", "main"]);
        assert_eq!(default_branch(&r.0).as_deref(), Some("main"));
        r.write("a.txt", "pushed\n");
        commit(&r.0, &Repo::files(&["a.txt"]), "Change a", None, None).unwrap();
        assert_eq!(unpushed(&r.0), Ok(1), "ahead of the upstream");
        assert_eq!(push(&r.0), Ok(Pushed { what: "main to origin".into(), forced: false }));
        assert_eq!(unpushed(&r.0), Ok(0));
        r.git(&["switch", "-q", "-c", "feature"]);
        assert_eq!(unpushed(&r.0), Ok(0), "a new branch with nothing of its own yet");
        let head = r.git(&["rev-parse", "HEAD"]);
        let remote_head = run(&remote, &["rev-parse", "main"], &[], None).unwrap();
        assert_eq!(head, remote_head, "the remote has the commit");
        r.git(&["switch", "-q", "--detach"]);
        assert!(push(&r.0).unwrap_err().contains("detached"));
        let _ = std::fs::remove_dir_all(&remote);
    }

    #[test]
    fn a_rebased_branch_force_pushes_with_a_lease_and_someone_elses_push_is_refused() {
        let r = Repo::new("rebase-push");
        let remote = std::env::temp_dir().join(format!("junction-git-rebase-remote-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&remote);
        run(&r.0, &["init", "-q", "--bare", remote.to_str().unwrap()], &[], None).unwrap();
        r.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
        r.write("a.txt", "rebased\n");
        commit(&r.0, &Repo::files(&["a.txt"]), "Change a", None, None).unwrap();
        assert!(!push(&r.0).unwrap().forced);
        // Rewritten (as a rebase does): the remote's commit is one the branch held.
        r.git(&["commit", "-q", "--amend", "-m", "Change a, reworded"]);
        assert_eq!(unpushed(&r.0), Ok(1));
        assert_eq!(push(&r.0), Ok(Pushed { what: "main to origin".into(), forced: true }));
        assert_eq!(r.git(&["rev-parse", "HEAD"]), run(&remote, &["rev-parse", "main"], &[], None).unwrap());
        // Someone else pushed a commit the branch never held: no force, and the push is refused.
        let tree = r.git(&["rev-parse", "HEAD^{tree}"]);
        let theirs = r.git(&["commit-tree", tree.trim(), "-p", "HEAD", "-m", "Theirs"]);
        r.git(&["push", "-q", "origin", &format!("{}:main", theirs.trim())]);
        r.git(&["fetch", "-q", "origin"]);
        r.git(&["commit", "-q", "--amend", "-m", "Change a, again"]);
        assert!(push(&r.0).is_err(), "not a fast-forward, and theirs would be lost");
        let _ = std::fs::remove_dir_all(&remote);
    }

    #[test]
    fn a_failing_hook_is_reported() {
        let r = Repo::new("hook");
        let hook = r.0.join(".git/hooks/pre-commit");
        std::fs::write(&hook, "#!/bin/sh\necho 'lint failed: a.txt'\nexit 1\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        r.write("a.txt", "changed\n");
        let e = commit(&r.0, &Repo::files(&["a.txt"]), "Change a", None, None).unwrap_err();
        assert!(e.contains("lint failed"), "{e}");
        assert_eq!(r.git(&["diff", "--cached", "--name-only"]).trim(), "", "nothing left staged");
    }

    #[test]
    fn a_failed_commit_on_a_detached_head_can_go_again() {
        let r = Repo::new("hook-detached");
        r.git(&["switch", "-q", "--detach"]);
        let hook = r.0.join(".git/hooks/pre-commit");
        std::fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        r.write("a.txt", "changed\n");
        r.write("new.txt", "new\n");
        let files = Repo::files(&["a.txt", "new.txt"]);
        commit(&r.0, &files, "Change a", Some("ENROLY-2"), None).unwrap_err();
        assert_eq!(branch(&r.0), Ok(None), "still detached");
        assert_eq!(r.git(&["diff", "--cached", "--name-only"]).trim(), "", "nothing left staged");
        std::fs::remove_file(&hook).unwrap();
        commit(&r.0, &files, "Change a", Some("ENROLY-2"), None).unwrap();
        assert_eq!(branch(&r.0), Ok(Some("ENROLY-2".into())));
    }

    #[test]
    fn a_diff_that_changed_since_it_was_shown_isnt_committed() {
        let r = Repo::new("changed");
        r.write("a.txt", "changed\n");
        let files = Repo::files(&["a.txt"]);
        let (text, _) = diff(&r.0, &files).unwrap();
        let seen = fingerprint(&text);
        r.write("a.txt", "changed again\n");
        let e = commit(&r.0, &files, "Change a", None, Some(&seen)).unwrap_err();
        assert!(e.contains("changed since"), "{e}");
        commit(&r.0, &files, "Change a", None, None).unwrap();
    }
}
