//! The busy check (`JUNCTION-MASTER.md`, Busy): whether the master may start a session in a
//! folder. A folder is busy when any session in it, recorded by Junction or only in OpenCode's
//! list, is running (its subagents and background jobs count) or waiting on a question or
//! permission; or when it has uncommitted changes (untracked files too: an agent's new files
//! count) or commit suggestions waiting on the user. `start_session` enforces it
//! (`sources::master_tool`), and `board` shows it.
//!
//! `reasons` and `unrecorded` are the rules, without IO; `World::read` and `World::folder` read
//! OpenCode and git.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use opencode_kit::client::Server;
use opencode_kit::model::{JobListQuery, JobStatus, Pending, SessionInfo, parse_sessions};

use crate::model::{CommitSuggestion, SessionState};
use crate::sources::git;

/// What a session is doing, as far as busy goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Activity {
    Running,
    WaitingApproval,
    WaitingInput,
    /// Idle, finished or failed: not in the way.
    Quiet,
}

impl Activity {
    /// A recorded session's live state, as busy counts it. Unknown (no live report) is quiet.
    pub fn of(state: Option<SessionState>) -> Activity {
        match state {
            Some(SessionState::Running) => Activity::Running,
            Some(SessionState::WaitingApproval) => Activity::WaitingApproval,
            Some(SessionState::WaitingInput) => Activity::WaitingInput,
            _ => Activity::Quiet,
        }
    }

    fn said(self) -> &'static str {
        match self {
            Activity::Running => "is running",
            Activity::WaitingApproval => "is waiting on a permission",
            Activity::WaitingInput => "is waiting on a question",
            Activity::Quiet => "is quiet",
        }
    }
}

/// A top-level session and what it's doing.
#[derive(Clone, Debug, PartialEq)]
pub struct Seen {
    pub id: String,
    pub title: String,
    pub directory: String,
    pub activity: Activity,
    /// Recorded in Junction (else only in OpenCode's list).
    pub recorded: bool,
}

/// Why a folder is busy.
#[derive(Clone, Debug, PartialEq)]
pub enum Reason {
    Session(Seen),
    /// `git status --porcelain` lines, the first few.
    Uncommitted { files: Vec<String>, total: usize },
    /// Git couldn't say whether it has changes.
    Unreadable(String),
    PendingCommits(usize),
}

impl Reason {
    pub fn line(&self) -> String {
        match self {
            Reason::Session(s) => {
                let whose = if s.recorded { "session" } else { "OpenCode session (not Junction's)" };
                format!("{whose} {} \"{}\" {}", s.id, s.title, s.activity.said())
            }
            Reason::Uncommitted { files, total } => {
                let more = if *total > files.len() { format!(" and {} more", total - files.len()) } else { String::new() };
                format!("uncommitted changes ({}{more})", files.join(", "))
            }
            Reason::Unreadable(e) => format!("git status couldn't be read ({e})"),
            Reason::PendingCommits(n) => format!("{n} commit suggestion{} waiting on the user", if *n == 1 { "" } else { "s" }),
        }
    }
}

/// `path` as compared: canonical when it exists, without a trailing slash.
pub fn normalise(path: &str) -> PathBuf {
    let p = Path::new(path.trim_end_matches('/'));
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

/// Whether two folders overlap: the same, or one inside the other (a session in a repository's
/// subfolder works in its tree too).
pub fn overlaps(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

/// Porcelain lines kept in a reason.
const FILES_SHOWN: usize = 5;

/// Why `dir` is busy: its sessions' activity (`sessions` from anywhere; those in other folders
/// are left out), its git status lines (an error from a folder that isn't a repository counts
/// as clean) and its pending commit suggestions. Empty when it isn't.
pub fn reasons(dir: &Path, sessions: &[Seen], status: Result<Vec<String>, String>, pending_commits: usize) -> Vec<Reason> {
    let mut out: Vec<Reason> = sessions
        .iter()
        .filter(|s| s.activity != Activity::Quiet && overlaps(&normalise(&s.directory), dir))
        .map(|s| Reason::Session(s.clone()))
        .collect();
    match status {
        Ok(lines) if lines.is_empty() => {}
        Ok(lines) => out.push(Reason::Uncommitted { total: lines.len(), files: lines.iter().take(FILES_SHOWN).map(|l| l.get(3..).unwrap_or(l).to_owned()).collect() }),
        Err(e) if e.contains("not a git repository") => {}
        Err(e) => out.push(Reason::Unreadable(e)),
    }
    if pending_commits > 0 {
        out.push(Reason::PendingCommits(pending_commits));
    }
    out
}

/// OpenCode's top-level sessions Junction doesn't record, with what their families are doing:
/// running when any member (a subagent counts as its root) runs or has a background job
/// (`busy`), waiting when any has a request (`waiting`, by session).
pub fn unrecorded(list: &[SessionInfo], recorded: &HashSet<String>, busy: &HashSet<String>, waiting: &HashMap<String, Activity>) -> Vec<Seen> {
    let by_id: HashMap<&str, &SessionInfo> = list.iter().map(|s| (s.id.as_str(), s)).collect();
    let root_of = |id: &str| {
        let mut cur = id;
        for _ in 0..8 {
            match by_id.get(cur).and_then(|s| s.parent.as_deref()) {
                Some(p) => cur = p,
                None => break,
            }
        }
        cur.to_owned()
    };
    let mut activity: HashMap<String, Activity> = HashMap::new();
    let rank = |a: Activity| match a {
        Activity::WaitingApproval => 3,
        Activity::WaitingInput => 2,
        Activity::Running => 1,
        Activity::Quiet => 0,
    };
    let members = list.iter().map(|s| s.id.as_str()).chain(busy.iter().map(String::as_str)).chain(waiting.keys().map(String::as_str));
    for id in members {
        let a = waiting.get(id).copied().unwrap_or(if busy.contains(id) { Activity::Running } else { Activity::Quiet });
        let root = root_of(id);
        let e = activity.entry(root).or_insert(Activity::Quiet);
        if rank(a) > rank(*e) {
            *e = a;
        }
    }
    list.iter()
        .filter(|s| s.parent.is_none() && !s.is_archived() && !recorded.contains(s.id.as_str()))
        .map(|s| Seen {
            id: s.id.to_string(),
            title: s.title.to_string(),
            directory: s.directory.clone(),
            activity: activity.get(s.id.as_str()).copied().unwrap_or(Activity::Quiet),
            recorded: false,
        })
        .collect()
}

/// Sessions of OpenCode's list whose requests are read (the most recently updated in the folder
/// asked about): each is two requests.
const PENDING_READS: usize = 20;

/// What the busy check reads once per call: every session it knows of, and the pending commits.
pub struct World {
    pub sessions: Vec<Seen>,
    pub commits: Vec<CommitSuggestion>,
}

impl World {
    /// The recorded sessions (`recorded`, as the live thread sees them), OpenCode's others from
    /// `server` (who runs, background jobs, and the requests of the ones in `dirs`), and the
    /// pending commits. Blocking. An OpenCode read that fails leaves its sessions out, logged.
    pub fn read(server: Option<&Server>, recorded: Vec<Seen>, commits: Vec<CommitSuggestion>, dirs: &[PathBuf]) -> World {
        let mut sessions = recorded;
        if let Some(server) = server {
            sessions.extend(others(server, &sessions, dirs));
        }
        World { sessions, commits }
    }

    /// Why `dir` is busy, reading its git status. Blocking.
    pub fn folder(&self, dir: &str) -> Vec<Reason> {
        let path = normalise(dir);
        let status = match git::status(&path) {
            // A session folder without a checkout has no repository (unless its agent made one).
            Err(_) if crate::sources::session_folders::owns(dir) => Ok(Vec::new()),
            status => status,
        };
        let commits = self.commits.iter().filter(|c| overlaps(&normalise(&c.directory), &path)).count();
        reasons(&path, &self.sessions, status, commits)
    }
}

/// OpenCode's sessions Junction doesn't record, with their activity.
fn others(server: &Server, recorded: &[Seen], dirs: &[PathBuf]) -> Vec<Seen> {
    let list = match server.get("/api/session?limit=200&order=desc") {
        Ok(v) => parse_sessions(&v),
        Err(e) => {
            crate::log::error(format_args!("busy check: listing OpenCode's sessions: {e}"));
            return Vec::new();
        }
    };
    let mut busy: HashSet<String> = HashSet::new();
    match server.get("/api/session/active") {
        Ok(v) => busy.extend(v.get("data").unwrap_or(&v).as_object().into_iter().flatten().map(|(k, _)| k.clone())),
        Err(e) => crate::log::error(format_args!("busy check: active sessions: {e}")),
    }
    let running = JobListQuery { status: Some(JobStatus::Running), ..JobListQuery::default() };
    if let Ok(jobs) = server.list_jobs(&running) {
        for j in jobs.into_option().unwrap_or_default() {
            busy.insert(j.owner().to_owned());
            busy.insert(j.session_id.clone());
        }
    }
    let recorded_ids: HashSet<String> = recorded.iter().map(|s| s.id.clone()).collect();
    // Requests: only of the sessions in the folders asked about, newest first.
    let mut near: Vec<&SessionInfo> = list.iter().filter(|s| !recorded_ids.contains(s.id.as_str()) && dirs.iter().any(|d| overlaps(&normalise(&s.directory), d))).collect();
    near.sort_by_key(|s| std::cmp::Reverse(s.updated));
    let mut waiting: HashMap<String, Activity> = HashMap::new();
    for s in near.into_iter().take(PENDING_READS) {
        let mut pending: Vec<Pending> = server.pending_permissions(&s.id).unwrap_or_default();
        pending.extend(server.pending_forms(&s.id).unwrap_or_default());
        if pending.iter().any(|p| matches!(p, Pending::Permission { .. })) {
            waiting.insert(s.id.to_string(), Activity::WaitingApproval);
        } else if !pending.is_empty() {
            waiting.insert(s.id.to_string(), Activity::WaitingInput);
        }
    }
    unrecorded(&list, &recorded_ids, &busy, &waiting)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(id: &str, dir: &str, activity: Activity) -> Seen {
        Seen { id: id.into(), title: format!("T {id}"), directory: dir.into(), activity, recorded: true }
    }

    #[test]
    fn a_quiet_clean_folder_isnt_busy() {
        let dir = Path::new("/Users/sam/work/lumen");
        let sessions = [seen("ses_1", "/Users/sam/work/lumen", Activity::Quiet), seen("ses_2", "/Users/sam/work/other", Activity::Running)];
        assert!(reasons(dir, &sessions, Ok(vec![]), 0).is_empty());
    }

    #[test]
    fn running_or_waiting_sessions_in_the_folder_make_it_busy() {
        let dir = Path::new("/Users/sam/work/lumen");
        let sessions = [
            seen("ses_1", "/Users/sam/work/lumen/", Activity::Running),
            seen("ses_2", "/Users/sam/work/lumen/web", Activity::WaitingInput),
            seen("ses_3", "/Users/sam/work/lumen-2", Activity::WaitingApproval),
        ];
        let r = reasons(dir, &sessions, Ok(vec![]), 0);
        let ids: Vec<&str> = r.iter().filter_map(|r| if let Reason::Session(s) = r { Some(s.id.as_str()) } else { None }).collect();
        assert_eq!(ids, ["ses_1", "ses_2"], "a trailing slash and a subfolder count; a sibling folder doesn't");
        assert!(r[0].line().contains("ses_1 \"T ses_1\" is running"), "{}", r[0].line());
        assert!(r[1].line().contains("waiting on a question"));
    }

    #[test]
    fn changes_untracked_files_and_pending_commits_make_it_busy() {
        let dir = Path::new("/x");
        let lines: Vec<String> = (0..7).map(|i| format!("?? new{i}.rs")).collect();
        let r = reasons(dir, &[], Ok(lines), 2);
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].line(), "uncommitted changes (new0.rs, new1.rs, new2.rs, new3.rs, new4.rs and 2 more)");
        assert_eq!(r[1].line(), "2 commit suggestions waiting on the user");
        assert!(reasons(dir, &[], Err("fatal: not a git repository".into()), 0).is_empty(), "no repository: nothing uncommitted");
        assert!(matches!(reasons(dir, &[], Err("git: broken".into()), 0)[0], Reason::Unreadable(_)), "can't tell: busy");
    }

    #[test]
    fn opencodes_other_sessions_take_their_familys_activity() {
        let s = |id: &str, parent: Option<&str>| SessionInfo { id: id.into(), parent: parent.into(), directory: "/x".into(), title: id.into(), ..SessionInfo::default() };
        let list = vec![s("ses_a", None), s("ses_a1", Some("ses_a")), s("ses_b", None), s("ses_c", None), s("ses_mine", None)];
        let busy: HashSet<String> = ["ses_a1".to_owned()].into();
        let waiting: HashMap<String, Activity> = [("ses_b".to_owned(), Activity::WaitingApproval)].into();
        let recorded: HashSet<String> = ["ses_mine".to_owned()].into();
        let got: Vec<(String, Activity)> = unrecorded(&list, &recorded, &busy, &waiting).into_iter().map(|s| (s.id, s.activity)).collect();
        assert_eq!(
            got,
            [("ses_a".to_owned(), Activity::Running), ("ses_b".to_owned(), Activity::WaitingApproval), ("ses_c".to_owned(), Activity::Quiet)],
            "a running subagent is its root running; recorded ones are left to Junction's own view"
        );
    }

    #[test]
    fn a_folder_is_read_with_its_git_status_and_commits() {
        let repo = git::tests::Repo::new("busy");
        let dir = repo.0.to_string_lossy().into_owned();
        let world = World { sessions: vec![], commits: vec![] };
        assert!(world.folder(&dir).is_empty(), "clean");
        repo.write("new.txt", "x\n");
        let r = world.folder(&dir);
        assert!(matches!(&r[..], [Reason::Uncommitted { total: 1, .. }]), "{r:?}");
        assert!(r[0].line().contains("new.txt"), "untracked counts: {}", r[0].line());
    }
}
