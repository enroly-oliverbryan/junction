//! Review feedback on my open pull requests, sent to the session working on each: comments,
//! reviews and inline review comments from anyone but me (CodeRabbit included). Each sync round
//! with the master on, GitHub's newest items are fetched (`GitHub::feedback`) and recorded in the
//! store (`Store::record_feedback`; a pull request seen for the first time marks what it has as
//! old, so nothing from before floods in); the new ones go to the session as one synthetic
//! message per pull request that wakes it, queued behind a running turn (`deliver`), and the
//! master hears what went where in its digest (`PrChange::Feedback`). A send that fails stays new
//! for the next round. Junction never starts a session for it.

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::signals::{Change, PrChange, What};
use crate::model::{AgentSession, PullRequest};
use crate::store::Store;

/// A round's read of feedback on my open pull requests (`GitHub::feedback`).
#[derive(Debug, Default)]
pub struct Read {
    /// The pull requests read in full.
    pub watched: Vec<String>,
    /// Those whose query failed: neither read nor gone, so what's known of them is kept.
    pub failed: Vec<String>,
    /// The watched ones' feedback.
    pub items: Vec<Feedback>,
}

/// One item of feedback on a pull request.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Feedback {
    /// GitHub's node id.
    pub id: String,
    /// The pull request's id (`repo#number`, `PullRequest::id`).
    pub pr: String,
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

/// Per pull request, the GraphQL fields `GitHub::feedback` asks for.
pub const FIELDS: &str = "comments(last: 30) { nodes { id author { login } createdAt body url } }
  reviews(last: 30) { nodes { id author { login } state submittedAt body url } }
  reviewThreads(last: 60) { nodes { isResolved path line originalLine
    comments(last: 20) { nodes { id author { login } createdAt body url } } } }";

/// The feedback in a pull request node (`FIELDS`), but mine (`account`), pending reviews, a
/// review with no words unless it requests changes (a bare approval asks nothing; a bare
/// comment only holds inline comments, listed on their own), resolved threads and noise.
pub fn parse(pr: &str, n: &Value, account: &str) -> Vec<Feedback> {
    let nodes = |v: &Value| v["nodes"].as_array().cloned().unwrap_or_default();
    let author = |v: &Value| v["author"]["login"].as_str().unwrap_or("ghost").to_owned();
    let theirs = |v: &Value| !author(v).eq_ignore_ascii_case(account);
    let item = |v: &Value, kind: Kind, at: &str| Feedback {
        id: v["id"].as_str().unwrap_or_default().to_owned(),
        pr: pr.to_owned(),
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

/// Comments that aren't review: CI's own (`github-actions`, whose failures reach the master on
/// their own), CodeRabbit's walkthrough summary and its acknowledgements of `@coderabbitai`
/// commands. Its reviews, inline comments and chat replies stay.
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

/// Where a pull request's feedback goes: among the recorded sessions (not the master's), one
/// whose folder is on the pull request's branch, else one under one of its tickets; the newest
/// of either. `branch_of` reads a folder's branch.
pub fn session_for<'a>(pr: &PullRequest, sessions: &'a [AgentSession], branch_of: &dyn Fn(&str) -> Option<String>) -> Option<&'a AgentSession> {
    let ours = || sessions.iter().filter(|s| !s.is_master());
    let newest = |it: Box<dyn Iterator<Item = &'a AgentSession> + '_>| it.max_by_key(|s| s.created_at);
    let on_branch = newest(Box::new(ours().filter(|s| !pr.branch.is_empty() && branch_of(&s.directory).as_deref() == Some(pr.branch.as_str()))));
    on_branch.or_else(|| newest(Box::new(ours().filter(|s| s.ticket().is_some_and(|k| pr.ticket_keys.iter().any(|t| t.eq_ignore_ascii_case(k)))))))
}

/// An item's text is cut to this many characters in the message; the link has it whole.
const BODY_CHARS: usize = 6000;

/// The message to the session: who said what, where, oldest first.
pub fn text(pr: &PullRequest, items: &[Feedback]) -> String {
    let mut o = format!(
        "New feedback on pull request #{} \"{}\" ({}), which this session works on. Junction sends you each new comment and review on it from GitHub.\n\n\
         Work through it: make the changes that are warranted (suggesting commits as usual), and for anything you disagree with or can't do, say why. \
         Don't reply on GitHub, resolve threads or push without the user's go-ahead. `gh` reads the whole thread when you need more context.\n",
        pr.number, pr.title, pr.url
    );
    let mut items: Vec<&Feedback> = items.iter().collect();
    items.sort_by(|a, b| (&a.at, &a.id).cmp(&(&b.at, &b.id)));
    for f in items {
        let what = match f.kind {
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
        };
        o.push_str(&format!("\n## {} {what} ({})\n{}\n", f.author, f.at, f.url));
        if !f.body.is_empty() {
            o.push_str(&format!("\n{}\n", super::digest::clip(&f.body, BODY_CHARS)));
            if f.body.chars().count() > BODY_CHARS {
                o.push_str("\n(cut short: the link has it whole)\n");
            }
        }
    }
    o
}

/// The authors of `items`, each once, in the order they first come.
fn authors(items: &[Feedback]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for f in items {
        if !out.contains(&f.author) {
            out.push(f.author.clone());
        }
    }
    out
}

/// The chat's line for the message: "From GitHub: 3 new on #9163 (thomas, coderabbitai)".
pub fn description(pr: &PullRequest, items: &[Feedback]) -> String {
    let who = authors(items).join(", ");
    super::digest::clip(&format!("From GitHub: {} new on #{} ({who})", items.len(), pr.number), 90)
}

/// The synthetic message's body: it wakes the session, queued behind a running turn.
fn body(id: &str, pr: &PullRequest, items: &[Feedback]) -> Value {
    json!({
        "id": id,
        "text": text(pr, items),
        "description": description(pr, items),
        "metadata": { "source": "junction", "kind": "pr-feedback", "pr": pr.id },
        "resume": true,
        "delivery": "queue",
    })
}

/// Sends the store's new feedback to the sessions working on its pull requests. Blocking. What
/// went where, as changes for the master's digest; a pull request whose send failed says
/// nothing and its feedback stays new for the next round.
pub fn deliver(store: &Store, server: &opencode_kit::client::Server) -> Vec<Change> {
    let read = || -> rusqlite::Result<_> { Ok((store.new_feedback()?, store.prs()?, store.agent_sessions()?)) };
    let (items, prs, sessions) = match read() {
        Ok(r) => r,
        Err(e) => {
            crate::log::error(format_args!("reading PR feedback to send: {e}"));
            return Vec::new();
        }
    };
    let branch_of = |dir: &str| crate::sources::git::branch(Path::new(dir)).ok().flatten();
    let mut out = Vec::new();
    let mut ids: Vec<&str> = items.iter().map(|f| f.pr.as_str()).collect();
    ids.sort_unstable();
    ids.dedup();
    for pr_id in ids {
        let group: Vec<Feedback> = items.iter().filter(|f| f.pr == pr_id).cloned().collect();
        let keys: Vec<&str> = group.iter().map(|f| f.id.as_str()).collect();
        let Some(pr) = prs.iter().find(|p| p.id == pr_id) else {
            // Gone from the board (merged or closed since): nothing to work on.
            settle(store, &keys, "dropped", None);
            continue;
        };
        let to = match session_for(pr, &sessions, &branch_of) {
            None => {
                settle(store, &keys, "unrouted", None);
                None
            }
            Some(s) => {
                let sent = server.write("POST", &format!("/api/session/{}/synthetic", s.id), Some(body(&opencode_kit::client::message_id(), pr, &group)));
                if let Err(e) = sent {
                    crate::log::error(format_args!("sending {pr_id}'s feedback to {}: {e}", s.id));
                    continue;
                }
                settle(store, &keys, "delivered", Some(&s.id));
                Some(format!("session {} \"{}\"", s.id, s.title))
            }
        };
        out.push(Change {
            tickets: pr.ticket_keys.clone(),
            what: What::Pr { id: pr.id.clone(), title: pr.title.clone(), url: pr.url.clone(), change: PrChange::Feedback { count: group.len(), authors: authors(&group), to } },
        });
    }
    out
}

fn settle(store: &Store, ids: &[&str], state: &str, session: Option<&str>) {
    if let Err(e) = store.settle_feedback(ids, state, session) {
        crate::log::error(format_args!("recording PR feedback as {state}: {e}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Role, pr};

    fn node() -> Value {
        json!({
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
        })
    }

    #[test]
    fn parses_theirs_and_skips_mine_pending_empty_and_resolved() {
        let got = parse("x/y#7", &node(), "sam");
        let ids: Vec<&str> = got.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(ids, ["IC_1", "R_1", "R_4", "RC_1"]);
        let inline = &got[3];
        assert_eq!((inline.kind, inline.path.as_deref(), inline.line), (Kind::Inline, Some("src/a.ts"), Some(42)));
        assert_eq!(got[2].state.as_deref(), Some("CHANGES_REQUESTED"), "a verdict counts without words");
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
        let got = parse("x/y#7", &n, "sam");
        assert_eq!(got.iter().map(|f| f.id.as_str()).collect::<Vec<_>>(), ["4"], "its chat replies stay");
        assert_eq!(got[0].body, "@sam, I accept the decision.", "markers stripped");
    }

    #[test]
    fn the_message_lists_each_item_oldest_first() {
        let p = PullRequest { branch: "lum-7".into(), ..pr(7, "LUM-7: copy") };
        let items = parse(&p.id, &node(), "sam");
        let t = text(&p, &items);
        let rabbit = t.find("## coderabbitai reviewed").unwrap();
        let inline = t.find("## coderabbitai commented on `src/a.ts:42`").unwrap();
        let thomas = t.find("## thomas commented").unwrap();
        let verdict = t.find("## thomas requested changes").unwrap();
        assert!(rabbit < verdict && inline < verdict && verdict < thomas, "11:00, 11:00, 11:06, 11:20: {t}");
        assert!(t.contains("Null check missing.") && t.contains("Don't reply on GitHub"));
        assert_eq!(description(&p, &items), "From GitHub: 4 new on #7 (thomas, coderabbitai)");
        let long = Feedback { body: "x".repeat(BODY_CHARS + 10), ..items[0].clone() };
        assert!(text(&p, &[long]).contains("cut short"));
    }

    #[test]
    fn goes_to_the_session_on_the_branch_else_the_tickets_newest() {
        let p = PullRequest { branch: "lum-7".into(), ticket_keys: vec!["LUM-7".into()], ..pr(7, "LUM-7: copy") };
        let s = |id: &str, ticket: &str, dir: &str, at: i64| AgentSession { id: id.into(), ticket_key: ticket.into(), directory: dir.into(), created_at: at, ..Default::default() };
        let master = AgentSession { role: Role::Master, ..s("ses_m", "", "/on", 9) };
        let sessions = vec![s("ses_old", "LUM-7", "/main", 1), s("ses_new", "LUM-7", "/main", 2), s("ses_wt", "", "/on", 0), master];
        let branch = |dir: &str| (dir == "/on").then(|| "lum-7".to_owned());
        assert_eq!(session_for(&p, &sessions, &branch).map(|s| s.id.as_str()), Some("ses_wt"), "on the branch wins");
        let none = |_: &str| None;
        assert_eq!(session_for(&p, &sessions, &none).map(|s| s.id.as_str()), Some("ses_new"), "else the ticket's newest");
        let other = PullRequest { ticket_keys: vec!["LUM-9".into()], ..p };
        assert!(session_for(&other, &sessions, &none).is_none(), "never the master, never a guess");
    }
}
