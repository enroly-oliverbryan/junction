//! GitHub pull requests through the GraphQL API, as the account picked in setup. The token comes
//! from the `gh` CLI's keyring (`gh auth token --user ...`), so Junction stores no GitHub secret
//! itself.

use std::collections::{BTreeMap, HashMap};
use std::time::Instant;

use chrono::{Duration, Utc};
use serde_json::{Value, json};

use crate::model::{Ci, PullRequest, Review, ticket_keys};

/// How far back merged pull requests stay attached to their tickets (unreleased work).
const MERGED_DAYS: i64 = 14;

pub type Error = Box<dyn std::error::Error + Send + Sync>;

/// Pull request fields every search needs.
const FIELDS: &str = "number title body url isDraft merged updatedAt headRefName headRefOid baseRefName mergeable reviewDecision
  latestOpinionatedReviews(first: 30) { nodes { state } }
  author { login }
  repository { nameWithOwner defaultBranchRef { name } }";

/// The rollup state alone, or with the check suites and commit statuses behind it (to find
/// CodeRabbit's, and to work out CI without superseded or cancelled runs). Suites, one per workflow
/// run or app, stay few where a matrix makes hundreds of check runs. They're only asked for on my
/// open pull requests: on every search the query is heavy enough for GitHub to time out.
fn rollup(with_checks: bool) -> &'static str {
    if with_checks {
        "commits(last: 1) { nodes { commit { statusCheckRollup { state }
          status { contexts { context state } }
          checkSuites(first: 50) { totalCount nodes { status conclusion app { slug }
            checkRuns(first: 0) { totalCount } workflowRun { createdAt workflow { name } } } } } } }"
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

/// Whether search `alias` finds `pr`, by what it says of itself.
fn found_by(alias: &str, pr: &PullRequest) -> bool {
    match alias {
        "mine" => pr.mine && !pr.merged,
        "requested" => pr.review_requested,
        "reviewed" => !pr.mine && !pr.merged,
        // Only mine are searched for merged.
        "merged" => pr.merged,
        _ => false,
    }
}

/// Adds to `prs` what the `failed` searches found last time (`last`): the ones not fetched, and
/// a review request on one that was (its search the one that says so).
fn keep_found_last(prs: &mut Vec<PullRequest>, last: &[PullRequest], failed: &[&str]) {
    for pr in last.iter().filter(|p| failed.iter().any(|a| found_by(a, p))) {
        match prs.iter_mut().find(|p| p.id == pr.id) {
            Some(fetched) => fetched.review_requested |= failed.contains(&"requested") && pr.review_requested,
            None => prs.push(pr.clone()),
        }
    }
    prs.sort_by(|a, b| a.id.cmp(&b.id));
}

/// What setup says when `gh` isn't installed.
pub const NO_GH: &str = "the GitHub CLI (gh) isn't installed";

/// `gh args`, found on the login shell's PATH, then Homebrew's (a Finder-launched app has a
/// bare PATH), and run with that shell's environment.
fn run_gh(args: &[&str]) -> Result<std::process::Output, Error> {
    let path = super::shell_env::path();
    let gh = super::shell_env::find_cli("gh", path.as_deref(), &[]).ok_or(NO_GH)?;
    super::shell_env::command(&gh).args(args).output().map_err(Into::into)
}

/// `gh args` in `dir` as `account`, `stdin` written to it, never prompting: its output, or what
/// it said. Blocking.
fn gh_in(dir: &std::path::Path, account: &str, args: &[&str], stdin: Option<&str>) -> Result<String, String> {
    use std::io::Write;
    use std::process::Stdio;
    let token = token(account).map_err(|e| e.to_string())?;
    let path = super::shell_env::path();
    let gh = super::shell_env::find_cli("gh", path.as_deref(), &[]).ok_or(NO_GH)?;
    let mut cmd = super::shell_env::command(&gh);
    cmd.current_dir(dir).args(args).env("GH_TOKEN", token).env("GH_PROMPT_DISABLED", "1").env("NO_COLOR", "1");
    cmd.stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("running gh: {e}"))?;
    if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
        pipe.write_all(text.as_bytes()).map_err(|e| format!("writing to gh: {e}"))?;
    }
    let out = child.wait_with_output().map_err(|e| format!("running gh: {e}"))?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned());
    }
    let said = [&out.stderr, &out.stdout].map(|b| String::from_utf8_lossy(b).trim().to_owned());
    let said = said.into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n");
    Err(if said.is_empty() { format!("gh exited with {}", out.status) } else { said })
}

/// A pull request to open from `head`, or the open one `number` to update, in `dir`'s
/// repository as `account`. An empty `base` is the repository's default branch, or, updating,
/// leaves its base alone: `gh pr edit` sends no base then, which GitHub needs for a pull request
/// in a stack (it refuses any base for one, even the one it has). Blocking. Returns its URL.
pub struct PrRequest<'a> {
    pub account: &'a str,
    pub head: &'a str,
    pub title: &'a str,
    pub body: &'a str,
    pub base: &'a str,
    pub number: Option<u64>,
}

/// `gh`'s arguments for `r`: `pr create`, or `pr edit` on its number. The body goes on stdin.
fn pr_args(r: &PrRequest) -> Vec<String> {
    let mut args: Vec<String> = match r.number {
        Some(n) => vec!["pr".into(), "edit".into(), n.to_string()],
        None => vec!["pr".into(), "create".into(), "--head".into(), r.head.into()],
    };
    args.extend(["--title".into(), r.title.trim().into(), "--body-file".into(), "-".into()]);
    if !r.base.trim().is_empty() {
        args.extend(["--base".into(), r.base.trim().into()]);
    }
    args
}

pub fn open_pr(dir: &std::path::Path, r: &PrRequest) -> Result<String, String> {
    let args = pr_args(r);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = gh_in(dir, r.account, &args, Some(r.body))?;
    match r.number {
        // `pr create` prints the new one's URL last.
        None => out.lines().rev().map(str::trim).find(|l| l.starts_with("https://")).map(str::to_owned).ok_or_else(|| format!("gh didn't say where it opened it: {out}")),
        Some(n) => gh_in(dir, r.account, &["pr", "view", &n.to_string(), "--json", "url", "--jq", ".url"], None),
    }
}

/// An Actions job's whole log (plain text, a timestamp on each line), as `account`. Blocking.
pub fn job_log(account: &str, repo: &str, job: u64) -> Result<String, String> {
    gh_in(&std::env::temp_dir(), account, &["api", &format!("repos/{repo}/actions/jobs/{job}/logs")], None)
}

/// An open pull request as it is, read before updating it: its own head (what's pushed), the
/// base it has (sent again only when it changes), and its title and description (what the
/// update's diff is against).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PrRefs {
    pub head: String,
    pub base: String,
    pub title: String,
    pub body: String,
}

/// Pull request `number`'s branches, title and description in `dir`'s repository, as `account`.
/// Errors for one that isn't open. Blocking.
pub fn pr_refs(dir: &std::path::Path, account: &str, number: u64) -> Result<PrRefs, String> {
    let out = gh_in(dir, account, &["pr", "view", &number.to_string(), "--json", "headRefName,baseRefName,state,title,body"], None)?;
    let v: Value = serde_json::from_str(&out).map_err(|e| format!("reading #{number}: {e}"))?;
    parse_refs(number, &v)
}

fn parse_refs(number: u64, v: &Value) -> Result<PrRefs, String> {
    match v["state"].as_str() {
        Some("OPEN") => {}
        Some(state) => return Err(format!("#{number} is {}, not open.", state.to_lowercase())),
        None => return Err(format!("GitHub didn't say whether #{number} is open.")),
    }
    let field = |k: &str| v[k].as_str().map(str::to_owned).filter(|s| !s.is_empty()).ok_or_else(|| format!("GitHub didn't give #{number}'s {k}."));
    let free = |k: &str| v[k].as_str().unwrap_or_default().to_owned();
    Ok(PrRefs { head: field("headRefName")?, base: field("baseRefName")?, title: free("title"), body: free("body") })
}

/// Whether `gh` said GitHub refused a base change because the pull request is in a stack.
pub fn refused_for_stack(said: &str) -> bool {
    said.to_lowercase().contains("part of a stack")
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
    /// Required approvals by (repo, branch), as read and when: branch rules change rarely, and
    /// reading them each sync cost a REST call per branch.
    rules: std::sync::Mutex<HashMap<(String, String), (u32, Instant)>>,
}

/// How long a branch's rules are read from `GitHub::rules`.
const RULES_FOR: std::time::Duration = std::time::Duration::from_secs(60 * 60);
/// Pull requests a search reads at most.
const MAX_NODES: usize = 250;
/// A search's page size: GitHub's GraphQL gives up at about 10 s with a 502, and 50 of my open
/// pull requests with their check suites took 5 to 10 s. Halved on each 502 or 504, down to
/// `MIN_PAGE`, where the search fails.
fn page_size(alias: &str) -> usize {
    if alias == "mine" { 25 } else { 50 }
}
const MIN_PAGE: usize = 5;
/// Watched pull requests one query reads (`GitHub::watch`).
const WATCH_PER_QUERY: usize = 5;

/// GitHub's gateway gave up on a query (502 or 504): a smaller page may get through.
#[derive(Debug)]
struct GatewayTimeout(String);

impl std::fmt::Display for GatewayTimeout {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for GatewayTimeout {}

impl GitHub {
    pub fn new(account: &str, project: &str) -> Result<GitHub, Error> {
        Ok(GitHub { http: super::http(), token: token(account)?, account: account.into(), project: project.into(), rules: Default::default() })
    }

    /// Whether this client was made for these settings.
    pub fn is_for(&self, account: &str, project: &str) -> bool {
        self.account == account && self.project == project
    }

    /// My pull requests and the ones I review, from four searches. A search that fails (logged)
    /// doesn't fail the rest: what it found last time (`last`, the previous sync's) stays, so its
    /// pull requests don't look closed. Fails only when every search does.
    pub async fn pull_requests(&self, last: &[PullRequest]) -> Result<Vec<PullRequest>, Error> {
        let searches = searches(Utc::now().date_naive());
        let [a, b, c, d] = searches.each_ref().map(|(alias, q)| self.search(alias, q));
        let (a, b, c, d) = tokio::join!(a, b, c, d);
        let mut data = serde_json::Map::new();
        let mut failed: Vec<&str> = Vec::new();
        let mut error = None;
        for ((alias, _), result) in searches.iter().zip([a, b, c, d]) {
            match result {
                Ok((alias, v)) => {
                    data.insert(alias.to_string(), v);
                }
                Err(e) => {
                    crate::log::error(format_args!("GitHub search {alias}: {e}"));
                    failed.push(alias);
                    error = Some(e);
                }
            }
        }
        if let Some(e) = error.filter(|_| data.is_empty()) {
            return Err(e);
        }
        let data = Value::Object(data);
        let mut prs = parse(&data, &self.account, &self.project);
        // Before the last results join: they keep the approvals they were read with.
        self.required_approvals(&mut prs, &default_branches(&data)).await;
        keep_found_last(&mut prs, last, &failed);
        Ok(prs)
    }

    /// Fills in each open pull request's required approvals from the repo's branch rules: the
    /// base branch's, or the default branch's when the base has no review rule (feature env
    /// branches have none, so GitHub calls one approval "approved" there). Rules that can't be
    /// read leave 0, and the view falls back to GitHub's review decision.
    async fn required_approvals(&self, prs: &mut [PullRequest], defaults: &BTreeMap<String, String>) {
        let mut wanted: Vec<(String, String)> = Vec::new();
        for pr in prs.iter().filter(|p| !p.merged) {
            for branch in [Some(&pr.base), defaults.get(&pr.repo)].into_iter().flatten() {
                let key = (pr.repo.clone(), branch.clone());
                if !branch.is_empty() && !wanted.contains(&key) {
                    wanted.push(key);
                }
            }
        }
        let mut rules: BTreeMap<(String, String), u32> = BTreeMap::new();
        let mut set = tokio::task::JoinSet::new();
        {
            let cache = self.rules.lock().unwrap_or_else(|p| p.into_inner());
            for key in wanted {
                match cache.get(&key) {
                    Some((count, at)) if at.elapsed() < RULES_FOR => {
                        rules.insert(key, *count);
                    }
                    _ => {
                        let (http, token) = (self.http.clone(), self.token.clone());
                        set.spawn(async move {
                            let count = branch_required_approvals(&http, &token, &key.0, &key.1).await;
                            (key, count)
                        });
                    }
                }
            }
        }
        while let Some(joined) = set.join_next().await {
            let Ok((key, count)) = joined else { continue };
            // Only what was read is kept: a failed read is tried again next sync.
            if let Ok(n) = count {
                self.rules.lock().unwrap_or_else(|p| p.into_inner()).insert(key.clone(), (n, Instant::now()));
            }
            rules.insert(key, count.unwrap_or(0));
        }
        for pr in prs.iter_mut().filter(|p| !p.merged) {
            let rule = |branch: &str| rules.get(&(pr.repo.clone(), branch.to_string())).copied().unwrap_or(0);
            let base = rule(&pr.base);
            pr.required_approvals = if base > 0 { base } else { defaults.get(&pr.repo).map_or(0, |d| rule(d)) };
        }
    }

    /// One search, as `{ "nodes": [...] }`: up to `MAX_NODES`, in pages of `page_size`, a page
    /// GitHub times out on asked again at half the size.
    async fn search(&self, alias: &'static str, q: &str) -> Result<(&'static str, Value), Error> {
        let mut nodes: Vec<Value> = Vec::new();
        let mut after: Option<String> = None;
        let mut size = page_size(alias);
        while nodes.len() < MAX_NODES {
            let query = format!(
                "query {{ s: search(query: {}, type: ISSUE, first: {size}{}) {{ pageInfo {{ hasNextPage endCursor }} nodes {{ ... on PullRequest {{ {FIELDS} {} }} }} }} }}",
                json!(q),
                after.as_ref().map(|c| format!(", after: {}", json!(c))).unwrap_or_default(),
                rollup(alias == "mine"),
            );
            let page = match self.graphql(alias, &query).await {
                Err(e) if e.is::<GatewayTimeout>() && size / 2 >= MIN_PAGE => {
                    size /= 2;
                    continue;
                }
                page => page?,
            };
            nodes.extend(page["nodes"].as_array().into_iter().flatten().cloned());
            match page["pageInfo"]["endCursor"].as_str() {
                Some(cursor) if page["pageInfo"]["hasNextPage"] == true => after = Some(cursor.to_owned()),
                _ => break,
            }
        }
        Ok((alias, json!({ "nodes": nodes })))
    }

    /// The watched pull requests (`pr_watch`), a few to a query: their state, head, checks and
    /// feedback. A query that fails (logged) lists its pull requests as failed, so they're
    /// neither forgotten nor taken as gone.
    pub async fn watch(&self, targets: &[super::pr_watch::Target], prs: Vec<PullRequest>) -> super::pr_watch::Read {
        let mut read = super::pr_watch::Read { targets: targets.iter().map(|t| t.id.clone()).collect(), prs, ..Default::default() };
        for chunk in targets.chunks(WATCH_PER_QUERY) {
            let parts: Vec<String> = chunk
                .iter()
                .enumerate()
                .filter_map(|(i, t)| {
                    let (owner, name) = t.repo.split_once('/')?;
                    Some(format!("p{i}: repository(owner: {}, name: {}) {{ pullRequest(number: {}) {{ {} }} }}", json!(owner), json!(name), t.number, super::pr_watch::FIELDS))
                })
                .collect();
            let data = match self.post("watch", &format!("query {{ {} }}", parts.join(" "))).await {
                Ok(v) if v["data"].is_object() => v["data"].clone(),
                Ok(v) => {
                    crate::log::error(format_args!("GitHub PR watch: {}", v["errors"][0]["message"].as_str().unwrap_or("no data")));
                    read.failed.extend(chunk.iter().map(|t| t.id.clone()));
                    continue;
                }
                Err(e) => {
                    crate::log::error(format_args!("GitHub PR watch: {e}"));
                    read.failed.extend(chunk.iter().map(|t| t.id.clone()));
                    continue;
                }
            };
            for (i, t) in chunk.iter().enumerate() {
                let node = &data[format!("p{i}")]["pullRequest"];
                if node.is_object() {
                    read.seen.push(super::pr_watch::parse(&t.id, node, &self.account));
                }
            }
        }
        read
    }

    /// A GraphQL query's `data.s`. Errors beside data (a node GitHub couldn't resolve) are
    /// logged and the data kept; errors without it fail the search.
    async fn graphql(&self, alias: &str, query: &str) -> Result<Value, Error> {
        let v = self.post(alias, query).await?;
        let errors = v["errors"].as_array().filter(|e| !e.is_empty());
        let first = || errors.and_then(|e| e[0]["message"].as_str()).unwrap_or("query failed").to_string();
        if v["data"]["s"].is_null() {
            return Err(first().into());
        }
        if errors.is_some() {
            crate::log::error(format_args!("GitHub {alias} search, partly: {}", first()));
        }
        Ok(v["data"]["s"].clone())
    }

    /// A GraphQL query's whole answer, once GitHub took it.
    async fn post(&self, alias: &str, query: &str) -> Result<Value, Error> {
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
        if matches!(status.as_u16(), 502 | 504) {
            return Err(GatewayTimeout(format!("GitHub timed out ({status}, {alias} search)")).into());
        }
        let v: Value = serde_json::from_str(&body).map_err(|_| format!("HTTP {status} ({alias} search)"))?;
        if !status.is_success() {
            let message = v["message"].as_str().unwrap_or("");
            if status.as_u16() == 403 || status.as_u16() == 429 {
                return Err(format!("GitHub's rate limit ({status}): {message}").into());
            }
            return Err(format!("HTTP {status}: {message}").into());
        }
        Ok(v)
    }
}

/// The approvals the rules on `branch` require: the highest `required_approving_review_count`
/// across its pull request rules (rulesets and branch protection both show here, and anyone who
/// can read the repo can read them).
async fn branch_required_approvals(http: &reqwest::Client, token: &str, repo: &str, branch: &str) -> Result<u32, Error> {
    let res = http
        .get(format!("https://api.github.com/repos/{repo}/rules/branches/{}", super::url_path(branch)))
        .bearer_auth(token)
        .header("user-agent", "junction")
        .header("accept", "application/vnd.github+json")
        .send()
        .await?;
    if !res.status().is_success() {
        return Err(format!("HTTP {}", res.status()).into());
    }
    Ok(required_from_rules(&res.json().await?))
}

pub fn required_from_rules(rules: &Value) -> u32 {
    rules
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["type"] == "pull_request")
        .filter_map(|r| r["parameters"]["required_approving_review_count"].as_u64())
        .max()
        .unwrap_or(0) as u32
}

/// Each repo's default branch, from the searches' nodes.
fn default_branches(data: &Value) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for alias in ["mine", "requested", "reviewed", "merged"] {
        for n in data[alias]["nodes"].as_array().into_iter().flatten() {
            if let (Some(repo), Some(branch)) =
                (n["repository"]["nameWithOwner"].as_str(), n["repository"]["defaultBranchRef"]["name"].as_str())
            {
                out.insert(repo.to_string(), branch.to_string());
            }
        }
    }
    out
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

/// The body's `Ticket: ENROLY-1` lines (the PR template's; `Tickets:`, list markers and bold
/// allowed), the text after the colon. Only these count: keys elsewhere in a body are often
/// related tickets, not ones the pull request does.
fn ticket_lines(body: &str) -> impl Iterator<Item = &str> {
    body.lines().filter_map(|line| {
        let line = line.trim_start_matches(|c: char| c.is_whitespace() || "-*+>#_".contains(c));
        let label = line.get(..6)?;
        if !label.eq_ignore_ascii_case("ticket") {
            return None;
        }
        let rest = line[6..].strip_prefix(['s', 'S']).unwrap_or(&line[6..]);
        let rest = rest.trim_start_matches(['*', '_']);
        rest.strip_prefix(':').map(|r| r.trim_start_matches(['*', '_']))
    })
}

fn parse_pr(n: &Value, account: &str, project: &str) -> Option<PullRequest> {
    let repo = n["repository"]["nameWithOwner"].as_str()?.to_string();
    let number = n["number"].as_u64()?;
    let title = n["title"].as_str().unwrap_or_default().to_string();
    let branch = n["headRefName"].as_str().unwrap_or_default().to_string();
    let author = n["author"]["login"].as_str().unwrap_or_default().to_string();
    let commit = &n["commits"]["nodes"][0]["commit"];
    let ci = ci_from_checks(commit).unwrap_or_else(|| match commit["statusCheckRollup"]["state"].as_str() {
        Some("SUCCESS") => Ci::Passing,
        Some("FAILURE" | "ERROR") => Ci::Failing,
        Some("PENDING" | "EXPECTED") => Ci::Pending,
        _ => Ci::None,
    });
    let coderabbit = checks(commit).find_map(|(key, _, state)| {
        key.1.to_ascii_lowercase().contains("coderabbit").then(|| state.unwrap_or("PENDING").to_string())
    });
    let review = match n["reviewDecision"].as_str() {
        Some("APPROVED") => Review::Approved,
        Some("CHANGES_REQUESTED") => Review::ChangesRequested,
        Some("REVIEW_REQUIRED") => Review::Required,
        _ => Review::None,
    };
    let body = n["body"].as_str().unwrap_or_default();
    let mut keys = ticket_keys(&title, project);
    for k in ticket_keys(&branch, project).into_iter().chain(ticket_lines(body).flat_map(|l| ticket_keys(l, project))) {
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
        base: n["baseRefName"].as_str().unwrap_or_default().to_string(),
        approvals: n["latestOpinionatedReviews"]["nodes"]
            .as_array()
            .map_or(0, |r| r.iter().filter(|r| r["state"] == "APPROVED").count() as u32),
        required_approvals: 0,
        ci,
        failing_checks: newest_checks(commit).map(|n| n.into_iter().filter(|(_, ci)| *ci == Ci::Failing).map(|(name, _)| name.to_owned()).collect()).unwrap_or_default(),
        head: n["headRefOid"].as_str().unwrap_or_default().to_string(),
        coderabbit,
        repo,
        number,
        title,
        branch,
        author,
    })
}

/// A commit's checks as ((workflow, name), started, conclusion or state): a check suite per
/// workflow run (named by its workflow) or app (named by the app), and the commit statuses. A
/// conclusion of `None` means still running.
fn checks(commit: &Value) -> impl Iterator<Item = ((&str, &str), &str, Option<&str>)> {
    let suites = commit["checkSuites"]["nodes"].as_array().into_iter().flatten().filter_map(|s| {
        let run = &s["workflowRun"];
        // Apps (codecov, claude) leave an empty queued suite on every push when they don't run.
        if run.is_null() && s["checkRuns"]["totalCount"].as_u64() == Some(0) {
            return None;
        }
        let key = match run["workflow"]["name"].as_str() {
            Some(workflow) => (workflow, workflow),
            None => ("", s["app"]["slug"].as_str()?),
        };
        let conclusion = (s["status"].as_str() == Some("COMPLETED")).then(|| s["conclusion"].as_str().unwrap_or("NEUTRAL"));
        Some((key, run["createdAt"].as_str().unwrap_or_default(), conclusion))
    });
    let statuses = commit["status"]["contexts"].as_array().into_iter().flatten().filter_map(|c| {
        let state = c["state"].as_str().filter(|s| !matches!(*s, "PENDING" | "EXPECTED"));
        Some((("", c["context"].as_str()?), "", state))
    });
    suites.chain(statuses)
}

/// CI from the checks, when they were fetched in full. GitHub's rollup counts a cancelled run as a
/// failure, including one a newer run of the same workflow replaced (a concurrency group
/// cancelling the older of two `pull_request` events), while the pull request page shows it grey.
/// So only the newest run of each workflow counts, and cancelled ones don't.
fn ci_from_checks(commit: &Value) -> Option<Ci> {
    let states: Vec<Ci> = newest_checks(commit)?.into_iter().map(|(_, s)| s).collect();
    Some([Ci::Failing, Ci::Pending, Ci::Passing].into_iter().find(|s| states.contains(s)).unwrap_or(Ci::None))
}

/// Each check's name and state from its newest run, when the checks were fetched in full.
fn newest_checks(commit: &Value) -> Option<Vec<(&str, Ci)>> {
    let suites = &commit["checkSuites"];
    let fetched = suites["nodes"].as_array()?.len() as u64;
    if suites["totalCount"].as_u64().is_some_and(|n| n > fetched) {
        return None;
    }
    let mut newest: BTreeMap<(&str, &str), (&str, Ci)> = BTreeMap::new();
    for (key, started, conclusion) in checks(commit) {
        let state = match conclusion {
            None => Ci::Pending,
            Some("SUCCESS" | "SKIPPED" | "NEUTRAL") => Ci::Passing,
            Some("CANCELLED" | "STALE") => Ci::None,
            Some(_) => Ci::Failing,
        };
        if newest.get(&key).is_none_or(|(seen, _)| started >= *seen) {
            newest.insert(key, (started, state));
        }
    }
    Some(newest.into_iter().map(|((_, name), (_, state))| (name, state)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_search_keeps_what_it_found_last() {
        let base = crate::view::pr_fixtures().remove(0);
        let pr = |n: u64, mine: bool, merged: bool, requested: bool| PullRequest { id: format!("o/r#{n}"), number: n, mine, merged, review_requested: requested, ..base.clone() };
        let last = [pr(1, true, false, false), pr(2, false, false, true), pr(3, false, false, false), pr(4, true, true, false)];
        let ids = |prs: &[PullRequest]| prs.iter().map(|p| p.number).collect::<Vec<_>>();

        // "requested" failed: #2 stays; #3, which "reviewed" found again, keeps its review request.
        let mut prs = vec![pr(1, true, false, false), pr(3, false, false, false)];
        let mut asked = last.clone();
        asked[2].review_requested = true;
        keep_found_last(&mut prs, &asked, &["requested"]);
        assert_eq!(ids(&prs), [1, 2, 3]);
        assert!(prs[2].review_requested);

        // "mine" and "merged" failed: mine, open and merged, stay; the others are as fetched.
        let mut prs = vec![pr(3, false, false, false)];
        keep_found_last(&mut prs, &last, &["mine", "merged"]);
        assert_eq!(ids(&prs), [1, 3, 4], "#2 wasn't fetched again, and its search didn't fail: gone");

        // Nothing failed: nothing kept.
        let mut prs = vec![pr(1, true, false, false)];
        keep_found_last(&mut prs, &last, &[]);
        assert_eq!(ids(&prs), [1]);
    }

    fn node(number: u64, title: &str, author: &str, rollup: &str) -> Value {
        json!({
            "number": number, "title": title, "url": format!("https://github.com/enroly/cas-shield/pull/{number}"),
            "isDraft": false, "merged": false, "updatedAt": "2026-11-27T10:00:00Z", "headRefName": "feature/enroly-6781-x",
            "mergeable": "CONFLICTING", "reviewDecision": "CHANGES_REQUESTED", "author": {"login": author},
            "repository": {"nameWithOwner": "enroly/cas-shield"},
            "commits": {"nodes": [{"commit": {"statusCheckRollup": {"state": rollup}, "checkSuites": {"totalCount": 2, "nodes": [
                {"status": "COMPLETED", "conclusion": rollup, "app": {"slug": "github-actions"}, "checkRuns": {"totalCount": 3},
                    "workflowRun": {"createdAt": "2026-11-27T10:00:00Z", "workflow": {"name": "CI"}}},
                {"status": "COMPLETED", "conclusion": "NEUTRAL", "app": {"slug": "coderabbitai"}, "checkRuns": {"totalCount": 1}, "workflowRun": null}
            ]}}}]}
        })
    }

    #[test]
    fn branch_names_are_encoded_for_the_path() {
        assert_eq!(crate::sources::url_path("feature/ENROLY-1_x.y"), "feature/ENROLY-1_x.y");
        assert_eq!(crate::sources::url_path("a#b?c d%"), "a%23b%3Fc%20d%25");
        assert_eq!(crate::sources::url_path("é"), "%C3%A9");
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

    #[test]
    fn reads_keys_from_the_bodys_ticket_lines() {
        let mut n = node(4, "ENROLY-6980|6774: summary fields", "enroly-oliverbryan", "SUCCESS");
        n["headRefName"] = json!("feature/oliver7");
        n["body"] = json!(
            "## MANDATORY SECTION\n\nTicket: [ENROLY-6980](https://x/browse/ENROLY-6980)\nTicket: [ENROLY-6774](https://x/browse/ENROLY-6774)\n\
             - **Tickets:** ENROLY-5, enroly-6\n\nFollows on from ENROLY-1.\nTicketing: ENROLY-2\n[ENROLY-3]: https://x/browse/ENROLY-3"
        );
        let pr = &parse(&json!({"mine": {"nodes": [n]}}), "enroly-oliverbryan", "ENROLY")[0];
        assert_eq!(pr.ticket_keys, ["ENROLY-6980", "ENROLY-6774", "ENROLY-5", "ENROLY-6"]);
    }

    #[test]
    fn counts_approvals_and_reads_the_default_branch() {
        let mut n = node(3, "ENROLY-1: x", "enroly-oliverbryan", "SUCCESS");
        n["baseRefName"] = json!("feature/oliver3");
        n["latestOpinionatedReviews"] = json!({"nodes": [{"state": "APPROVED"}, {"state": "COMMENTED"}, {"state": "APPROVED"}]});
        n["repository"]["defaultBranchRef"] = json!({"name": "master"});
        let data = json!({"mine": {"nodes": [n]}});
        let pr = &parse(&data, "enroly-oliverbryan", "ENROLY")[0];
        assert_eq!((pr.base.as_str(), pr.approvals), ("feature/oliver3", 2));
        assert_eq!(default_branches(&data).get("enroly/cas-shield").map(String::as_str), Some("master"));
    }

    #[test]
    fn required_approvals_are_the_strictest_pull_request_rule() {
        // As `GET /repos/enroly/cas-shield/rules/branches/master` answers.
        let rules = json!([
            {"type": "deletion", "ruleset_id": 1},
            {"type": "pull_request", "parameters": {"required_approving_review_count": 2}, "ruleset_id": 27635292},
            {"type": "pull_request", "parameters": {"required_approving_review_count": 1}, "ruleset_id": 3},
        ]);
        assert_eq!(required_from_rules(&rules), 2);
        assert_eq!(required_from_rules(&json!([])), 0, "a feature env branch has no rule");
    }

    fn suite(workflow: &str, created: &str, status: &str, conclusion: Option<&str>) -> Value {
        json!({"status": status, "conclusion": conclusion, "app": {"slug": "github-actions"}, "checkRuns": {"totalCount": 1},
            "workflowRun": {"createdAt": created, "workflow": {"name": workflow}}})
    }

    fn commit(suites: Vec<Value>) -> Value {
        json!({"checkSuites": {"totalCount": suites.len(), "nodes": suites}})
    }

    #[test]
    fn ci_ignores_cancelled_and_superseded_runs() {
        let ci = |suites: Vec<Value>| ci_from_checks(&commit(suites));
        let build = suite("CI", "2026-11-27T16:35:14Z", "COMPLETED", Some("SUCCESS"));
        // A concurrency group cancelled the older run, and the newer one skipped (#8985).
        let cancelled = suite("Release", "2026-11-27T16:35:14Z", "COMPLETED", Some("CANCELLED"));
        let skipped = suite("Release", "2026-11-27T16:35:18Z", "COMPLETED", Some("SKIPPED"));
        assert_eq!(ci(vec![build.clone(), cancelled.clone(), skipped]), Some(Ci::Passing));
        assert_eq!(ci(vec![build.clone(), cancelled]), Some(Ci::Passing));
        // A failure a newer run of the same workflow fixed, in either order.
        let failed = suite("Test", "2026-11-27T10:00:00Z", "COMPLETED", Some("FAILURE"));
        let fixed = suite("Test", "2026-11-27T11:00:00Z", "COMPLETED", Some("SUCCESS"));
        assert_eq!(ci(vec![failed.clone(), fixed.clone()]), Some(Ci::Passing));
        assert_eq!(ci(vec![fixed, failed.clone()]), Some(Ci::Passing));
        assert_eq!(ci(vec![build.clone(), failed.clone()]), Some(Ci::Failing));
        assert_eq!(ci(vec![failed, suite("Test", "2026-11-27T12:00:00Z", "IN_PROGRESS", None)]), Some(Ci::Pending));
        // An app's empty queued suite is ignored; a commit status still counts.
        let empty = json!({"status": "QUEUED", "conclusion": null, "app": {"slug": "codecov"}, "checkRuns": {"totalCount": 0}, "workflowRun": null});
        assert_eq!(ci(vec![build.clone(), empty]), Some(Ci::Passing));
        let mut with_status = commit(vec![build]);
        with_status["status"] = json!({"contexts": [{"context": "vercel", "state": "ERROR"}]});
        assert_eq!(ci_from_checks(&with_status), Some(Ci::Failing));
        // Not fetched, or truncated: fall back to the rollup.
        assert_eq!(ci_from_checks(&Value::Null), None);
        assert_eq!(ci_from_checks(&json!({"checkSuites": {"totalCount": 51, "nodes": []}})), None);
    }

    #[test]
    fn a_pr_is_created_from_its_head_or_its_number_edited() {
        let r = PrRequest { account: "sam", head: "lum-1", title: " Copy button ", body: "b", base: "", number: None };
        assert_eq!(pr_args(&r), ["pr", "create", "--head", "lum-1", "--title", "Copy button", "--body-file", "-"]);
        let r = PrRequest { base: "main", number: Some(7), ..r };
        assert_eq!(pr_args(&r), ["pr", "edit", "7", "--title", "Copy button", "--body-file", "-", "--base", "main"]);
        let r = PrRequest { base: " ", ..r };
        assert_eq!(pr_args(&r), ["pr", "edit", "7", "--title", "Copy button", "--body-file", "-"], "no base: it keeps its own");
    }

    #[test]
    fn an_open_prs_branches_are_read_and_a_stack_refusal_recognised() {
        let v = json!({"state": "OPEN", "headRefName": "audit-m2", "baseRefName": "audit-m1", "title": "Audit log", "body": "Adds it."});
        assert_eq!(parse_refs(9, &v), Ok(PrRefs { head: "audit-m2".into(), base: "audit-m1".into(), title: "Audit log".into(), body: "Adds it.".into() }));
        let v = json!({"state": "OPEN", "headRefName": "a", "baseRefName": "b", "title": "T", "body": null});
        assert_eq!(parse_refs(9, &v).map(|r| r.body), Ok(String::new()), "no description reads as empty");
        assert!(parse_refs(9, &json!({"state": "MERGED", "headRefName": "a", "baseRefName": "b"})).unwrap_err().contains("#9 is merged"));
        assert!(parse_refs(9, &json!({"state": "OPEN", "headRefName": "a"})).unwrap_err().contains("baseRefName"));
        assert!(refused_for_stack("GraphQL: Cannot change the base branch because the pull request is part of a stack. (updatePullRequest)"));
        assert!(!refused_for_stack("GraphQL: Could not resolve to a PullRequest"));
    }

    /// Hits the real API: `cargo test live_github -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_github() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let account = accounts().unwrap().into_iter().next().expect("a gh account").login;
        let prs = rt.block_on(async { GitHub::new(&account, "ENROLY").unwrap().pull_requests(&[]).await.unwrap() });
        for p in &prs {
            println!(
                "{} mine={} merged={} draft={} ci={:?} review={:?} approvals={}/{} base={} conflicts={} requested={} cr={:?} keys={:?} needs={:?}",
                p.id, p.mine, p.merged, p.draft, p.ci, p.review, p.approvals, p.required_approvals, p.base, p.conflicts, p.review_requested, p.coderabbit, p.ticket_keys,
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
