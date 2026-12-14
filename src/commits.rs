//! Commit suggestions: agents in Junction's sessions suggest commits (`sources::commit_tool`'s
//! `suggest_commit`), and the user commits them from the chat. A tray over the composer lists the
//! chat's session's pending ones, each with Open diff (the session's folder in the editor from
//! Settings, then the changed files in it), Commit (a popover with the message, editable, and a branch field when HEAD is
//! detached) and Dismiss. One whose files changed since it was suggested says so. The call's row
//! in the timeline has a Commit button of its own (`row_action`).
//!
//! Git runs off the UI thread (`sync::Command::Git`, `sources::git`); the store keeps the
//! suggestions until they're committed or dismissed.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};
use std::path::Path;

use rune::{El, ScrollSpec, TextEdit, col, row, text};
use rune_kit::diff::{DiffState, DiffView};
use rune_kit::{Field, IconButton, IconButtonVariant, Kit, Placement, Popover, Spinner, TextArea, TextInput, glyphs};

use crate::State;
use crate::model::{CommitState, CommitSuggestion};
use crate::sounds::Sound;
use crate::sources::git::{self, Freshness};
use crate::sync::Command;
use crate::view::{amber, button, green, red};

#[derive(Default)]
pub struct Commits {
    /// Pending suggestions, oldest first.
    pub list: Vec<CommitSuggestion>,
    /// Each one's freshness as last checked, or why it couldn't be.
    pub fresh: HashMap<i64, Result<Freshness, String>>,
    /// Suggestions whose files are being opened, and why the last Open diff failed.
    pub opening: HashSet<i64>,
    pub errors: HashMap<i64, String>,
    /// The Commit popover, while open.
    pub form: Option<CommitForm>,
    /// The open popover's diff, as last read (`CommitForm::shown`).
    pub diff: DiffState,
    /// The last commit made here, per session: its short hash and subject, and when, for
    /// `LAST_FOR` (`expire`).
    pub last: HashMap<String, (String, String, Instant)>,
    /// Sessions whose folder is being pushed, and each one's last push: what went (shown for
    /// `LAST_FOR`), or why not (shown for `PUSH_ERROR_FOR`), and when.
    pub pushing: HashSet<String>,
    pub pushed: HashMap<String, (Result<String, String>, Instant)>,
    /// How many commits a push of each session's folder would send, as last read
    /// (`git::unpushed`), or why it couldn't be read. Push is off at 0; unread or unreadable, on.
    pub unpushed: HashMap<String, Result<usize, String>>,
    /// The ids of notes on their way to agents (`tell_agent`), for their outcomes.
    pub told: HashSet<String>,
}

pub struct CommitForm {
    pub id: i64,
    pub message: TextEdit,
    /// HEAD's branch: None until read, then `Ok(Some)` on a branch, `Ok(None)` when detached.
    pub branch: Option<Result<Option<String>, String>>,
    /// The branch to create first, when HEAD is detached.
    pub new_branch: TextEdit,
    /// The diff the popover shows (`Commits::diff`): None until read, then its fingerprint, which
    /// the commit must still have, or why it couldn't be read.
    pub shown: Option<Result<String, String>>,
    pub committing: bool,
    pub error: Option<String>,
}

/// Git work for the sync worker, each answered with `Event::Git`.
#[derive(Debug)]
pub enum GitJob {
    /// Whether each suggestion's files still hold what was suggested.
    Check(Vec<(i64, String, Vec<String>, String)>),
    /// A suggestion's diff as it is now, for the Commit popover, and its freshness against the
    /// fingerprint suggested.
    Diff { id: i64, dir: String, files: Vec<String>, fingerprint: String },
    Branch { id: i64, dir: String },
    /// Opens the folder in `editor`, then the files with changes (None: Finder, then each
    /// file's default app).
    Open { id: i64, dir: String, files: Vec<String>, editor: Option<String> },
    /// `expect`: the fingerprint the user was shown as unchanged, which the diff must still have.
    Commit { id: i64, dir: String, files: Vec<String>, message: String, branch: Option<String>, expect: Option<String> },
    /// Pushes the branch the session's folder is on.
    Push { session: String, dir: String },
    /// How many commits a push of the session's folder would send.
    Unpushed { session: String, dir: String },
    /// HEAD's branch and, updating `number`, its branches on GitHub as `account`, for a pull
    /// request suggestion's popover (`pr_suggest`, `pr_tool::target`).
    PrBranch { id: i64, dir: String, account: Option<String>, number: Option<u64> },
    /// Pushes the branch and opens a pull request suggestion (or updates its open one) as
    /// `account` (`pr_tool::open`).
    OpenPr { id: i64, session: String, dir: String, account: String, title: String, body: String, base: String, number: Option<u64> },
}

#[derive(Debug)]
pub enum GitDone {
    Checked(Vec<(i64, Result<Freshness, String>)>),
    /// The diff's text.
    Diff { id: i64, result: Result<(Freshness, String), String> },
    Branch { id: i64, result: Result<Option<String>, String> },
    Opened { id: i64, result: Result<(), String> },
    Committed { id: i64, result: Result<String, String> },
    Pushed { session: String, result: Result<String, String> },
    Unpushed { session: String, result: Result<usize, String> },
    PrBranch { id: i64, result: Result<crate::sources::pr_tool::Target, String> },
    /// The pull request's URL, and what didn't go as asked.
    PrOpened { id: i64, session: String, result: Result<crate::sources::pr_tool::Opened, String> },
}

/// Does a job. Blocking: the worker runs it on its own thread.
pub fn run(job: GitJob) -> GitDone {
    match job {
        GitJob::Check(items) => GitDone::Checked(items.into_iter().map(|(id, dir, files, fp)| (id, git::freshness(Path::new(&dir), &files, &fp))).collect()),
        GitJob::Diff { id, dir, files, fingerprint } => GitDone::Diff { id, result: git::review(Path::new(&dir), &files, &fingerprint) },
        GitJob::Branch { id, dir } => GitDone::Branch { id, result: git::branch(Path::new(&dir)) },
        GitJob::Open { id, dir, files, editor } => {
            let dir = Path::new(&dir);
            let result = git::changed_files(dir, &files).and_then(|changed| crate::editor::open_folder(dir, &changed, editor.as_deref()));
            GitDone::Opened { id, result }
        }
        GitJob::Push { session, dir } => GitDone::Pushed { session, result: git::push(Path::new(&dir)) },
        GitJob::Unpushed { session, dir } => GitDone::Unpushed { session, result: git::unpushed(Path::new(&dir)) },
        GitJob::Commit { id, dir, files, message, branch, expect } => {
            GitDone::Committed { id, result: git::commit(Path::new(&dir), &files, &message, branch.as_deref(), expect.as_deref()) }
        }
        GitJob::PrBranch { id, dir, account, number } => GitDone::PrBranch { id, result: crate::sources::pr_tool::target(Path::new(&dir), account.as_deref(), number) },
        GitJob::OpenPr { id, session, dir, account, title, body, base, number } => {
            GitDone::PrOpened { id, session, result: crate::sources::pr_tool::open(Path::new(&dir), &account, &title, &body, &base, number) }
        }
    }
}

/// A message's subject: its first non-empty line.
fn subject(message: &str) -> &str {
    message.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("")
}

impl State {
    fn commit(&self, id: i64) -> Option<&CommitSuggestion> {
        self.agents.commits.list.iter().find(|c| c.id == id)
    }

    /// The session's pending suggestions.
    pub fn commits_for(&self, session: &str) -> impl Iterator<Item = &CommitSuggestion> {
        self.agents.commits.list.iter().filter(move |c| c.session == session)
    }

    /// An agent suggested a commit: record it, unless the MCP call already did.
    pub fn got_commit(&mut self, mut c: CommitSuggestion) {
        if c.id == 0
            && let Some(db) = &self.db
        {
            match db.add_commit(&c) {
                Ok(id) => c.id = id,
                Err(e) => crate::log::error(format_args!("saving a commit suggestion: {e}")),
            }
        }
        // Unrecorded, it takes a negative id the database's never reaches.
        if c.id == 0 {
            c.id = self.agents.commits.list.iter().map(|x| x.id).min().unwrap_or(0).min(0) - 1;
        }
        self.agents.commits.fresh.insert(c.id, Ok(Freshness::Same));
        self.agents.commits.list.push(c);
    }

    /// Checks whether the session's suggestions still hold what was suggested, and whether its
    /// folder has commits to push.
    pub fn check_commits(&mut self, session: &str) {
        let items: Vec<_> = self.commits_for(session).map(|c| (c.id, c.directory.clone(), c.files.clone(), c.fingerprint.clone())).collect();
        if !items.is_empty() {
            self.send(Command::Git(GitJob::Check(items)));
        }
        self.check_unpushed(session);
    }

    /// Reads how many commits a push of the session's folder would send.
    fn check_unpushed(&mut self, session: &str) {
        // A folder with no repository has nothing to push, nor a Push.
        let Some(dir) = self.agents.sessions.iter().find(|a| a.id == session && !a.no_checkout()).map(|a| a.directory.clone()) else { return };
        self.send(Command::Git(GitJob::Unpushed { session: session.to_owned(), dir }));
    }

    /// Whether Push has nothing to send: read as 0 commits.
    pub fn nothing_to_push(&self, session: &str) -> bool {
        matches!(self.agents.commits.unpushed.get(session), Some(Ok(0)))
    }

    /// Push in the chat's header: the session's branch to its remote, on the worker.
    pub fn push_session(&mut self, session: &str) {
        if self.nothing_to_push(session) {
            return;
        }
        let Some(dir) = self.agents.sessions.iter().find(|a| a.id == session).map(|a| a.directory.clone()) else { return };
        let c = &mut self.agents.commits;
        if !c.pushing.insert(session.to_owned()) {
            return;
        }
        c.pushed.remove(session);
        self.send(Command::Git(GitJob::Push { session: session.to_owned(), dir }));
    }

    /// The chat header's "Open in …": the session's folder in the editor from Settings.
    pub fn open_session_folder(&mut self, session: &str) {
        let Some(a) = self.agents.sessions.iter().find(|a| a.id == session) else { return };
        crate::editor::open_dir(Path::new(&a.directory), self.settings.editor.as_deref());
    }

    /// Open diff: the suggestion's folder in the editor, then its changed files.
    pub fn open_diff(&mut self, id: i64) {
        let Some(c) = self.commit(id) else { return };
        let job = GitJob::Open { id, dir: c.directory.clone(), files: c.files.clone(), editor: self.settings.editor.clone() };
        self.agents.commits.errors.remove(&id);
        self.agents.commits.opening.insert(id);
        self.send(Command::Git(job));
    }

    /// Tells the session's agent what the user did with its suggestion, so it knows the
    /// repository's state: a synthetic message, read by its model as `text` and shown in the chat
    /// as `description`. It doesn't wake the agent: it steers into a running turn, else goes with
    /// the next prompt. The outcome comes back as `LiveEvent::SyntheticSent` (`told`).
    pub(crate) fn tell_agent(&mut self, session: &str, kind: &str, description: String, text: String) {
        let id = opencode_kit::client::message_id();
        self.agents.commits.told.insert(id.clone());
        let metadata = serde_json::json!({ "source": "junction", "kind": kind });
        self.live(crate::sources::opencode_live::LiveCommand::Synthetic { session: session.to_owned(), id, text, description, metadata, resume: false, timeline: None });
    }

    /// A `tell_agent` note's outcome: whether `id` was one. A failed one is logged; the agent
    /// still has `session_context` and `retract_suggestion` to find out.
    pub(crate) fn told(&mut self, id: &str, result: &Result<(), String>) -> bool {
        if !self.agents.commits.told.remove(id) {
            return false;
        }
        if let Err(e) = result {
            crate::log::error(format_args!("telling an agent about its suggestion ({id}): {e}"));
        }
        true
    }

    pub fn dismiss_commit(&mut self, id: i64) {
        self.settle_commit(id, CommitState::Dismissed);
    }

    /// The agent retracted `id` (already so in the store): it leaves the tray, unless it's being
    /// committed, whose outcome settles it.
    pub fn retracted_commit(&mut self, id: i64) {
        if !self.agents.commits.form.as_ref().is_some_and(|f| f.id == id && f.committing) {
            self.forget_commit(id);
        }
    }

    fn settle_commit(&mut self, id: i64, state: CommitState) {
        self.persist(|db| db.settle_commit(id, &state));
        self.forget_commit(id);
    }

    fn forget_commit(&mut self, id: i64) {
        let c = &mut self.agents.commits;
        c.list.retain(|x| x.id != id);
        c.fresh.remove(&id);
        c.errors.remove(&id);
        c.opening.remove(&id);
        if c.form.as_ref().is_some_and(|f| f.id == id) {
            c.form = None;
        }
    }

    /// Opens the Commit popover on `id`, reading its branch and its diff (with its freshness).
    pub fn open_commit(&mut self, id: i64) {
        let Some(c) = self.commit(id).cloned() else { return };
        let ticket = self.agents.sessions.iter().find(|a| a.id == c.session).map(|a| a.ticket_key.clone()).unwrap_or_default();
        self.agents.commits.form = Some(CommitForm { id, message: TextEdit::new(c.message.clone()), branch: None, new_branch: TextEdit::new(ticket), shown: None, committing: false, error: None });
        self.agents.commits.diff = DiffState::default();
        self.send(Command::Git(GitJob::Branch { id, dir: c.directory.clone() }));
        self.read_diff(&c);
    }

    /// The popover's Wrap lines switch: kept in Settings for the next diff.
    pub fn toggle_diff_wrap(&mut self) {
        self.update_settings(|st| st.wrap_diff = !st.wrap_diff);
        self.agents.commits.diff.set_wrap(self.settings.wrap_diff);
    }

    /// Reads `c`'s diff again for the popover.
    fn read_diff(&mut self, c: &CommitSuggestion) {
        self.send(Command::Git(GitJob::Diff { id: c.id, dir: c.directory.clone(), files: c.files.clone(), fingerprint: c.fingerprint.clone() }));
    }

    pub fn close_commit(&mut self) {
        if !self.agents.commits.form.as_ref().is_some_and(|f| f.committing) {
            self.agents.commits.form = None;
        }
    }

    /// Why the popover's Commit can't go yet, if it can't.
    fn commit_blocked(&self, f: &CommitForm) -> Option<&'static str> {
        if f.committing {
            return Some("Committing");
        }
        if f.message.text.trim().is_empty() {
            return Some("The message is empty");
        }
        match &f.branch {
            None => Some("Reading the branch"),
            _ if f.shown.is_none() => Some("Reading the diff"),
            Some(Ok(None)) if f.new_branch.text.trim().is_empty() => Some("Name the branch"),
            _ if matches!(self.agents.commits.fresh.get(&f.id), Some(Ok(Freshness::Clean))) => Some("Nothing left to commit"),
            _ => None,
        }
    }

    pub fn confirm_commit(&mut self) {
        let Some(f) = &self.agents.commits.form else { return };
        if self.commit_blocked(f).is_some() {
            return;
        }
        let Some(c) = self.commit(f.id) else { return };
        let branch = matches!(f.branch, Some(Ok(None))).then(|| f.new_branch.text.trim().to_owned());
        // Commit only the diff the popover shows. Unread, as before: only if it's unchanged since
        // it was suggested.
        let expect = match &f.shown {
            Some(Ok(fp)) => Some(fp.clone()),
            _ => matches!(self.agents.commits.fresh.get(&c.id), Some(Ok(Freshness::Same))).then(|| c.fingerprint.clone()),
        };
        let job = GitJob::Commit { id: c.id, dir: c.directory.clone(), files: c.files.clone(), message: f.message.text.clone(), branch, expect };
        if let Some(f) = &mut self.agents.commits.form {
            f.committing = true;
            f.error = None;
        }
        self.send(Command::Git(job));
    }

    pub fn got_git(&mut self, done: GitDone) {
        if matches!(done, GitDone::PrBranch { .. } | GitDone::PrOpened { .. }) {
            return self.got_pr_git(done);
        }
        let commits = &mut self.agents.commits;
        match done {
            GitDone::PrBranch { .. } | GitDone::PrOpened { .. } => {}
            GitDone::Checked(results) => {
                for (id, r) in results {
                    if commits.list.iter().any(|c| c.id == id) {
                        commits.fresh.insert(id, r);
                    }
                }
            }
            GitDone::Diff { id, result } => {
                if commits.list.iter().any(|c| c.id == id) {
                    commits.fresh.insert(id, result.as_ref().map(|(fresh, _)| *fresh).map_err(Clone::clone));
                }
                let Some(f) = commits.form.as_mut().filter(|f| f.id == id) else { return };
                match result {
                    Ok((_, text)) => {
                        f.shown = Some(Ok(git::fingerprint(&text)));
                        commits.diff = DiffState::new(rune_kit::diff::parse(&text));
                        commits.diff.set_wrap(self.settings.wrap_diff);
                    }
                    Err(e) => {
                        f.shown = Some(Err(e));
                        commits.diff = DiffState::default();
                    }
                }
            }
            GitDone::Branch { id, result } => {
                if let Some(f) = commits.form.as_mut().filter(|f| f.id == id) {
                    f.branch = Some(result);
                }
            }
            GitDone::Opened { id, result } => {
                commits.opening.remove(&id);
                if let Err(e) = result {
                    commits.errors.insert(id, e);
                }
            }
            GitDone::Pushed { session, result } => {
                self.sound(if result.is_ok() { Sound::Pushed } else { Sound::Error });
                let commits = &mut self.agents.commits;
                commits.pushing.remove(&session);
                commits.pushed.insert(session.clone(), (result, Instant::now()));
                self.check_unpushed(&session);
            }
            GitDone::Unpushed { session, result } => {
                commits.unpushed.insert(session, result);
            }
            GitDone::Committed { id, result } => match result {
                Ok(sha) => {
                    self.sound(Sound::Committed);
                    let commits = &mut self.agents.commits;
                    let Some(c) = commits.list.iter().find(|c| c.id == id) else {
                        // Dismissed while it committed: it was still committed.
                        return self.persist(|db| db.settle_commit(id, &CommitState::Committed(sha)));
                    };
                    let session = c.session.clone();
                    let form = commits.form.as_ref().filter(|f| f.id == id);
                    let message = form.map_or(c.message.as_str(), |f| f.message.text.as_str()).trim().to_owned();
                    let branch = form.and_then(|f| match &f.branch {
                        Some(Ok(Some(b))) => Some(b.clone()),
                        Some(Ok(None)) => Some(f.new_branch.text.trim().to_owned()),
                        _ => None,
                    });
                    let subject = self::subject(&message).to_owned();
                    commits.last.insert(session.clone(), (sha.clone(), subject.clone(), Instant::now()));
                    self.settle_commit(id, CommitState::Committed(sha.clone()));
                    let on = branch.map(|b| format!(" on `{b}`")).unwrap_or_default();
                    let text = format!(
                        "The user committed your commit suggestion {id} as {sha}{on}, with this message:\n\n{message}\n\n\
                         Those changes are in git now: don't suggest them again."
                    );
                    self.tell_agent(&session, "committed", format!("Committed {sha}: {subject}"), text);
                    // Its siblings may have shared a file.
                    self.check_commits(&session);
                }
                Err(e) => {
                    self.sound(Sound::Error);
                    let commits = &mut self.agents.commits;
                    if let Some(f) = commits.form.as_mut().filter(|f| f.id == id) {
                        f.committing = false;
                        f.error = Some(e);
                    }
                    // A refused commit may be one whose files changed: show them as they are now.
                    if let Some(c) = commits.list.iter().find(|c| c.id == id).cloned() {
                        if let Some(f) = self.agents.commits.form.as_mut().filter(|f| f.id == id) {
                            f.shown = None;
                        }
                        self.read_diff(&c);
                    }
                }
            },
        }
    }
}

/// How long "Committed <sha>" and "Opened pull request" under the tray and "Pushed …" in the
/// chat's header show.
pub(crate) const LAST_FOR: Duration = Duration::from_secs(3);

/// How long "Push failed: …" in the chat's header shows: longer than `LAST_FOR`, to be read.
pub(crate) const PUSH_ERROR_FOR: Duration = Duration::from_secs(10);

/// How long a push's result shows.
fn push_shown_for(result: &Result<String, String>) -> Duration {
    if result.is_ok() { LAST_FOR } else { PUSH_ERROR_FOR }
}

/// Drops "Committed <sha>", "Pushed …" and "Opened pull request" lines shown for `LAST_FOR` and
/// "Push failed: …" shown for `PUSH_ERROR_FOR`, and wakes when the next one is due. From `poll`;
/// whether any went.
pub fn expire(s: &mut State, tx: &mut rune::Tx) -> bool {
    let (c, prs) = (&mut s.agents.commits, &mut s.agents.prs);
    let count = |c: &Commits, prs: &crate::pr_suggest::Prs| c.last.len() + c.pushed.len() + prs.opened.len();
    let before = count(c, prs);
    c.last.retain(|_, (_, _, at)| at.elapsed() < LAST_FOR);
    c.pushed.retain(|_, (result, at)| at.elapsed() < push_shown_for(result));
    // One with a note stays until dismissed or replaced.
    prs.opened.retain(|_, o| o.note.is_some() || o.at.elapsed() < LAST_FOR);
    let shown = c
        .last
        .values()
        .map(|(_, _, at)| (at, LAST_FOR))
        .chain(c.pushed.values().map(|(r, at)| (at, push_shown_for(r))))
        .chain(prs.opened.values().filter(|o| o.note.is_none()).map(|o| (&o.at, LAST_FOR)));
    if let Some(left) = shown.map(|(at, for_)| for_.saturating_sub(at.elapsed())).min() {
        tx.wake_after(left);
    }
    count(c, prs) != before
}

/// Whether a timeline tool call is `suggest_commit`: `junction.suggest_commit` as code mode's
/// flattened rows name it, `junction_suggest_commit` as OpenCode names an MCP tool without it.
fn is_suggest_call(name: &str) -> bool {
    let tool = crate::sources::commit_tool::TOOL;
    name.strip_prefix(crate::sources::commit_tool::MCP_NAME).and_then(|rest| rest.strip_prefix(['.', '_'])) == Some(tool)
}

/// The pending suggestion a timeline call in `session` made, matched by its message's subject
/// (suggestions from before messages were one line may have a body) (then its
/// files, when two have the same message). None for a call that failed or was committed or
/// dismissed since.
pub fn for_call<'a>(s: &'a State, session: &str, call: &session_view::tools::Call) -> Option<&'a CommitSuggestion> {
    if !is_suggest_call(call.name) || *call.status != opencode_kit::model::ToolStatus::Completed {
        return None;
    }
    let input = call.payload.input();
    let message = crate::sources::commit_tool::subject(input["message"].as_str()?);
    let files: Vec<&str> = input["files"].as_array().map(|l| l.iter().filter_map(|f| f.as_str()).collect()).unwrap_or_default();
    // A subagent's call shows in its own session; its suggestion is its root's (the chat's).
    let focused = s.agents.live.focused.as_deref();
    let mut same = s.agents.commits.list.iter().filter(|c| (c.session == session || Some(c.session.as_str()) == focused) && crate::sources::commit_tool::subject(&c.message) == message);
    let first = same.clone().next();
    same.find(|c| c.files.iter().map(String::as_str).eq(files.iter().copied())).or(first)
}

/// A suggestion's call in the timeline: Commit, which opens its popover over the tray.
pub fn row_action(s: &State, session: &str, call: &session_view::tools::Call) -> Option<El> {
    let id = for_call(s, session, call)?.id;
    let k = crate::theme::kit(&s.settings.look());
    let open = s.agents.commits.form.as_ref().is_some_and(|f| f.id == id);
    let clean = matches!(s.agents.commits.fresh.get(&id), Some(Ok(Freshness::Clean)));
    // An icon: the row's arguments need the width (a text button squeezed them past its edge).
    let commit = IconButton::new(&rune_theme_opencode::icons::CIRCLE_CHECK)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(rune_kit::ControlSize::Small)
        .label("Commit")
        .help(if clean { "Nothing left to commit" } else { "Commit" })
        .disabled(open || clean)
        .on_press(move |s: &mut State| s.open_commit(id))
        .build(&k);
    Some(commit.key(format!("commit-row-{}", call.id)))
}

/// What `row_action` shows for a call can change without the call changing: when suggestions
/// are settled or the popover opens.
pub fn row_action_version(s: &State) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for c in &s.agents.commits.list {
        let clean = matches!(s.agents.commits.fresh.get(&c.id), Some(Ok(Freshness::Clean)));
        (c.id, clean).hash(&mut h);
    }
    s.agents.commits.form.as_ref().map(|f| f.id).hash(&mut h);
    h.finish()
}

/// The tray over the chat's composer: the session's pending suggestions, the last commit made
/// here, then its pull request suggestion (`pr_suggest`). None when there's none of these.
pub fn tray(s: &State, k: &Kit, session: &str, layer: &mut Vec<El>) -> Option<El> {
    let c = &k.c;
    let mine: Vec<&CommitSuggestion> = s.commits_for(session).collect();
    let last = s.agents.commits.last.get(session);
    let pr = crate::pr_suggest::tray_rows(s, k, session, layer);
    if mine.is_empty() && last.is_none() && pr.is_empty() {
        return None;
    }
    let mut list = col().key("commit-tray").w_full().px(16.0).pb(8.0).gap(6.0);
    if !mine.is_empty() {
        let n = mine.len();
        list = list.child(text(format!("{n} suggested commit{}", if n == 1 { "" } else { "s" })).font(k.ty.small).color(c.text_faint));
        // A long list scrolls rather than squeezing the timeline.
        let rows = mine.into_iter().fold(col().key("commit-rows").w_full().gap(6.0).max_h(220.0).scroll(ScrollSpec { stick_bottom: false }), |rows, sug| rows.child(suggestion_row(s, sug, k, layer)));
        list = list.child(rows);
    }
    if let Some((sha, subject, _)) = last {
        list = list.child(text(format!("Committed {sha}: {subject}")).font(k.ty.small).color(c.text_muted).truncate().key("commit-last"));
    }
    Some(list.children(pr))
}

fn suggestion_row(s: &State, sug: &CommitSuggestion, k: &Kit, layer: &mut Vec<El>) -> El {
    let c = &k.c;
    let commits = &s.agents.commits;
    let id = sug.id;
    let n = sug.files.len();
    let mut meta = row().gap(8.0).center_y().child(text(format!("{n} file{}", if n == 1 { "" } else { "s" })).font(k.ty.small).color(c.text_faint));
    let clean = matches!(commits.fresh.get(&id), Some(Ok(Freshness::Clean)));
    match commits.fresh.get(&id) {
        Some(Ok(Freshness::Changed)) => meta = meta.child(text("Changed since it was suggested").font(k.ty.small).color(amber(k))),
        Some(Ok(Freshness::Clean)) => meta = meta.child(text("Nothing left to commit").font(k.ty.small).color(c.text_faint)),
        Some(Err(e)) => meta = meta.child(text(e.clone()).font(k.ty.small).color(red(k)).truncate().shrink().min_w(0.0)),
        _ => {}
    }
    let mut body = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(2.0)
        .child(text(subject(&sug.message).to_owned()).font(k.ty.ui).color(c.text_base).truncate())
        .child(meta);
    if let Some(e) = commits.errors.get(&id) {
        body = body.child(text(e.clone()).font(k.ty.small).color(red(k)).wrap());
    }
    let opening = commits.opening.contains(&id);
    let diff = button(if opening { "Opening" } else { "Open diff" })
        .disabled(opening || clean)
        .help("Open the folder in the editor, then the changed files")
        .on_press(move |s: &mut State| s.open_diff(id))
        .build(k)
        .key(format!("commit-diff-{id}"));
    let open = commits.form.as_ref().is_some_and(|f| f.id == id);
    let trigger = button("Commit").disabled(clean && !open).on_press(move |s: &mut State| s.open_commit(id)).build(k).key(format!("commit-open-{id}"));
    let commit = popover(s, sug, trigger, k, layer);
    let dismiss = IconButton::new(&glyphs::CLOSE)
        .variant(IconButtonVariant::GhostMuted)
        .label("Dismiss suggestion")
        .help("Dismiss")
        .on_press(move |s: &mut State| s.dismiss_commit(id))
        .build(k)
        .key(format!("commit-dismiss-{id}"));
    row()
        .key(format!("commit-{id}"))
        .w_full()
        .padding(8.0)
        .gap(8.0)
        .center_y()
        .radius(k.radius.sm)
        .border(1.0, c.border_muted)
        .fill(c.layer_01)
        .child(body)
        .child(diff)
        .child(commit)
        .child(dismiss)
}

/// Commit's popover: the message, editable, the files, the branch, then Cancel and Commit.
fn popover(s: &State, sug: &CommitSuggestion, trigger: El, k: &Kit, layer: &mut Vec<El>) -> El {
    let form = s.agents.commits.form.as_ref().filter(|f| f.id == sug.id);
    let pop = Popover::new(format!("commit-pop-{}", sug.id)).trigger(trigger).title("Commit").label("Commit").placement(Placement::TopEnd).open(form.is_some()).on_close(|s: &mut State| s.close_commit());
    let Some(f) = form else { return crate::view::popover(pop, k, layer) };
    let c = &k.c;
    let message = TextArea::new(&f.message)
        .label("Commit message")
        .auto_grow(3, 10)
        .width(None)
        .on_edit(|s: &mut State| &mut s.agents.commits.form.as_mut().expect("form open while editing").message)
        .build(k)
        .key("commit-message");
    let mut body = col().w_full().gap(12.0).child(diff_view(s, sug, f, k)).child(message);
    match &f.branch {
        None => body = body.child(row().gap(8.0).center_y().child(Spinner::new().size(12.0).build(k)).child(text("Reading the branch").font(k.ty.small).color(c.text_muted))),
        Some(Ok(Some(b))) => body = body.child(text(format!("On {b}")).font(k.ty.small).color(c.text_muted).key("commit-branch")),
        Some(Ok(None)) => {
            let input = TextInput::new(&f.new_branch)
                .label("Branch")
                .width(None)
                .invalid(f.new_branch.text.trim().is_empty())
                .on_edit(|s: &mut State| &mut s.agents.commits.form.as_mut().expect("form open while editing").new_branch)
                .on_submit(|s: &mut State, _| s.confirm_commit())
                .build(k)
                .key("commit-new-branch");
            body = body.child(Field::new().label("New branch").control(input).suffix("HEAD isn't on a branch (a new worktree). Junction creates this one first.").build(k));
        }
        Some(Err(e)) => body = body.child(text(format!("Couldn't read the branch: {e}")).font(k.ty.small).color(red(k)).wrap()),
    }
    if matches!(s.agents.commits.fresh.get(&f.id), Some(Ok(Freshness::Changed))) {
        body = body.child(text("These files changed since it was suggested: the diff shows them as they are now, as the commit takes them.").font(k.ty.small).color(amber(k)).wrap());
    }
    if let Some(e) = &f.error {
        // A hook's output can run long.
        body = body.child(col().w_full().max_h(160.0).scroll(ScrollSpec { stick_bottom: false }).child(text(e.clone()).font(k.ty.small).color(red(k)).wrap()).key("commit-error"));
    }
    let blocked = s.commit_blocked(f);
    let go = button(if f.committing { "Committing" } else { "Commit" }).disabled(blocked.is_some()).on_press(|s: &mut State| s.confirm_commit()).build(k).key("commit-confirm");
    let cancel = button("Cancel").disabled(f.committing).on_press(|s: &mut State| s.close_commit()).build(k).key("commit-cancel");
    body = body.child(row().w_full().justify_end().gap(8.0).child(cancel).child(go));
    // Wide for the diff: it reaches over the board, left of the side pane.
    let wide = crate::theme::popover_kit(k, POPOVER_W, POPOVER_W);
    crate::view::popover(pop.child(body), &wide, layer)
}

/// The diff's wrap button while lines run on: `TEXT_WRAP`'s lines, the middle one running past
/// the edge.
static NO_WRAP: rune::Icon = rune::Icon {
    name: "junction-no-wrap",
    view: 16.0,
    body: r#"<path d="M1.5 3.5H14.5M1.5 8H14M12 5.5L14.5 8L12 10.5M1.5 12.5H5" stroke-linecap="round" stroke-linejoin="round" stroke="currentColor"/>"#,
};

/// The Commit popover's width.
const POPOVER_W: f32 = 720.0;
/// The most the popover's diff takes before it scrolls.
const DIFF_MAX_H: f32 = 360.0;

/// The popover's diff: the suggestion's files as the commit takes them (`Commits::diff`), each
/// folding from its header. While it's read, and if it can't be, the files' names instead.
fn diff_view(s: &State, sug: &CommitSuggestion, f: &CommitForm, k: &Kit) -> El {
    let c = &k.c;
    let files = || text(sug.files.join("\n")).font(k.ty.small).color(c.text_faint).wrap().max_lines(8).key("commit-files");
    match &f.shown {
        None => col()
            .w_full()
            .gap(8.0)
            .child(row().gap(8.0).center_y().child(Spinner::new().size(12.0).build(k)).child(text("Reading the diff").font(k.ty.small).color(c.text_muted)))
            .child(files()),
        Some(Err(e)) => col().w_full().gap(8.0).child(text(format!("Couldn't read the diff: {e}")).font(k.ty.small).color(red(k)).wrap()).child(files()),
        Some(Ok(_)) if s.agents.commits.diff.files().is_empty() => text("Nothing left to commit in these files.").font(k.ty.small).color(c.text_muted).key("commit-diff-empty"),
        Some(Ok(_)) => {
            let d = &s.agents.commits.diff;
            // Its glyph is the state the diff is in; its tooltip, what a press does.
            let wrapped = s.settings.wrap_diff;
            let wrap = IconButton::new(if wrapped { &rune_theme_opencode::icons::TEXT_WRAP } else { &NO_WRAP })
                .variant(IconButtonVariant::GhostMuted)
                .control_size(rune_kit::ControlSize::Small)
                .label(if wrapped { "Lines wrap" } else { "Lines don't wrap" })
                .help(if wrapped { "Don't wrap lines" } else { "Wrap lines" })
                .on_press(|s: &mut State| s.toggle_diff_wrap())
                .build(k)
                .key("commit-diff-wrap");
            let diff = col()
                .key("commit-diff")
                .w_full()
                .h(diff_height(d))
                .radius(k.radius.sm)
                .border(1.0, c.border_muted)
                .clip_rounded(k.radius.sm)
                .child(DiffView::new(|s: &State| &s.agents.commits.diff, |s: &mut State| &mut s.agents.commits.diff).key("commit-diff-view").build(s, k));
            let (n, adds, dels) = d.files().iter().fold((0, 0, 0), |(n, a, r), f| (n + 1, a + f.additions(), r + f.deletions()));
            let summary = row()
                .key("commit-diff-summary")
                .gap(8.0)
                .center_y()
                .child(text(format!("{n} file{}", if n == 1 { "" } else { "s" })).font(k.ty.small).color(c.text_muted))
                .child(text(format!("+{adds}")).font(k.ty.small).color(green(k)))
                .child(text(format!("−{dels}")).font(k.ty.small).color(red(k)));
            col().w_full().gap(4.0).child(row().w_full().center_y().child(summary).child(rune::spacer()).child(wrap)).child(diff)
        }
    }
}

/// The diff's height: its rows at the view's line height, up to `DIFF_MAX_H`.
fn diff_height(d: &DiffState) -> f32 {
    // Rows are 20 points, a file's header 44; its folds a little more than a line.
    let rows = d.row_count() as f32 * 20.0 + d.files().len() as f32 * 24.0 + 2.0;
    rows.clamp(80.0, DIFF_MAX_H)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::git::tests::Repo;

    fn suggestion(dir: &str) -> CommitSuggestion {
        CommitSuggestion {
            id: 0,
            session: "ses_2".into(),
            directory: dir.into(),
            message: "Hide archived tags in the bulk-apply menu\n\nThe menu's query filters them.".into(),
            files: vec!["a.txt".into()],
            fingerprint: String::new(),
            created_at: 1,
            state: CommitState::Pending,
        }
    }

    #[test]
    fn push_shows_while_it_goes_then_what_went() {
        let mut s = crate::init();
        crate::scene_agent_chat(&mut s);
        let id = s.agents.live.chat.clone().unwrap();
        s.push_session(&id);
        assert!(s.agents.commits.pushing.contains(&id));
        s.got_git(GitDone::Pushed { session: id.clone(), result: Err("rejected".into()) });
        assert!(!s.agents.commits.pushing.contains(&id));
        assert_eq!(s.agents.commits.pushed.get(&id).map(|p| &p.0), Some(&Err("rejected".into())));
        let mut tx = rune::Tx::default();
        s.agents.commits.pushed.get_mut(&id).unwrap().1 = Instant::now() - LAST_FOR;
        assert!(!expire(&mut s, &mut tx), "a failed push shows for longer");
        s.agents.commits.pushed.get_mut(&id).unwrap().1 = Instant::now() - PUSH_ERROR_FOR;
        assert!(expire(&mut s, &mut tx), "then goes");
        s.got_git(GitDone::Pushed { session: id.clone(), result: Err("rejected".into()) });
        s.push_session(&id);
        assert_eq!(s.agents.commits.pushed.get(&id), None, "a new push clears the last result");
        s.got_git(GitDone::Pushed { session: id.clone(), result: Ok("ENROLY-1 to origin".into()) });
        assert_eq!(s.agents.commits.pushed.get(&id).map(|p| &p.0), Some(&Ok("ENROLY-1 to origin".into())));
        assert!(!expire(&mut s, &mut tx), "still showing");
        s.agents.commits.pushed.get_mut(&id).unwrap().1 = Instant::now() - LAST_FOR;
        assert!(expire(&mut s, &mut tx), "gone after LAST_FOR");
        assert!(s.agents.commits.pushed.is_empty());
    }

    #[test]
    fn push_is_off_with_nothing_to_push() {
        let mut s = crate::init();
        crate::scene_agent_chat(&mut s);
        let id = s.agents.live.chat.clone().unwrap();
        assert!(!s.nothing_to_push(&id), "on until read");
        s.got_git(GitDone::Unpushed { session: id.clone(), result: Err("not a repository".into()) });
        assert!(!s.nothing_to_push(&id), "on when unreadable: the push says why");
        s.got_git(GitDone::Unpushed { session: id.clone(), result: Ok(0) });
        assert!(s.nothing_to_push(&id));
        s.push_session(&id);
        assert!(!s.agents.commits.pushing.contains(&id), "nothing sent");
        s.got_git(GitDone::Unpushed { session: id.clone(), result: Ok(2) });
        s.push_session(&id);
        assert!(s.agents.commits.pushing.contains(&id));
    }

    #[test]
    fn a_suggestion_is_listed_until_committed_or_dismissed() {
        let mut s = crate::init();
        crate::scene_agent_chat(&mut s);
        s.got_commit(suggestion("/w"));
        s.got_commit(suggestion("/w"));
        let ids: Vec<i64> = s.commits_for("ses_2").map(|c| c.id).collect();
        assert_eq!(ids.len(), 2);
        assert_ne!(ids[0], ids[1]);
        s.dismiss_commit(ids[0]);
        assert_eq!(s.commits_for("ses_2").count(), 1);

        s.open_commit(ids[1]);
        let f = s.agents.commits.form.as_ref().unwrap();
        assert_eq!(f.new_branch.text, "LUM-268", "a detached HEAD's branch defaults to the ticket");
        assert_eq!(s.commit_blocked(f), Some("Reading the branch"));
        s.got_git(GitDone::Branch { id: ids[1], result: Ok(None) });
        assert_eq!(s.commit_blocked(s.agents.commits.form.as_ref().unwrap()), Some("Reading the diff"));
        let patch = "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-old\n+new\n";
        s.got_git(GitDone::Diff { id: ids[1], result: Ok((Freshness::Changed, patch.into())) });
        s.agents.commits.form.as_mut().unwrap().new_branch = TextEdit::new(" ");
        assert_eq!(s.commit_blocked(s.agents.commits.form.as_ref().unwrap()), Some("Name the branch"));
        s.got_git(GitDone::Branch { id: ids[1], result: Ok(Some("main".into())) });
        assert_eq!(s.commit_blocked(s.agents.commits.form.as_ref().unwrap()), None);
        assert_eq!(s.agents.commits.diff.files().len(), 1, "the popover's diff");
        assert!(!s.agents.commits.diff.wrap());
        s.toggle_diff_wrap();
        assert!(s.settings.wrap_diff && s.agents.commits.diff.wrap(), "Wrap lines wraps it, and is kept");
        s.got_git(GitDone::Diff { id: ids[1], result: Ok((Freshness::Changed, patch.into())) });
        assert!(s.agents.commits.diff.wrap(), "a diff read again wraps too");
        assert_eq!(s.agents.commits.fresh.get(&ids[1]), Some(&Ok(Freshness::Changed)));

        let (commands, mut rx) = tokio::sync::mpsc::unbounded_channel();
        s.link = Some(crate::sync::Link { commands, events: std::sync::mpsc::channel().1 });
        s.confirm_commit();
        let expect = std::iter::from_fn(|| rx.try_recv().ok()).find_map(|c| match c {
            Command::Git(GitJob::Commit { expect, .. }) => Some(expect),
            _ => None,
        });
        assert_eq!(expect, Some(Some(git::fingerprint(patch))), "commits only the diff shown, though it changed since it was suggested");
        assert!(s.agents.commits.form.as_ref().unwrap().committing);
        s.close_commit();
        assert!(s.agents.commits.form.is_some(), "not closed mid-commit");
        s.got_git(GitDone::Committed { id: ids[1], result: Err("lint failed".into()) });
        let f = s.agents.commits.form.as_ref().unwrap();
        assert_eq!((f.committing, f.error.as_deref()), (false, Some("lint failed")));
        s.got_git(GitDone::Committed { id: ids[1], result: Ok("1a2b3c4".into()) });
        assert_eq!(s.commits_for("ses_2").count(), 0);
        assert!(s.agents.commits.form.is_none());
        let (sha, subject, _) = s.agents.commits.last.get("ses_2").unwrap();
        assert_eq!((sha.as_str(), subject.as_str()), ("1a2b3c4", "Hide archived tags in the bulk-apply menu"));
        let mut tx = rune::Tx::default();
        assert!(!expire(&mut s, &mut tx), "still showing");
        s.agents.commits.last.get_mut("ses_2").unwrap().2 = Instant::now() - LAST_FOR;
        assert!(expire(&mut s, &mut tx), "gone after LAST_FOR");
        assert!(s.agents.commits.last.is_empty());
    }

    #[test]
    fn a_commit_is_told_to_its_agent_without_waking_it() {
        use crate::sources::opencode_live::{LiveCommand, LiveEvent};
        let mut s = crate::init();
        crate::scene_agent_chat(&mut s);
        let (commands, mut rx) = tokio::sync::mpsc::unbounded_channel();
        s.link = Some(crate::sync::Link { commands, events: std::sync::mpsc::channel().1 });
        s.got_commit(suggestion("/w"));
        let id = s.commits_for("ses_2").next().unwrap().id;
        s.open_commit(id);
        s.got_git(GitDone::Branch { id, result: Ok(None) });
        s.agents.commits.form.as_mut().unwrap().message = TextEdit::new("Hide archived tags (edited)");
        s.got_git(GitDone::Committed { id, result: Ok("1a2b3c4".into()) });
        let told = std::iter::from_fn(|| rx.try_recv().ok()).find_map(|c| match c {
            Command::Live(LiveCommand::Synthetic { session, id, text, description, metadata, resume, .. }) => Some((session, id, text, description, metadata, resume)),
            _ => None,
        });
        let (session, msg, text, description, metadata, resume) = told.expect("a note to the agent");
        assert_eq!((session.as_str(), metadata["kind"].as_str(), resume), ("ses_2", Some("committed"), false));
        assert_eq!(description, "Committed 1a2b3c4: Hide archived tags (edited)");
        assert!(text.contains(&format!("suggestion {id} as 1a2b3c4 on `LUM-268`")) && text.contains("Hide archived tags (edited)"), "{text}");
        let unread = s.master.unread;
        s.got_live(LiveEvent::SyntheticSent { id: msg, result: Ok(()) });
        assert!(s.agents.commits.told.is_empty());
        assert_eq!(s.master.unread, unread, "not the master's digest");
    }

    #[test]
    fn a_suggest_commit_call_in_the_timeline_finds_its_pending_suggestion() {
        use opencode_kit::model::ToolStatus;
        let mut s = crate::init();
        crate::scene_agent_chat(&mut s);
        let mut first = suggestion("/w");
        first.message = "Same message".into();
        s.got_commit(first.clone());
        s.got_commit(CommitSuggestion { files: vec!["b.txt".into()], ..first.clone() });
        s.got_commit(suggestion("/w"));
        let ids: Vec<i64> = s.agents.commits.list.iter().map(|c| c.id).collect();
        let found = |s: &State, name: &str, status: ToolStatus, input: serde_json::Value| {
            let payload = opencode_kit::model::ToolPayload::new(name, input, serde_json::Value::Null);
            let call = session_view::tools::Call::from_payload("t1", name, &status, &payload);
            for_call(s, "ses_2", &call).map(|c| c.id)
        };
        let hide = serde_json::json!({"message": "Hide archived tags in the bulk-apply menu\n\nThe menu's query filters them.", "files": ["a.txt"]});
        assert_eq!(found(&s, "junction.suggest_commit", ToolStatus::Completed, hide.clone()), Some(ids[2]), "code mode's name");
        assert_eq!(found(&s, "junction_suggest_commit", ToolStatus::Completed, hide.clone()), Some(ids[2]), "an MCP tool's name");
        assert_eq!(found(&s, "other_suggest_commit", ToolStatus::Completed, hide.clone()), None);
        assert_eq!(found(&s, "junction.suggest_commit", ToolStatus::Error, hide.clone()), None, "a refused call made none");
        let same = |files: &[&str]| serde_json::json!({"message": "Same message", "files": files});
        assert_eq!(found(&s, "junction.suggest_commit", ToolStatus::Completed, same(&["b.txt"])), Some(ids[1]), "the same message: by files");
        assert_eq!(found(&s, "junction.suggest_commit", ToolStatus::Completed, same(&["/w/a.txt"])), Some(ids[0]), "else the oldest");

        let payload = opencode_kit::model::ToolPayload::new("junction.suggest_commit", hide.clone(), serde_json::Value::Null);
        assert!(row_action(&s, "ses_2", &session_view::tools::Call::from_payload("t1", "junction.suggest_commit", &ToolStatus::Completed, &payload)).is_some());
        let before = row_action_version(&s);
        s.dismiss_commit(ids[2]);
        assert_ne!(row_action_version(&s), before, "its row draws again");
        assert_eq!(found(&s, "junction.suggest_commit", ToolStatus::Completed, hide), None, "settled: no button");
    }

    #[test]
    fn the_jobs_check_and_commit_in_the_folder() {
        let r = Repo::new("jobs");
        r.write("a.txt", "changed\n");
        let dir = r.0.to_str().unwrap().to_owned();
        let c = crate::sources::commit_tool::suggest(&dir, "ses_2", &serde_json::json!({"message": "Change a", "files": ["a.txt"]}), 1).unwrap();
        let GitDone::Checked(fresh) = run(GitJob::Check(vec![(7, dir.clone(), c.files.clone(), c.fingerprint.clone())])) else { panic!() };
        assert_eq!(fresh, [(7, Ok(Freshness::Same))]);
        let GitDone::Diff { result, .. } = run(GitJob::Diff { id: 7, dir: dir.clone(), files: c.files.clone(), fingerprint: c.fingerprint.clone() }) else { panic!() };
        let (fresh, text) = result.expect("the diff");
        assert_eq!(fresh, Freshness::Same);
        assert_eq!(git::fingerprint(&text), c.fingerprint, "the diff suggested");
        assert_eq!(rune_kit::diff::parse(&text).len(), 1);
        let GitDone::Branch { result, .. } = run(GitJob::Branch { id: 7, dir: dir.clone() }) else { panic!() };
        assert_eq!(result, Ok(Some("main".into())));
        let GitDone::Committed { result, .. } = run(GitJob::Commit { id: 7, dir: dir.clone(), files: c.files.clone(), message: "Change a (edited)".into(), branch: None, expect: None }) else { panic!() };
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(r.git(&["log", "-1", "--format=%s"]).trim(), "Change a (edited)");
        let GitDone::Checked(fresh) = run(GitJob::Check(vec![(7, dir, c.files, c.fingerprint)])) else { panic!() };
        assert_eq!(fresh, [(7, Ok(Freshness::Clean))]);
    }
}
