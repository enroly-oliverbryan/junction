//! GitHub pull requests through the GraphQL API, as the account picked in setup. The token comes
//! from the `gh` CLI's keyring (`gh auth token --user ...`), so Junction stores no GitHub secret
//! itself.

use std::collections::BTreeMap;

use chrono::{Duration, Utc};
use serde_json::{Value, json};

use crate::model::{Ci, PullRequest, Review, ticket_keys};

/// How far back merged pull requests stay attached to their tickets (unreleased work).
const MERGED_DAYS: i64 = 14;

pub type Error = Box<dyn std::error::Error + Send + Sync>;

/// Pull request fields every search needs.
const FIELDS: &str = "number title url isDraft merged updatedAt headRefName mergeable reviewDecision
  author { login }
  repository { nameWithOwner }";

/// The rollup state alone, or with every check (to find CodeRabbit's). Checks are only asked for
/// on my open pull requests: on every search the query is heavy enough for GitHub to time out.
fn rollup(with_checks: bool) -> &'static str {
    if with_checks {
        "commits(last: 1) { nodes { commit { statusCheckRollup { state
          contexts(first: 100) { nodes { __typename
            ... on CheckRun { name conclusion }
            ... on StatusContext { context state } } } } } } }"
    } else {
        "commits(last: 1) { nodes { commit { statusCheckRollup { state } } } }"
    }
}

/// The searches, by alias. Which alias a pull request came back under says how I'm involved.
fn searches(today: chrono::NaiveDate) -> [(&'static str, String); 4] {
    let since = (today - Duration::days(MERGED_DAYS)).format("%Y-%m-%d");
    [
        ("mine", "is:pr is:open author:@me archived:false".into()),
        ("requested", "is:pr is:open user-review-requested:@me archived:false".into()),
        ("reviewed", "is:pr is:open reviewed-by:@me -author:@me archived:false".into()),
        ("merged", format!("is:pr is:merged author:@me merged:>={since} archived:false")),
    ]
}

/// The `gh` binary: PATH first, then Homebrew's, since a Finder-launched app has a bare PATH.
fn gh() -> &'static str {
    for candidate in ["/opt/homebrew/bin/gh", "/usr/local/bin/gh"] {
        if std::path::Path::new(candidate).exists() {
            return candidate;
        }
    }
    "gh"
}

/// What setup says when `gh` isn't installed.
pub const NO_GH: &str = "the GitHub CLI (gh) isn't installed";

fn run_gh(args: &[&str]) -> Result<std::process::Output, Error> {
    std::process::Command::new(gh()).args(args).output().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => NO_GH.into(),
        _ => e.into(),
    })
}

pub fn token(account: &str) -> Result<String, Error> {
    let out = run_gh(&["auth", "token", "--hostname", "github.com", "--user", account])?;
    if !out.status.success() {
        return Err(format!("gh auth token: {}", String::from_utf8_lossy(&out.stderr).trim()).into());
    }
    Ok(String::from_utf8(out.stdout)?.trim().to_string())
}

/// A github.com account `gh` is logged in to.
#[derive(Clone, Debug, PartialEq)]
pub struct Account {
    pub login: String,
    /// `gh`'s active account.
    pub active: bool,
}

/// The github.com accounts `gh` is logged in to, active first.
pub fn accounts() -> Result<Vec<Account>, Error> {
    let out = run_gh(&["auth", "status", "--hostname", "github.com", "--json", "hosts"])?;
    if !out.status.success() {
        return Err(format!("gh auth status: {}", String::from_utf8_lossy(&out.stderr).trim()).into());
    }
    Ok(parse_accounts(&serde_json::from_slice(&out.stdout)?))
}

pub fn parse_accounts(v: &Value) -> Vec<Account> {
    let mut out: Vec<Account> = v["hosts"]["github.com"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|a| a["state"] == "success")
        .filter_map(|a| Some(Account { login: a["login"].as_str()?.to_string(), active: a["active"].as_bool() == Some(true) }))
        .collect();
    out.sort_by_key(|a| !a.active);
    out
}

pub struct GitHub {
    http: reqwest::Client,
    token: String,
    account: String,
    /// The Jira project key, to find ticket keys in titles and branches.
    project: String,
}

impl GitHub {
    pub fn new(account: &str, project: &str) -> Result<GitHub, Error> {
        Ok(GitHub { http: reqwest::Client::new(), token: token(account)?, account: account.into(), project: project.into() })
    }

    /// Whether this client was made for these settings.
    pub fn is_for(&self, account: &str, project: &str) -> bool {
        self.account == account && self.project == project
    }

    pub async fn pull_requests(&self) -> Result<Vec<PullRequest>, Error> {
        let searches = searches(Utc::now().date_naive());
        let [a, b, c, d] = searches.each_ref().map(|(alias, q)| self.search(alias, q));
        let (a, b, c, d) = tokio::try_join!(a, b, c, d)?;
        let mut data = serde_json::Map::new();
        for (alias, v) in [a, b, c, d] {
            data.insert(alias.to_string(), v);
        }
        Ok(parse(&Value::Object(data), &self.account, &self.project))
    }

    /// One search, as `{ "nodes": [...] }`.
    async fn search(&self, alias: &'static str, q: &str) -> Result<(&'static str, Value), Error> {
        let query = format!(
            "query {{ s: search(query: {}, type: ISSUE, first: 50) {{ nodes {{ ... on PullRequest {{ {FIELDS} {} }} }} }} }}",
            json!(q),
            rollup(alias == "mine"),
        );
        let res = self
            .http
            .post("https://api.github.com/graphql")
            .bearer_auth(&self.token)
            .header("user-agent", "junction")
            .json(&json!({ "query": query }))
            .send()
            .await?;
        let status = res.status();
        let body = res.text().await?;
        let v: Value = serde_json::from_str(&body).map_err(|_| format!("HTTP {status} ({alias} search)"))?;
        if !status.is_success() {
            return Err(format!("HTTP {status}: {}", v["message"].as_str().unwrap_or("")).into());
        }
        if let Some(errs) = v["errors"].as_array().filter(|e| !e.is_empty()) {
            return Err(errs[0]["message"].as_str().unwrap_or("query failed").to_string().into());
        }
        Ok((alias, v["data"]["s"].clone()))
    }
}

/// Every search's pull requests, merged by id.
pub fn parse(data: &Value, account: &str, project: &str) -> Vec<PullRequest> {
    let mut by_id: BTreeMap<String, PullRequest> = BTreeMap::new();
    for alias in ["mine", "requested", "reviewed", "merged"] {
        for node in data[alias]["nodes"].as_array().into_iter().flatten() {
            let Some(mut pr) = parse_pr(node, account, project) else { continue };
            pr.review_requested = alias == "requested";
            by_id
                .entry(pr.id.clone())
                .and_modify(|seen| seen.review_requested |= pr.review_requested)
                .or_insert(pr);
        }
    }
    by_id.into_values().collect()
}

fn parse_pr(n: &Value, account: &str, project: &str) -> Option<PullRequest> {
    let repo = n["repository"]["nameWithOwner"].as_str()?.to_string();
    let number = n["number"].as_u64()?;
    let title = n["title"].as_str().unwrap_or_default().to_string();
    let branch = n["headRefName"].as_str().unwrap_or_default().to_string();
    let author = n["author"]["login"].as_str().unwrap_or_default().to_string();
    let rollup = &n["commits"]["nodes"][0]["commit"]["statusCheckRollup"];
    let ci = match rollup["state"].as_str() {
        Some("SUCCESS") => Ci::Passing,
        Some("FAILURE" | "ERROR") => Ci::Failing,
        Some("PENDING" | "EXPECTED") => Ci::Pending,
        _ => Ci::None,
    };
    let coderabbit = rollup["contexts"]["nodes"].as_array().into_iter().flatten().find_map(|c| {
        let name = c["name"].as_str().or(c["context"].as_str())?;
        name.to_ascii_lowercase().contains("coderabbit").then(|| c["conclusion"].as_str().or(c["state"].as_str()).unwrap_or("PENDING").to_string())
    });
    let review = match n["reviewDecision"].as_str() {
        Some("APPROVED") => Review::Approved,
        Some("CHANGES_REQUESTED") => Review::ChangesRequested,
        Some("REVIEW_REQUIRED") => Review::Required,
        _ => Review::None,
    };
    let mut keys = ticket_keys(&title, project);
    for k in ticket_keys(&branch, project) {
        if !keys.contains(&k) {
            keys.push(k);
        }
    }
    Some(PullRequest {
        id: format!("{repo}#{number}"),
        url: n["url"].as_str().unwrap_or_default().to_string(),
        mine: author.eq_ignore_ascii_case(account),
        draft: n["isDraft"].as_bool().unwrap_or(false),
        merged: n["merged"].as_bool().unwrap_or(false),
        conflicts: n["mergeable"].as_str() == Some("CONFLICTING"),
        updated: n["updatedAt"].as_str().unwrap_or_default().to_string(),
        review_requested: false,
        ticket_keys: keys,
        review,
        ci,
        coderabbit,
        repo,
        number,
        title,
        branch,
        author,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(number: u64, title: &str, author: &str, rollup: &str) -> Value {
        json!({
            "number": number, "title": title, "url": format!("https://github.com/enroly/cas-shield/pull/{number}"),
            "isDraft": false, "merged": false, "updatedAt": "2026-11-27T10:00:00Z", "headRefName": "feature/enroly-6781-x",
            "mergeable": "CONFLICTING", "reviewDecision": "CHANGES_REQUESTED", "author": {"login": author},
            "repository": {"nameWithOwner": "enroly/cas-shield"},
            "commits": {"nodes": [{"commit": {"statusCheckRollup": {"state": rollup, "contexts": {"nodes": [
                {"__typename": "CheckRun", "name": "cas / build", "conclusion": "SUCCESS"},
                {"__typename": "CheckRun", "name": "CodeRabbit", "conclusion": "NEUTRAL"}
            ]}}}}]}
        })
    }

    #[test]
    fn parses_and_merges_searches() {
        let data = json!({
            "mine": {"nodes": [node(1, "ENROLY-6248: cadence", "enroly-oliverbryan", "FAILURE")]},
            "requested": {"nodes": [node(2, "Someone's change", "jamie", "SUCCESS")]},
            "reviewed": {"nodes": [node(2, "Someone's change", "jamie", "SUCCESS")]},
            "merged": {"nodes": []},
        });
        let prs = parse(&data, "enroly-oliverbryan", "ENROLY");
        assert_eq!(prs.len(), 2);
        let mine = &prs[0];
        assert_eq!(mine.id, "enroly/cas-shield#1");
        assert!(mine.mine && mine.conflicts);
        assert_eq!(mine.ci, Ci::Failing);
        assert_eq!(mine.review, Review::ChangesRequested);
        assert_eq!(mine.coderabbit.as_deref(), Some("NEUTRAL"));
        assert_eq!(mine.ticket_keys, ["ENROLY-6248", "ENROLY-6781"]);
        let theirs = &prs[1];
        assert!(!theirs.mine);
        assert!(theirs.review_requested, "requested survives being seen again under reviewed");
    }

    /// Hits the real API: `cargo test live_github -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_github() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let account = accounts().unwrap().into_iter().next().expect("a gh account").login;
        let prs = rt.block_on(async { GitHub::new(&account, "ENROLY").unwrap().pull_requests().await.unwrap() });
        for p in &prs {
            println!(
                "{} mine={} merged={} draft={} ci={:?} review={:?} conflicts={} requested={} cr={:?} keys={:?} needs={:?}",
                p.id, p.mine, p.merged, p.draft, p.ci, p.review, p.conflicts, p.review_requested, p.coderabbit, p.ticket_keys,
                crate::model::needs_me(p)
            );
        }
        assert!(!prs.is_empty());
    }

    #[test]
    fn parses_gh_accounts_active_first() {
        let v = json!({"hosts": {"github.com": [
            {"state": "success", "active": false, "login": "personal"},
            {"state": "error", "active": false, "login": "expired"},
            {"state": "success", "active": true, "login": "work"}
        ], "ghe.example.com": [{"state": "success", "active": true, "login": "elsewhere"}]}});
        let logins: Vec<_> = parse_accounts(&v).into_iter().map(|a| (a.login, a.active)).collect();
        assert_eq!(logins, [("work".to_string(), true), ("personal".to_string(), false)]);
        assert!(parse_accounts(&json!({})).is_empty());
    }

    #[test]
    fn merged_search_window() {
        let today = chrono::NaiveDate::from_ymd_opt(2026, 11, 27).unwrap();
        assert!(searches(today)[3].1.contains("merged:>=2026-11-13"));
    }
}
