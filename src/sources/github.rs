//! GitHub pull requests through the GraphQL API, as the work account. The token comes from the
//! `gh` CLI's keyring (`gh auth token --user ...`), so Junction stores no GitHub secret itself.

use std::collections::BTreeMap;

use chrono::{Duration, Utc};
use serde_json::{Value, json};

use crate::model::{Ci, PullRequest, Review, ticket_keys};

pub const ACCOUNT: &str = "enroly-oliverbryan";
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

pub fn token() -> Result<String, Error> {
    let out = std::process::Command::new(gh()).args(["auth", "token", "--hostname", "github.com", "--user", ACCOUNT]).output()?;
    if !out.status.success() {
        return Err(format!("gh auth token: {}", String::from_utf8_lossy(&out.stderr).trim()).into());
    }
    Ok(String::from_utf8(out.stdout)?.trim().to_string())
}

pub struct GitHub {
    http: reqwest::Client,
    token: String,
}

impl GitHub {
    pub fn new() -> Result<GitHub, Error> {
        Ok(GitHub { http: reqwest::Client::new(), token: token()? })
    }

    pub async fn pull_requests(&self) -> Result<Vec<PullRequest>, Error> {
        let searches = searches(Utc::now().date_naive());
        let [a, b, c, d] = searches.each_ref().map(|(alias, q)| self.search(alias, q));
        let (a, b, c, d) = tokio::try_join!(a, b, c, d)?;
        let mut data = serde_json::Map::new();
        for (alias, v) in [a, b, c, d] {
            data.insert(alias.to_string(), v);
        }
        Ok(parse(&Value::Object(data)))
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
pub fn parse(data: &Value) -> Vec<PullRequest> {
    let mut by_id: BTreeMap<String, PullRequest> = BTreeMap::new();
    for alias in ["mine", "requested", "reviewed", "merged"] {
        for node in data[alias]["nodes"].as_array().into_iter().flatten() {
            let Some(mut pr) = parse_pr(node) else { continue };
            pr.review_requested = alias == "requested";
            by_id
                .entry(pr.id.clone())
                .and_modify(|seen| seen.review_requested |= pr.review_requested)
                .or_insert(pr);
        }
    }
    by_id.into_values().collect()
}

fn parse_pr(n: &Value) -> Option<PullRequest> {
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
    let mut keys = ticket_keys(&title);
    for k in ticket_keys(&branch) {
        if !keys.contains(&k) {
            keys.push(k);
        }
    }
    Some(PullRequest {
        id: format!("{repo}#{number}"),
        url: n["url"].as_str().unwrap_or_default().to_string(),
        mine: author.eq_ignore_ascii_case(ACCOUNT),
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
        let prs = parse(&data);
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
        let prs = rt.block_on(async { GitHub::new().unwrap().pull_requests().await.unwrap() });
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
    fn merged_search_window() {
        let today = chrono::NaiveDate::from_ymd_opt(2026, 11, 27).unwrap();
        assert!(searches(today)[3].1.contains("merged:>=2026-11-13"));
    }
}
