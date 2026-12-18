//! PR watching, the worker's half: my open pull requests that are watched (`watched`: their eye,
//! else Settings › PR watching's default) are read after each GitHub sync (`GitHub::watch`, a few
//! to a query, `FIELDS`), and what changed since the last look wakes the session working on each
//! (`deliver`): new review feedback, a newly failing check on its head (with the failing Actions
//! jobs' log tails), its turning conflicted, and its merge or close, which ends the watch.
//!
//! A pull request's first look (watching it newly) marks what it has as seen, so nothing from
//! before floods in; one that stops being watched forgets what it saw. What changed is consumed
//! whether or not it's sent (its kind switched off, watching paused, no session to route to),
//! except when a send fails: then it's found again on the next round. Watching pauses after
//! `PrWatch::pause_after` wakes in a row (a merge or close doesn't count); a prompt from me in
//! the session, or the eye, resets the count. Junction never starts a session for it.

use std::collections::HashSet;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::model::{AgentSession, PullRequest};
use crate::settings::PrWatch;
use crate::store::Store;

/// A pull request's watch, as the store keeps it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Row {
    /// `PullRequest::id`.
    pub pr: String,
    /// The eye's choice; None follows `PrWatch::default_on`.
    pub watch: Option<bool>,
    /// Its first look happened: what it had then is the baseline.
    pub looked: bool,
    /// The head commit the failing checks in `ci_seen` were on.
    pub head: String,
    /// Failing checks on `head` already heard of, by name.
    pub ci_seen: Vec<String>,
    pub conflicting: bool,
    /// Wakes in a row with no prompt from me between.
    pub wakes: u32,
    /// The session last woken.
    pub session: Option<String>,
    /// The last thing to wake for found no session.
    pub unrouted: bool,
    /// The pull request as last on the board, to route its merge or close after it's left.
    pub data: Option<PullRequest>,
    /// What last woke its session (`description`); empty before any wake.
    pub last_woke: String,
}

impl Row {
    /// Whether it's watched, its eye's choice else the default.
    pub fn watched(&self, on: &PrWatch) -> bool {
        self.watch.unwrap_or(on.default_on)
    }

    /// Whether watching paused: `pause_after` wakes in a row.
    pub fn paused(&self, on: &PrWatch) -> bool {
        on.pause_after > 0 && self.wakes >= on.pause_after
    }
}

/// Whether `pr` can be watched at all: mine and open.
pub fn watchable(pr: &PullRequest) -> bool {
    pr.mine && !pr.merged
}

/// Whether `pr` is watched: watchable, and its eye (else the default) says so.
pub fn watched(pr: &PullRequest, rows: &[Row], on: &PrWatch) -> bool {
    watchable(pr) && rows.iter().find(|r| r.pr == pr.id).map_or(on.default_on, |r| r.watched(on))
}

/// How a pull request's watch stands, for its eye and Master's `list_watches`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    Watching,
    Off,
    /// `PrWatch::pause_after` wakes in a row.
    Paused,
    /// The last thing to wake for found no session.
    NoSession,
}

impl Standing {
    pub fn label(self) -> &'static str {
        match self {
            Standing::Watching => "watching",
            Standing::Off => "not watching",
            Standing::Paused => "paused",
            Standing::NoSession => "watching, no session to wake",
        }
    }
}

/// How `pr`'s watch stands; None for one that can't be watched (not mine, merged).
pub fn standing(pr: &PullRequest, rows: &[Row], on: &PrWatch) -> Option<Standing> {
    if !watchable(pr) {
        return None;
    }
    Some(match rows.iter().find(|r| r.pr == pr.id) {
        Some(r) if !r.watched(on) => Standing::Off,
        Some(r) if r.paused(on) => Standing::Paused,
        Some(r) if r.unrouted => Standing::NoSession,
        Some(_) => Standing::Watching,
        None if on.default_on => Standing::Watching,
        None => Standing::Off,
    })
}

/// A pull request to read: its id, repository and number.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub id: String,
    pub repo: String,
    pub number: u64,
}

/// What to read after a sync: the watched open pull requests, and those looked at before that
/// left the open list (merged, closed), to hear how they ended.
pub fn targets(prs: &[PullRequest], rows: &[Row], on: &PrWatch) -> Vec<Target> {
    let mut out: Vec<Target> = prs.iter().filter(|p| watched(p, rows, on)).map(|p| Target { id: p.id.clone(), repo: p.repo.clone(), number: p.number }).collect();
    let left: Vec<Target> = rows
        .iter()
        .filter(|r| r.looked && r.watched(on) && !out.iter().any(|t| t.id == r.pr))
        .filter_map(|r| {
            let (repo, n) = r.pr.rsplit_once('#')?;
            Some(Target { id: r.pr.clone(), repo: repo.to_owned(), number: n.parse().ok()? })
        })
        .collect();
    out.extend(left);
    out
}

/// A round's read of the watched pull requests (`GitHub::watch`).
#[derive(Debug, Default)]
pub struct Read {
    /// Every pull request asked for.
    pub targets: Vec<String>,
    /// Those read.
    pub seen: Vec<Seen>,
    /// Those whose query failed: neither read nor gone, so what's known of them is kept.
    pub failed: Vec<String>,
    /// The board's pull requests as this sync fetched them.
    pub prs: Vec<PullRequest>,
}

/// A watched pull request as GitHub has it now.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Seen {
    pub pr: String,
    pub state: Life,
    pub base: String,
    pub head: String,
    /// None while GitHub is still working out whether it merges cleanly.
    pub conflicting: Option<bool>,
    pub failures: Vec<Failure>,
    pub feedback: Vec<Feedback>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Life {
    #[default]
    Open,
    Merged,
    Closed,
}

/// A failing check on the head commit: a workflow's newest run, an app's suite or a commit status.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Failure {
    pub name: String,
    pub url: String,
    /// Its failing jobs (an Actions workflow's, whose logs can be read) or check runs.
    pub jobs: Vec<Job>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Job {
    pub name: String,
    pub url: String,
    /// An Actions job's id, for its log.
    pub id: Option<u64>,
}

/// One item of feedback on a pull request.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Feedback {
    /// GitHub's node id.
    pub id: String,
    pub kind: Kind,
    pub author: String,
    /// When it was made (RFC 3339).
    pub at: String,
    pub body: String,
    pub url: String,
    /// An inline comment's file and line.
    pub path: Option<String>,
    pub line: Option<u64>,
    /// A review's state: `APPROVED`, `CHANGES_REQUESTED`, `COMMENTED`.
    pub state: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    /// A comment on the pull request's conversation.
    #[default]
    Comment,
    Review,
    /// A comment in a review thread, on a file.
    Inline,
}

/// Conclusions that fail a check run or suite.
const FAILING: [&str; 4] = ["FAILURE", "TIMED_OUT", "STARTUP_FAILURE", "ACTION_REQUIRED"];

/// Per pull request, the GraphQL fields `GitHub::watch` asks for.
pub const FIELDS: &str = "state baseRefName headRefOid mergeable
  comments(last: 30) { nodes { id author { login } createdAt body url } }
  reviews(last: 30) { nodes { id author { login } state submittedAt body url } }
  reviewThreads(last: 60) { nodes { isResolved path line originalLine
    comments(last: 20) { nodes { id author { login } createdAt body url } } } }
  commits(last: 1) { nodes { commit { status { contexts { context state targetUrl } }
    checkSuites(first: 50) { nodes { status conclusion app { slug } workflowRun { createdAt url workflow { name } }
      checkRuns(first: 30, filterBy: { conclusions: [FAILURE, TIMED_OUT, STARTUP_FAILURE, ACTION_REQUIRED] }) { nodes { name detailsUrl databaseId } } } } } } }";

/// A pull request node (`FIELDS`) as `Seen`; `account` is me, whose feedback isn't any.
pub fn parse(pr: &str, n: &Value, account: &str) -> Seen {
    let state = match n["state"].as_str() {
        Some("MERGED") => Life::Merged,
        Some("CLOSED") => Life::Closed,
        _ => Life::Open,
    };
    let conflicting = match n["mergeable"].as_str() {
        Some("CONFLICTING") => Some(true),
        Some("MERGEABLE") => Some(false),
        _ => None,
    };
    Seen {
        pr: pr.to_owned(),
        state,
        base: n["baseRefName"].as_str().unwrap_or_default().to_owned(),
        head: n["headRefOid"].as_str().unwrap_or_default().to_owned(),
        conflicting,
        failures: failures(&n["commits"]["nodes"][0]["commit"]),
        feedback: feedback(n, account),
    }
}

/// The head commit's failing checks: each workflow's newest run (a newer run that passed
/// supersedes a failure) or app's suite, failed or with failed jobs while it runs, then the
/// failing commit statuses.
fn failures(commit: &Value) -> Vec<Failure> {
    let nodes = |v: &Value| v["nodes"].as_array().cloned().unwrap_or_default();
    let mut newest: Vec<(String, String, Value)> = Vec::new();
    for s in nodes(&commit["checkSuites"]) {
        let run = &s["workflowRun"];
        let Some(name) = run["workflow"]["name"].as_str().or_else(|| s["app"]["slug"].as_str()) else { continue };
        let started = run["createdAt"].as_str().unwrap_or_default().to_owned();
        match newest.iter_mut().find(|(n, _, _)| n == name) {
            Some(seen) if started >= seen.1 => *seen = (name.to_owned(), started, s),
            Some(_) => {}
            None => newest.push((name.to_owned(), started, s)),
        }
    }
    let mut out = Vec::new();
    for (name, _, s) in newest {
        let actions = s["app"]["slug"].as_str() == Some("github-actions");
        let jobs: Vec<Job> = nodes(&s["checkRuns"])
            .iter()
            .map(|r| Job {
                name: r["name"].as_str().unwrap_or_default().to_owned(),
                url: r["detailsUrl"].as_str().unwrap_or_default().to_owned(),
                id: r["databaseId"].as_u64().filter(|_| actions),
            })
            .collect();
        let failed = s["status"].as_str() == Some("COMPLETED") && s["conclusion"].as_str().is_some_and(|c| FAILING.contains(&c));
        if !failed && jobs.is_empty() {
            continue;
        }
        let url = s["workflowRun"]["url"].as_str().map(str::to_owned).or_else(|| jobs.first().map(|j| j.url.clone())).unwrap_or_default();
        out.push(Failure { name, url, jobs });
    }
    for c in commit["status"]["contexts"].as_array().into_iter().flatten() {
        if matches!(c["state"].as_str(), Some("FAILURE" | "ERROR"))
            && let Some(name) = c["context"].as_str()
        {
            out.push(Failure { name: name.to_owned(), url: c["targetUrl"].as_str().unwrap_or_default().to_owned(), jobs: Vec::new() });
        }
    }
    out
}

/// The feedback in a pull request node, but mine (`account`), pending reviews, a review with no
/// words unless it requests changes (a bare approval asks nothing; a bare comment only holds
/// inline comments, listed on their own), resolved threads and noise.
fn feedback(n: &Value, account: &str) -> Vec<Feedback> {
    let nodes = |v: &Value| v["nodes"].as_array().cloned().unwrap_or_default();
    let author = |v: &Value| v["author"]["login"].as_str().unwrap_or("ghost").to_owned();
    let theirs = |v: &Value| !author(v).eq_ignore_ascii_case(account);
    let item = |v: &Value, kind: Kind, at: &str| Feedback {
        id: v["id"].as_str().unwrap_or_default().to_owned(),
        kind,
        author: author(v),
        at: v[at].as_str().unwrap_or_default().to_owned(),
        body: v["body"].as_str().unwrap_or_default().trim().to_owned(),
        url: v["url"].as_str().unwrap_or_default().to_owned(),
        ..Feedback::default()
    };
    let mut out = Vec::new();
    for c in nodes(&n["comments"]).iter().filter(|c| theirs(c)) {
        out.push(item(c, Kind::Comment, "createdAt"));
    }
    for r in nodes(&n["reviews"]).iter().filter(|r| theirs(r)) {
        let state = r["state"].as_str().unwrap_or_default();
        let wordless = r["body"].as_str().is_none_or(|b| b.trim().is_empty());
        if state == "PENDING" || (wordless && state != "CHANGES_REQUESTED") {
            continue;
        }
        out.push(Feedback { state: Some(state.to_owned()), ..item(r, Kind::Review, "submittedAt") });
    }
    for t in nodes(&n["reviewThreads"]).iter().filter(|t| t["isResolved"] != true) {
        let path = t["path"].as_str().map(str::to_owned);
        let line = t["line"].as_u64().or_else(|| t["originalLine"].as_u64());
        for c in nodes(&t["comments"]).iter().filter(|c| theirs(c)) {
            out.push(Feedback { path: path.clone(), line, ..item(c, Kind::Inline, "createdAt") });
        }
    }
    out.retain(|f| !f.id.is_empty() && !noise(f));
    for f in &mut out {
        f.body = strip_html_comments(&f.body);
    }
    out
}

/// Comments that aren't review: CI's own (`github-actions`, whose failures wake on their own),
/// CodeRabbit's walkthrough summary and its acknowledgements of `@coderabbitai` commands. Its
/// reviews, inline comments and chat replies stay.
fn noise(f: &Feedback) -> bool {
    f.kind == Kind::Comment
        && (f.author.eq_ignore_ascii_case("github-actions")
            || f.body.contains("auto-generated comment: summarize by coderabbit")
            || f.body.contains("<summary>Action performed</summary>"))
}

/// `s` without its `<!-- … -->` comments (CodeRabbit's markers), trimmed.
fn strip_html_comments(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        rest = match rest[start..].find("-->") {
            Some(end) => &rest[start + end + 3..],
            None => "",
        };
    }
    out.push_str(rest);
    out.trim().to_owned()
}

/// What woke a session.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Feedback(Vec<Feedback>),
    Failing(Vec<Failure>),
    Conflicts,
    Ended(Life),
}

/// A look's outcome: what to wake for (the kinds switched on), and the row's state after it.
#[derive(Debug, Default, PartialEq)]
pub struct Step {
    pub events: Vec<Event>,
    pub head: String,
    pub ci_seen: Vec<String>,
    pub conflicting: bool,
    /// Feedback ids to mark seen.
    pub seen: Vec<String>,
    /// Merged or closed: the watch ends.
    pub ended: bool,
}

/// Compares `now` with the row (and its seen feedback): a first look only takes the baseline.
pub fn step(row: &Row, seen_ids: &HashSet<String>, now: &Seen, on: &PrWatch) -> Step {
    let ids: Vec<String> = now.feedback.iter().map(|f| f.id.clone()).collect();
    let failing: Vec<String> = now.failures.iter().map(|f| f.name.clone()).collect();
    let ended = now.state != Life::Open;
    if !row.looked {
        return Step { events: Vec::new(), head: now.head.clone(), ci_seen: failing, conflicting: now.conflicting.unwrap_or(false), seen: ids, ended };
    }
    let mut events = Vec::new();
    if ended {
        events.push(Event::Ended(now.state));
    }
    let new: Vec<Feedback> = now.feedback.iter().filter(|f| !seen_ids.contains(&f.id)).cloned().collect();
    if on.feedback && !new.is_empty() {
        events.push(Event::Feedback(new));
    }
    // A new head starts its checks afresh.
    let was: &[String] = if row.head == now.head { &row.ci_seen } else { &[] };
    let newly: Vec<Failure> = now.failures.iter().filter(|f| !was.contains(&f.name)).cloned().collect();
    if on.ci && !ended && !newly.is_empty() {
        events.push(Event::Failing(newly));
    }
    let mut ci_seen = was.to_vec();
    ci_seen.extend(failing.into_iter().filter(|n| !was.contains(n)));
    let conflicting = now.conflicting.unwrap_or(row.conflicting);
    if on.conflicts && !ended && conflicting && !row.conflicting {
        events.push(Event::Conflicts);
    }
    Step { events, head: now.head.clone(), ci_seen, conflicting, seen: ids, ended }
}

/// Where a pull request's wakes go: among the recorded sessions, the newest whose folder is on
/// the pull request's branch, else the newest under one of its tickets. `branch_of` reads a
/// folder's branch.
pub fn session_for<'a>(pr: &PullRequest, sessions: &'a [AgentSession], branch_of: &dyn Fn(&str) -> Option<String>) -> Option<&'a AgentSession> {
    let on_branch = sessions.iter().filter(|s| !pr.branch.is_empty() && branch_of(&s.directory).as_deref() == Some(pr.branch.as_str())).max_by_key(|s| s.created_at);
    on_branch.or_else(|| sessions.iter().filter(|s| s.ticket().is_some_and(|k| pr.ticket_keys.iter().any(|t| t.eq_ignore_ascii_case(k)))).max_by_key(|s| s.created_at))
}

/// An item's text is cut to this many characters in the message; the link has it whole.
const BODY_CHARS: usize = 6000;
/// A failing job's log: its last lines up to its last error.
const LOG_LINES: usize = 80;

/// `s` cut to `n` characters, with an ellipsis when cut.
fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(n.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// The message to the session: what happened, then what to do about each.
pub fn text(pr: &PullRequest, base: &str, events: &[Event], logs: &dyn Fn(&Job) -> Option<String>) -> String {
    let mut o = format!(
        "Junction is watching pull request #{} \"{}\" ({}), which this session works on, and woke you because of what changed on it on GitHub.\n",
        pr.number, pr.title, pr.url
    );
    for e in events {
        match e {
            Event::Ended(life) => {
                let how = if *life == Life::Merged { format!("was merged into `{base}`") } else { "was closed without merging".to_owned() };
                o.push_str(&format!(
                    "\n# The pull request {how}\n\nFinish anything you were asked to do once it {}. If there's nothing, say so in a line and stop. Junction stops watching it now.\n",
                    if *life == Life::Merged { "merged" } else { "closed" }
                ));
            }
            Event::Feedback(items) => {
                o.push_str(
                    "\n# New review feedback\n\nWork through it: make the changes that are warranted (suggesting commits as usual), and for anything you disagree with or can't do, say why. \
                     Don't reply on GitHub, resolve threads or push without the user's go-ahead. `gh` reads the whole thread when you need more context.\n",
                );
                let mut items: Vec<&Feedback> = items.iter().collect();
                items.sort_by(|a, b| (&a.at, &a.id).cmp(&(&b.at, &b.id)));
                for f in items {
                    o.push_str(&format!("\n## {} {} ({})\n{}\n", f.author, what(f), f.at, f.url));
                    if !f.body.is_empty() {
                        o.push_str(&format!("\n{}\n", clip(&f.body, BODY_CHARS)));
                        if f.body.chars().count() > BODY_CHARS {
                            o.push_str("\n(cut short: the link has it whole)\n");
                        }
                    }
                }
            }
            Event::Failing(failures) => {
                o.push_str(
                    "\n# Failing checks\n\nFind the cause and fix it, suggesting commits as usual. If this branch didn't cause it (a flaky test, an outage, a failure on the base too), \
                     say so instead of changing code. Don't push or re-run checks without the user's go-ahead.\n",
                );
                for f in failures {
                    o.push_str(&format!("\n## {}\n{}\n", f.name, f.url));
                    for j in &f.jobs {
                        o.push_str(&format!("\n### {}\n{}\n", j.name, j.url));
                        if let Some(log) = logs(j) {
                            o.push_str(&format!("\nThe end of its log:\n\n```text\n{log}\n```\n"));
                        }
                    }
                }
            }
            Event::Conflicts => o.push_str(&format!(
                "\n# Conflicts with `{base}`\n\nThe pull request no longer merges cleanly. Make sure this session's folder is on `{branch}`, run `git fetch`, rebase it onto `origin/{base}` \
                 and resolve the conflicts, keeping what both sides meant. Run the tests the conflicted files touch. The rebase rewrites commits that already exist, so don't suggest \
                 commits for it, and don't push: tell the user it's ready, and Junction's Push force-pushes it with a lease.\n",
                branch = pr.branch
            )),
        }
    }
    o
}

fn what(f: &Feedback) -> String {
    match f.kind {
        Kind::Comment => "commented".to_owned(),
        Kind::Review => match f.state.as_deref() {
            Some("APPROVED") => "approved".to_owned(),
            Some("CHANGES_REQUESTED") => "requested changes".to_owned(),
            _ => "reviewed".to_owned(),
        },
        Kind::Inline => match (&f.path, f.line) {
            (Some(p), Some(l)) => format!("commented on `{p}:{l}`"),
            (Some(p), None) => format!("commented on `{p}`"),
            _ => "commented on the code".to_owned(),
        },
    }
}

/// The chat's line for the message: "#9163: merged · 2 new from thomas, coderabbitai · CI
/// failing: Test · conflicts with master".
pub fn description(pr: &PullRequest, base: &str, events: &[Event]) -> String {
    let parts: Vec<String> = events
        .iter()
        .map(|e| match e {
            Event::Ended(Life::Merged) => format!("merged into {base}"),
            Event::Ended(_) => "closed".to_owned(),
            Event::Feedback(items) => {
                let mut who: Vec<&str> = Vec::new();
                for f in items {
                    if !who.contains(&f.author.as_str()) {
                        who.push(&f.author);
                    }
                }
                format!("{} new from {}", items.len(), who.join(", "))
            }
            Event::Failing(f) => format!("CI failing: {}", f.iter().map(|f| f.name.as_str()).collect::<Vec<_>>().join(", ")),
            Event::Conflicts => format!("conflicts with {base}"),
        })
        .collect();
    clip(&format!("From GitHub: #{} {}", pr.number, parts.join(" · ")), 90)
}

/// A job's log as `gh api` gives it, cut for the message: up to its last `##[error]` line, its
/// last `LOG_LINES` lines, without timestamps or colour codes.
pub fn log_tail(log: &str) -> String {
    let lines: Vec<&str> = log.lines().collect();
    let end = lines.iter().rposition(|l| l.contains("##[error]")).map_or(lines.len(), |i| i + 1);
    let start = end.saturating_sub(LOG_LINES);
    lines[start..end].iter().map(|l| strip_ansi(strip_timestamp(l))).collect::<Vec<_>>().join("\n")
}

/// A log line without the timestamp Actions puts first (`2026-12-18T10:00:00.1234567Z `).
fn strip_timestamp(l: &str) -> &str {
    let l = l.trim_start_matches('\u{feff}');
    match l.split_once(' ') {
        Some((ts, rest)) if ts.len() >= 20 && ts.ends_with('Z') && ts.as_bytes().get(10) == Some(&b'T') => rest,
        _ => l,
    }
}

/// `s` without ANSI escape sequences.
fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for c in chars.by_ref() {
                    if c.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// The synthetic message's body: it wakes the session, queued behind a running turn.
fn body(pr: &PullRequest, text: String, description: String, events: &[Event]) -> Value {
    let kinds: Vec<&str> = events
        .iter()
        .map(|e| match e {
            Event::Feedback(_) => "feedback",
            Event::Failing(_) => "ci",
            Event::Conflicts => "conflicts",
            Event::Ended(_) => "ended",
        })
        .collect();
    json!({
        "id": opencode_kit::client::message_id(),
        "text": text,
        "description": description,
        "metadata": { "source": "junction", "kind": "pr-watch", "pr": pr.id, "events": kinds },
        "resume": true,
        "delivery": "queue",
    })
}

/// Takes a round's read in: compares each pull request with its row, wakes sessions, and
/// records what was seen. Blocking (git, `gh` and OpenCode). `send` posts a synthetic message
/// to a session; `job_log` reads an Actions job's log. Returns the sessions woken, each with the
/// message's line (`description`).
pub fn deliver(store: &Store, read: &Read, on: &PrWatch, send: &dyn Fn(&str, Value) -> Result<(), String>, job_log: &dyn Fn(&str, u64) -> Result<String, String>) -> Vec<(String, String)> {
    let mut woken = Vec::new();
    if let Err(e) = deliver_inner(store, read, on, send, job_log, &mut woken) {
        crate::log::error(format_args!("PR watching: {e}"));
    }
    woken
}

fn deliver_inner(
    store: &Store,
    read: &Read,
    on: &PrWatch,
    send: &dyn Fn(&str, Value) -> Result<(), String>,
    job_log: &dyn Fn(&str, u64) -> Result<String, String>,
    woken: &mut Vec<(String, String)>,
) -> rusqlite::Result<()> {
    let rows = store.pr_watch_rows()?;
    // Not watched any more (or never): forget what they saw, so watching them again is a first look.
    for r in rows.iter().filter(|r| !read.targets.contains(&r.pr) && (r.looked || r.watch.is_none())) {
        store.pr_watch_unlook(&r.pr)?;
    }
    // Asked for, and GitHub had nothing (deleted, or out of reach now): the watch ends.
    for gone in read.targets.iter().filter(|t| !read.failed.contains(t) && !read.seen.iter().any(|s| &s.pr == *t)) {
        store.pr_watch_end(gone)?;
    }
    let sessions = store.agent_sessions()?;
    let branch_of = |dir: &str| crate::sources::git::branch(Path::new(dir)).ok().flatten();
    for now in &read.seen {
        let row = rows.iter().find(|r| r.pr == now.pr).cloned().unwrap_or_else(|| Row { pr: now.pr.clone(), ..Row::default() });
        let pr = read.prs.iter().find(|p| p.id == now.pr).cloned().or_else(|| row.data.clone());
        let Some(pr) = pr else {
            store.pr_watch_end(&now.pr)?;
            continue;
        };
        let seen_ids = store.pr_watch_seen(&now.pr)?;
        let step = step(&row, &seen_ids, now, on);
        let ending = step.events.iter().any(|e| matches!(e, Event::Ended(_)));
        let wake = if step.events.is_empty() || (row.paused(on) && !ending) {
            Wake::None
        } else {
            match session_for(&pr, &sessions, &branch_of) {
                None => Wake::Unrouted,
                Some(s) => {
                    let logs = |j: &Job| {
                        let id = j.id?;
                        job_log(&pr.repo, id).map_err(|e| crate::log::error(format_args!("reading {}'s job {id} log: {e}", pr.id))).ok().map(|l| log_tail(&l)).filter(|l| !l.trim().is_empty())
                    };
                    let text = text(&pr, &now.base, &step.events, &logs);
                    let description = description(&pr, &now.base, &step.events);
                    if let Err(e) = send(&s.id, body(&pr, text, description.clone(), &step.events)) {
                        // Found again next round.
                        crate::log::error(format_args!("waking {} for {}: {e}", s.id, pr.id));
                        continue;
                    }
                    woken.push((s.id.clone(), description.clone()));
                    Wake::Sent { session: s.id.clone(), counts: !ending, why: description }
                }
            }
        };
        if step.ended {
            store.pr_watch_end(&now.pr)?;
        } else {
            store.pr_watch_look(&pr, &step, &wake)?;
        }
    }
    Ok(())
}

/// How a look ended for the session.
#[derive(Debug, PartialEq)]
pub enum Wake {
    /// Nothing sent.
    None,
    /// Something to wake for, and no session to wake.
    Unrouted,
    /// Woken; `counts` toward pausing. `why` is the message's line (`description`).
    Sent { session: String, counts: bool, why: String },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::pr;

    fn node() -> Value {
        json!({
            "state": "OPEN", "baseRefName": "master", "headRefOid": "abc", "mergeable": "MERGEABLE",
            "comments": {"nodes": [
                {"id": "IC_1", "author": {"login": "thomas"}, "createdAt": "2026-12-14T11:20:00Z", "body": "Why not reuse the mapper?", "url": "https://github.com/x/y/pull/7#issuecomment-1"},
                {"id": "IC_2", "author": {"login": "Sam"}, "createdAt": "2026-12-14T11:21:00Z", "body": "Mine", "url": "u"},
            ]},
            "reviews": {"nodes": [
                {"id": "R_1", "author": {"login": "coderabbitai"}, "state": "COMMENTED", "submittedAt": "2026-12-14T11:00:00Z", "body": "**Actionable comments posted: 1**", "url": "r1"},
                {"id": "R_2", "author": {"login": "thomas"}, "state": "COMMENTED", "submittedAt": "2026-12-14T11:05:00Z", "body": "", "url": "r2"},
                {"id": "R_3", "author": {"login": "thomas"}, "state": "PENDING", "submittedAt": null, "body": "draft", "url": "r3"},
                {"id": "R_4", "author": {"login": "thomas"}, "state": "CHANGES_REQUESTED", "submittedAt": "2026-12-14T11:06:00Z", "body": "", "url": "r4"},
                {"id": "R_5", "author": {"login": "jamie"}, "state": "APPROVED", "submittedAt": "2026-12-14T11:07:00Z", "body": "", "url": "r5"},
            ]},
            "reviewThreads": {"nodes": [
                {"isResolved": false, "path": "src/a.ts", "line": null, "originalLine": 42, "comments": {"nodes": [
                    {"id": "RC_1", "author": {"login": "coderabbitai"}, "createdAt": "2026-12-14T11:00:00Z", "body": "Null check missing.", "url": "c1"},
                    {"id": "RC_2", "author": {"login": "sam"}, "createdAt": "2026-12-14T11:10:00Z", "body": "Done", "url": "c2"},
                ]}},
                {"isResolved": true, "path": "src/b.ts", "line": 3, "comments": {"nodes": [
                    {"id": "RC_3", "author": {"login": "thomas"}, "createdAt": "2026-12-14T11:00:00Z", "body": "Old", "url": "c3"},
                ]}},
            ]},
            "commits": {"nodes": [{"commit": {
                "status": {"contexts": [{"context": "vercel", "state": "ERROR", "targetUrl": "https://vercel/1"}, {"context": "ok", "state": "SUCCESS", "targetUrl": "x"}]},
                "checkSuites": {"nodes": [
                    {"status": "COMPLETED", "conclusion": "FAILURE", "app": {"slug": "github-actions"},
                        "workflowRun": {"createdAt": "2026-12-14T10:00:00Z", "url": "https://gh/run/1", "workflow": {"name": "Test"}},
                        "checkRuns": {"nodes": [{"name": "unit (api)", "detailsUrl": "https://gh/job/11", "databaseId": 11}]}},
                    {"status": "COMPLETED", "conclusion": "FAILURE", "app": {"slug": "github-actions"},
                        "workflowRun": {"createdAt": "2026-12-14T10:00:00Z", "url": "https://gh/run/2", "workflow": {"name": "Lint"}},
                        "checkRuns": {"nodes": [{"name": "eslint", "detailsUrl": "https://gh/job/21", "databaseId": 21}]}},
                    {"status": "COMPLETED", "conclusion": "SUCCESS", "app": {"slug": "github-actions"},
                        "workflowRun": {"createdAt": "2026-12-14T10:30:00Z", "url": "https://gh/run/3", "workflow": {"name": "Lint"}},
                        "checkRuns": {"nodes": []}},
                    {"status": "IN_PROGRESS", "conclusion": null, "app": {"slug": "github-actions"},
                        "workflowRun": {"createdAt": "2026-12-14T10:00:00Z", "url": "https://gh/run/4", "workflow": {"name": "E2E"}},
                        "checkRuns": {"nodes": [{"name": "shard 2", "detailsUrl": "https://gh/job/41", "databaseId": 41}]}},
                    {"status": "QUEUED", "conclusion": null, "app": {"slug": "codecov"}, "workflowRun": null, "checkRuns": {"nodes": []}},
                ]},
            }}]},
        })
    }

    #[test]
    fn parses_theirs_and_skips_mine_pending_empty_and_resolved() {
        let got = parse("x/y#7", &node(), "sam").feedback;
        let ids: Vec<&str> = got.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(ids, ["IC_1", "R_1", "R_4", "RC_1"]);
        let inline = &got[3];
        assert_eq!((inline.kind, inline.path.as_deref(), inline.line), (Kind::Inline, Some("src/a.ts"), Some(42)));
        assert_eq!(got[2].state.as_deref(), Some("CHANGES_REQUESTED"), "a verdict counts without words");
    }

    #[test]
    fn failures_are_each_workflows_newest_run_failing_jobs_while_running_and_failed_statuses() {
        let seen = parse("x/y#7", &node(), "sam");
        let names: Vec<&str> = seen.failures.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["Test", "E2E", "vercel"], "Lint's newer run passed; codecov never ran");
        assert_eq!(seen.failures[0].jobs, [Job { name: "unit (api)".into(), url: "https://gh/job/11".into(), id: Some(11) }]);
        assert_eq!(seen.failures[0].url, "https://gh/run/1");
        assert_eq!((seen.state, seen.conflicting, seen.head.as_str()), (Life::Open, Some(false), "abc"));
    }

    #[test]
    fn ci_and_coderabbits_summaries_and_acknowledgements_are_noise() {
        let c = |id: &str, login: &str, body: &str| json!({"id": id, "author": {"login": login}, "createdAt": "t", "body": body, "url": "u"});
        let n = json!({"comments": {"nodes": [
            c("1", "github-actions", "<!-- coverage-report -->\nCoverage 80%"),
            c("2", "coderabbitai", "<!-- coderabbit-ai-generated:v1 -->\n\n<!-- This is an auto-generated comment: summarize by coderabbit.ai -->\nWalkthrough"),
            c("3", "coderabbitai", "<!-- This is an auto-generated reply by CodeRabbit -->\n<details>\n<summary>Action performed</summary>\nReview finished.</details>"),
            c("4", "coderabbitai", "<!-- coderabbit-ai-generated:v1 -->\n\n<!-- This is an auto-generated reply by CodeRabbit -->\n@sam, I accept the decision."),
        ]}});
        let got = feedback(&n, "sam");
        assert_eq!(got.iter().map(|f| f.id.as_str()).collect::<Vec<_>>(), ["4"], "its chat replies stay");
        assert_eq!(got[0].body, "@sam, I accept the decision.", "markers stripped");
    }

    fn seen(head: &str, failing: &[&str], conflicting: Option<bool>, feedback: &[&str]) -> Seen {
        Seen {
            pr: "x/y#7".into(),
            state: Life::Open,
            base: "master".into(),
            head: head.into(),
            conflicting,
            failures: failing.iter().map(|n| Failure { name: (*n).into(), ..Failure::default() }).collect(),
            feedback: feedback.iter().map(|id| Feedback { id: (*id).into(), author: "thomas".into(), ..Feedback::default() }).collect(),
        }
    }

    /// Applies a step to a row, as the store does.
    fn after(row: &Row, s: &Step) -> (Row, HashSet<String>) {
        let r = Row { looked: true, head: s.head.clone(), ci_seen: s.ci_seen.clone(), conflicting: s.conflicting, ..row.clone() };
        (r, s.seen.iter().cloned().collect())
    }

    #[test]
    fn a_first_look_takes_the_baseline_then_only_whats_new_wakes() {
        let on = PrWatch::default();
        let row = Row { pr: "x/y#7".into(), ..Row::default() };
        let first = step(&row, &HashSet::new(), &seen("a", &["Test"], Some(true), &["c1"]), &on);
        assert!(first.events.is_empty(), "what was there before isn't news");
        let (row, ids) = after(&row, &first);
        assert!(row.conflicting);

        let next = step(&row, &ids, &seen("a", &["Test", "Lint"], Some(true), &["c1", "c2"]), &on);
        assert_eq!(next.events.len(), 2);
        assert!(matches!(&next.events[0], Event::Feedback(f) if f.len() == 1 && f[0].id == "c2"));
        assert!(matches!(&next.events[1], Event::Failing(f) if f.len() == 1 && f[0].name == "Lint"));
        let (row, ids) = after(&row, &next);

        // Still failing on the same head: nothing. Resolved, then conflicting again: a wake.
        assert!(step(&row, &ids, &seen("a", &["Test", "Lint"], Some(true), &["c1", "c2"]), &on).events.is_empty());
        let clean = step(&row, &ids, &seen("a", &["Test", "Lint"], Some(false), &["c1", "c2"]), &on);
        let (row, ids) = after(&row, &clean);
        let unknown = step(&row, &ids, &seen("a", &["Test", "Lint"], None, &["c1", "c2"]), &on);
        assert!(unknown.events.is_empty() && !unknown.conflicting, "GitHub still working it out keeps what was known");
        assert_eq!(step(&row, &ids, &seen("a", &["Test", "Lint"], Some(true), &["c1", "c2"]), &on).events, [Event::Conflicts]);

        // A new head: the same check failing on it is news.
        let pushed = step(&row, &ids, &seen("b", &["Test"], Some(false), &["c1", "c2"]), &on);
        assert!(matches!(&pushed.events[..], [Event::Failing(f)] if f[0].name == "Test"));
        assert_eq!(pushed.ci_seen, ["Test"]);
    }

    #[test]
    fn switched_off_kinds_are_consumed_without_waking_and_a_merge_always_wakes() {
        let on = PrWatch { feedback: false, ci: false, conflicts: false, ..PrWatch::default() };
        let row = Row { pr: "x/y#7".into(), looked: true, head: "a".into(), ..Row::default() };
        let s = step(&row, &HashSet::new(), &seen("a", &["Test"], Some(true), &["c1"]), &on);
        assert!(s.events.is_empty());
        assert_eq!((s.ci_seen.as_slice(), s.conflicting, s.seen.as_slice()), (&["Test".to_owned()][..], true, &["c1".to_owned()][..]));
        let merged = Seen { state: Life::Merged, ..seen("a", &[], Some(false), &[]) };
        let s = step(&row, &HashSet::new(), &merged, &on);
        assert_eq!((s.events.as_slice(), s.ended), (&[Event::Ended(Life::Merged)][..], true));
        // A first look at one already merged ends it quietly.
        let s = step(&Row::default(), &HashSet::new(), &merged, &on);
        assert!(s.events.is_empty() && s.ended);
    }

    #[test]
    fn targets_are_watched_open_ones_and_looked_ones_that_left() {
        let on = PrWatch::default();
        let mine = PullRequest { branch: "a".into(), ..pr(1, "LUM-1: a") };
        let theirs = PullRequest { mine: false, ..pr(2, "LUM-2: b") };
        let off = pr(3, "LUM-3: c");
        let rows = vec![
            Row { pr: off.id.clone(), watch: Some(false), ..Row::default() },
            Row { pr: "enroly/cas-shield#4".into(), looked: true, ..Row::default() },
            Row { pr: "enroly/cas-shield#5".into(), looked: false, ..Row::default() },
        ];
        let ids = |t: Vec<Target>| t.into_iter().map(|t| t.number).collect::<Vec<_>>();
        assert_eq!(ids(targets(&[mine.clone(), theirs.clone(), off.clone()], &rows, &on)), [1, 4]);
        let off_by_default = PrWatch { default_on: false, ..on };
        assert_eq!(ids(targets(&[mine, theirs, off], &rows, &off_by_default)), Vec::<u64>::new());
    }

    #[test]
    fn the_message_says_what_changed_and_what_to_do() {
        let p = PullRequest { branch: "lum-7".into(), ..pr(7, "LUM-7: copy") };
        let s = parse("x/y#7", &node(), "sam");
        let events = vec![Event::Feedback(s.feedback.clone()), Event::Failing(s.failures.clone()), Event::Conflicts];
        let logs = |j: &Job| (j.id == Some(11)).then(|| "FAIL src/a.test.ts".to_owned());
        let t = text(&p, "master", &events, &logs);
        let rabbit = t.find("## coderabbitai reviewed").unwrap();
        let verdict = t.find("## thomas requested changes").unwrap();
        let thomas = t.find("## thomas commented").unwrap();
        assert!(rabbit < verdict && verdict < thomas, "oldest first: {t}");
        assert!(t.contains("```text\nFAIL src/a.test.ts\n```"), "{t}");
        assert!(t.contains("rebase it onto `origin/master`") && t.contains("on `lum-7`"));
        assert_eq!(description(&p, "master", &events), "From GitHub: #7 4 new from thomas, coderabbitai · CI failing: Test, E2E, vercel · conflic…");
        let merged = text(&p, "master", &[Event::Ended(Life::Merged)], &|_| None);
        assert!(merged.contains("was merged into `master`") && merged.contains("once it merged"));
        assert_eq!(description(&p, "master", &[Event::Ended(Life::Closed)]), "From GitHub: #7 closed");
    }

    #[test]
    fn a_log_is_cut_at_its_last_error() {
        let mut log: Vec<String> = (0..200).map(|i| format!("2026-12-18T10:00:00.1234567Z line {i}")).collect();
        log.insert(150, "2026-12-18T10:00:00.1234567Z ##[error]Process completed with exit code 1.".into());
        log.insert(10, "\u{1b}[31mred\u{1b}[0m".into());
        let tail = log_tail(&log.join("\n"));
        let lines: Vec<&str> = tail.lines().collect();
        assert_eq!(lines.len(), LOG_LINES);
        assert_eq!(lines.last(), Some(&"##[error]Process completed with exit code 1."));
        assert_eq!(lines[0], "line 71");
        assert_eq!(strip_ansi("\u{1b}[31mred\u{1b}[0m"), "red");
    }

    #[test]
    fn goes_to_the_session_on_the_branch_else_the_tickets_newest() {
        let p = PullRequest { branch: "lum-7".into(), ticket_keys: vec!["LUM-7".into()], ..pr(7, "LUM-7: copy") };
        let s = |id: &str, ticket: &str, dir: &str, at: i64| AgentSession { id: id.into(), ticket_key: ticket.into(), directory: dir.into(), created_at: at, ..Default::default() };
        let sessions = vec![s("ses_old", "LUM-7", "/main", 1), s("ses_new", "LUM-7", "/main", 2), s("ses_wt", "", "/on", 0)];
        let branch = |dir: &str| (dir == "/on").then(|| "lum-7".to_owned());
        assert_eq!(session_for(&p, &sessions, &branch).map(|s| s.id.as_str()), Some("ses_wt"), "on the branch wins");
        let none = |_: &str| None;
        assert_eq!(session_for(&p, &sessions, &none).map(|s| s.id.as_str()), Some("ses_new"), "else the ticket's newest");
        let other = PullRequest { ticket_keys: vec!["LUM-9".into()], ..p };
        assert!(session_for(&other, &sessions, &none).is_none(), "never a guess");
    }
}
