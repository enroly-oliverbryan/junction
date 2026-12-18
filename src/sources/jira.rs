//! Jira via Atlassian's remote MCP server (the same host Claude uses). OAuth 2.1 with dynamic
//! client registration and PKCE; the token set lives in the Keychain.

use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use rmcp::{
    RoleClient, ServiceExt,
    model::CallToolRequestParams,
    service::{Peer, RunningService},
    transport::{
        AuthClient, AuthError, AuthorizationManager, AuthorizationRequest, CredentialStore, StoredCredentials,
        StreamableHttpClientTransport, auth::OAuthState, streamable_http_client::StreamableHttpClientTransportConfig,
    },
};
use serde_json::{Value, json};

use super::oauth;
use crate::model::Ticket;

const MCP_URL: &str = "https://mcp.atlassian.com/v2/mcp";
const KEYCHAIN_SERVICE: &str = "dev.junction.atlassian-mcp";
/// Fixed so the redirect URI registered with the client stays valid across launches.
const REDIRECT_PORT: u16 = 47_821;
/// `write:jira:agent-interface` moves tickets (`jira_moves`); a sign-in from before it was asked
/// for can't, and Settings asks for a new one (`may_write`).
const SCOPES: &[&str] = &["read:me", "read:account", "offline_access", "read:jira:agent-interface", "search:jira:agent-interface", WRITE_SCOPE];
const WRITE_SCOPE: &str = "write:jira:agent-interface";
/// The custom field Jira's "Flag" action sets. Its id differs per site, so it's found by name.
const FLAGGED_NAME: &str = "Flagged";
/// Ticket keys from pull requests the board's JQL names at most (`key in (...)`).
const MAX_INVOLVED: usize = 100;
/// Tickets the board reads at most.
const MAX_TICKETS: usize = 1000;
/// How long one MCP tool call gets.
const CALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// What the board shows: tickets in the project (its open sprints, for a Scrum board) assigned to
/// me, or named by a pull request I'm involved in, that aren't done (or went done today). Keys
/// come from `model::ticket_keys`, so they are always `<PROJECT>-<digits>`; Jira ignores keys that
/// don't exist.
pub fn jql(project: &str, sprints: bool, involved: &[String]) -> String {
    let who = if involved.is_empty() {
        "assignee = currentUser()".to_string()
    } else {
        if involved.len() > MAX_INVOLVED {
            crate::log::error(format_args!("{} tickets named by pull requests; the board asks Jira for the first {MAX_INVOLVED}", involved.len()));
        }
        format!("(assignee = currentUser() OR key in ({}))", involved.iter().take(MAX_INVOLVED).cloned().collect::<Vec<_>>().join(", "))
    };
    let sprint = if sprints { " AND sprint in openSprints()" } else { "" };
    format!(
        "project = \"{project}\"{sprint} AND {who} \
         AND (statusCategory != Done OR statusCategoryChangedDate >= startOfDay()) ORDER BY updated DESC"
    )
}

/// An Atlassian site the signed-in account can read.
#[derive(Clone, Debug, PartialEq)]
pub struct Site {
    /// `https://enroly.atlassian.net`, no trailing slash.
    pub url: String,
    pub name: String,
    pub cloud_id: String,
}

pub fn parse_sites(v: &Value) -> Vec<Site> {
    v["data"]["resources"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| {
            let url = r["url"].as_str()?.trim_end_matches('/').to_string();
            Some(Site {
                name: r["name"].as_str().map(String::from).unwrap_or_else(|| url.clone()),
                cloud_id: r["cloudId"].as_str()?.to_string(),
                url,
            })
        })
        .collect()
}

/// The site setup suggests: Enroly's, else the first.
pub fn default_site(sites: &[Site]) -> Option<&Site> {
    sites.iter().find(|s| s.url.contains("enroly")).or(sites.first())
}

/// Which tickets to fetch: `Settings`' Jira part.
pub struct Query<'a> {
    pub site_url: &'a str,
    pub project: &'a str,
    pub sprints: bool,
}

pub use super::oauth::Error;

/// rmcp credential store backed by the Keychain. rmcp loads credentials on every request;
/// `oauth::read_secret` serves them from memory after the first read.
struct KeychainStore;

fn store_err(e: impl std::fmt::Display) -> AuthError {
    AuthError::CredentialStoreError(e.to_string())
}

#[async_trait]
impl CredentialStore for KeychainStore {
    async fn load(&self) -> Result<Option<StoredCredentials>, AuthError> {
        let bytes = oauth::read_secret(KEYCHAIN_SERVICE).map_err(store_err)?;
        // Unreadable credentials say so: read as none, they'd look like a sign-out.
        bytes.map(|b| serde_json::from_slice(&b).map_err(|e| store_err(format!("the stored Jira sign-in doesn't read ({e}): sign in again")))).transpose()
    }

    async fn save(&self, creds: StoredCredentials) -> Result<(), AuthError> {
        let bytes = serde_json::to_vec(&creds).map_err(|e| AuthError::InternalError(e.to_string()))?;
        oauth::write_secret(KEYCHAIN_SERVICE, "oauth", &bytes).map_err(store_err)
    }

    async fn clear(&self) -> Result<(), AuthError> {
        oauth::delete_secret(KEYCHAIN_SERVICE).map_err(store_err)
    }
}

async fn manager() -> Result<AuthorizationManager, Error> {
    let mut m = AuthorizationManager::new(MCP_URL).await?;
    m.set_credential_store(KeychainStore);
    Ok(m)
}

/// The stored session, if there is one. `None` means the user has to sign in.
pub async fn stored_session() -> Result<Option<AuthorizationManager>, Error> {
    let mut m = manager().await?;
    Ok(if m.initialize_from_store().await? { Some(m) } else { None })
}

/// Whether the stored sign-in may move tickets: None when there's none, or it doesn't say what
/// it was granted. Blocking (the Keychain).
pub fn may_write() -> Option<bool> {
    let bytes = oauth::read_secret(KEYCHAIN_SERVICE).ok()??;
    let creds: StoredCredentials = serde_json::from_slice(&bytes).ok()?;
    granted_write(&creds.granted_scopes)
}

fn granted_write(granted: &[String]) -> Option<bool> {
    (!granted.is_empty()).then(|| granted.iter().any(|s| s == WRITE_SCOPE))
}

/// Interactive sign-in: opens the browser and waits (up to five minutes) for the redirect.
pub async fn sign_in() -> Result<AuthorizationManager, Error> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", REDIRECT_PORT)).await?;
    let redirect = format!("http://127.0.0.1:{REDIRECT_PORT}/callback");
    let mut state = OAuthState::Unauthorized(manager().await?);
    state
        .start_authorization(
            AuthorizationRequest::new(&redirect).with_client_name("Junction").with_scopes(SCOPES.iter().copied()),
        )
        .await?;
    oauth::open_browser(&state.get_authorization_url().await?)?;
    let callback = oauth::wait_for_callback(listener, "Jira").await?;
    state.handle_callback_url(&callback).await?;
    Ok(state.into_authorization_manager().ok_or("sign-in did not complete")?)
}

/// A connected MCP session and the sites it can read.
pub struct Jira {
    mcp: RunningService<RoleClient, ()>,
    sites: Vec<Site>,
    /// My Atlassian account id, to tell my tickets from ones I'm only involved in.
    me: String,
    /// The Flagged field's id, per (cloud id, project) it was looked up for.
    flagged: Option<((String, String), Option<String>)>,
}

impl Jira {
    pub async fn connect(session: AuthorizationManager) -> Result<Jira, Error> {
        let client = AuthClient::new(super::http_streaming(), session);
        let transport =
            StreamableHttpClientTransport::with_client(client, StreamableHttpClientTransportConfig::with_uri(MCP_URL));
        let mcp = ().serve(transport).await?;
        let sites = parse_sites(&call(&mcp, "getAccessibleAtlassianResources", json!({})).await?);
        if sites.is_empty() {
            return Err("this Atlassian account can't read any site".into());
        }
        let me = call(&mcp, "atlassianUserInfo", json!({})).await?["data"]["accountId"]
            .as_str()
            .ok_or("atlassianUserInfo has no accountId")?
            .to_string();
        Ok(Jira { mcp, sites, me, flagged: None })
    }

    pub fn sites(&self) -> &[Site] {
        &self.sites
    }

    pub async fn tickets(&mut self, q: &Query<'_>, involved: &[String]) -> Result<Vec<Ticket>, Error> {
        let site = self
            .sites
            .iter()
            .find(|s| s.url == q.site_url)
            .ok_or_else(|| format!("this account can't read {}", q.site_url))?
            .clone();
        let flagged = self.flagged_field(&site, q.project).await?;
        let jql = jql(q.project, q.sprints, involved);
        let mut fields = vec!["summary", "status", "updated", "issuetype", "priority", "assignee", "description"];
        fields.extend(flagged.as_deref());
        let mut out = Vec::new();
        let mut page_token: Option<String> = None;
        loop {
            let mut args = json!({
                "cloudId": site.cloud_id,
                "jql": jql,
                "maxResults": 100,
                // `full` keeps the assignee's account id.
                "view": "full",
                "fields": fields,
            });
            if let Some(t) = &page_token {
                args["nextPageToken"] = json!(t);
            }
            let page = call(&self.mcp, "searchJiraIssuesUsingJql", args).await?;
            let (tickets, next) = parse_search(&page, &site.url, &self.me)?;
            out.extend(tickets);
            match next {
                Some(t) if out.len() < MAX_TICKETS => page_token = Some(t),
                Some(_) => {
                    crate::log::error(format_args!("the board's Jira search has more than {MAX_TICKETS} tickets; showing the first {MAX_TICKETS}"));
                    return Ok(out);
                }
                None => return Ok(out),
            }
        }
    }

    /// The Flagged field's id on this site, read off one of the project's issues with every
    /// field (`evidence` lists custom fields by name). None when the project has no issues yet
    /// or the site has no such field. Looked up once per site and project.
    async fn flagged_field(&mut self, site: &Site, project: &str) -> Result<Option<String>, Error> {
        let key = (site.cloud_id.clone(), project.to_string());
        if let Some((k, id)) = &self.flagged
            && *k == key
        {
            return Ok(id.clone());
        }
        let page = call(
            &self.mcp,
            "searchJiraIssuesUsingJql",
            json!({ "cloudId": site.cloud_id, "jql": format!("project = \"{project}\" ORDER BY updated DESC"), "maxResults": 1, "view": "evidence" }),
        )
        .await?;
        let id = flagged_id(&page);
        self.flagged = Some((key, id.clone()));
        Ok(id)
    }
}

/// The Flagged field's id from a search page fetched with `view: evidence`.
pub fn flagged_id(page: &Value) -> Option<String> {
    page["data"]["issues"][0]["fields"]["customFields"][FLAGGED_NAME]["id"].as_str().map(String::from)
}

/// A connected Jira's MCP connection, shared, and the site Settings reads: for reads outside the
/// board's sync (`context_tool`'s ticket), which go on while a sync holds the `Jira` itself.
/// Its calls fail once the `Jira` it came from is dropped.
#[derive(Clone)]
pub struct Reader {
    peer: Peer<RoleClient>,
    site: Site,
}

impl Jira {
    /// A `Reader` on `site_url`; None when this account can't read it.
    pub fn reader(&self, site_url: &str) -> Option<Reader> {
        let site = self.sites.iter().find(|s| s.url == site_url)?.clone();
        Some(Reader { peer: self.mcp.peer().clone(), site })
    }
}

/// Comments an `Issue` carries at most: the newest.
const ISSUE_COMMENTS: usize = 30;

/// A ticket as an agent reads it: the board's fields and what the board doesn't read.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Issue {
    pub key: String,
    pub url: String,
    pub summary: String,
    pub status: String,
    pub issue_type: Option<String>,
    pub priority: Option<String>,
    pub assignee: Option<String>,
    pub reporter: Option<String>,
    pub labels: Vec<String>,
    /// Markdown.
    pub description: Option<String>,
    pub parent: Option<Related>,
    pub subtasks: Vec<Related>,
    pub links: Vec<Related>,
    /// Oldest first, at most `ISSUE_COMMENTS` (the newest).
    pub comments: Vec<Comment>,
    pub comment_total: usize,
}

/// A ticket related to an `Issue`. `relation` is the link's wording from the issue's side
/// ("blocks", "is blocked by", "relates to"); empty for a parent or subtask.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Related {
    pub relation: String,
    pub key: String,
    pub summary: String,
    pub status: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Comment {
    pub author: String,
    /// RFC 3339, UTC.
    pub created: Option<String>,
    /// Markdown.
    pub body: String,
}

impl Reader {
    /// The ticket `key` with its links, subtasks, parent and comments.
    pub async fn issue(&self, key: &str) -> Result<Issue, Error> {
        let fields = ["summary", "description", "status", "issuetype", "priority", "assignee", "reporter", "labels", "parent", "issuelinks", "subtasks"];
        let issue = call(&self.peer, "getJiraIssue", json!({ "cloudId": self.site.cloud_id, "issueIdOrKey": key, "view": "evidence", "fields": fields }));
        // Newest first, so a long thread keeps its latest.
        let comments = call(
            &self.peer,
            "listJiraIssueComments",
            json!({ "cloudId": self.site.cloud_id, "issueIdOrKey": key, "orderBy": "-created", "maxResults": ISSUE_COMMENTS }),
        );
        let (issue, comments) = tokio::join!(issue, comments);
        let mut out = parse_issue(&issue?, &self.site.url)?;
        // The ticket reads without its comments.
        match comments {
            Ok(c) => (out.comments, out.comment_total) = parse_comments(&c),
            Err(e) => crate::log::error(format_args!("comments on {key}: {e}")),
        }
        Ok(out)
    }
}

impl Reader {
    /// Moves ticket `key` into `status` through the workflow transition that lands there.
    /// Returns the status it landed in.
    pub async fn move_to(&self, key: &str, status: &str) -> Result<String, Error> {
        let v = call(
            &self.peer,
            "transitionJiraIssue",
            json!({ "cloudId": self.site.cloud_id, "issueIdOrKey": key, "targetStatus": { "name": status }, "actionSource": "model_tool_call" }),
        )
        .await?;
        Ok(landed(&v).unwrap_or_else(|| status.to_owned()))
    }
}

/// The status `transitionJiraIssue` says the ticket landed in.
fn landed(v: &Value) -> Option<String> {
    let d = &v["data"];
    [&d["status"]["name"], &d["status"], &d["toStatus"]["name"], &d["landedStatus"]["name"], &d["landedStatus"], &d["fields"]["status"]["name"]]
        .into_iter()
        .find_map(|s| s.as_str().filter(|s| !s.is_empty()).map(str::to_owned))
}

/// `getJiraIssue`'s answer into an `Issue`, without comments.
pub fn parse_issue(v: &Value, site_url: &str) -> Result<Issue, Error> {
    let data = &v["data"];
    let key = data["key"].as_str().ok_or("getJiraIssue answered with no key")?.to_owned();
    let f = &data["fields"];
    let name = |v: &Value| v["name"].as_str().map(String::from);
    let related = |relation: &str, i: &Value| -> Option<Related> {
        Some(Related {
            relation: relation.to_owned(),
            key: i["key"].as_str()?.to_owned(),
            summary: i["fields"]["summary"].as_str().unwrap_or_default().to_owned(),
            status: name(&i["fields"]["status"]),
        })
    };
    let links = f["issuelinks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|l| {
            let (side, wording) = if l["outwardIssue"].is_object() { ("outwardIssue", "outward") } else { ("inwardIssue", "inward") };
            related(l["type"][wording].as_str().unwrap_or("relates to"), &l[side])
        })
        .collect();
    Ok(Issue {
        url: format!("{site_url}/browse/{key}"),
        summary: f["summary"].as_str().unwrap_or_default().to_owned(),
        status: name(&f["status"]).unwrap_or_default(),
        issue_type: name(&f["issuetype"]),
        priority: name(&f["priority"]).filter(|p| p != "Unassigned"),
        assignee: f["assignee"]["displayName"].as_str().map(String::from),
        reporter: f["reporter"]["displayName"].as_str().map(String::from),
        labels: f["labels"].as_array().into_iter().flatten().filter_map(|l| l.as_str().map(String::from)).collect(),
        description: f["description"].as_str().and_then(description),
        parent: related("", &f["parent"]),
        subtasks: f["subtasks"].as_array().into_iter().flatten().filter_map(|s| related("", s)).collect(),
        links,
        comments: Vec::new(),
        comment_total: 0,
        key,
    })
}

/// A newest-first `listJiraIssueComments` page into comments oldest first, and the issue's total.
pub fn parse_comments(v: &Value) -> (Vec<Comment>, usize) {
    let data = &v["data"];
    let mut comments: Vec<Comment> = data["comments"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| {
            Some(Comment {
                author: c["author"]["displayName"].as_str().unwrap_or("Someone").to_owned(),
                created: c["created"].as_str().and_then(normalise_time),
                body: c["body"].as_str().and_then(description)?,
            })
        })
        .collect();
    comments.reverse();
    let total = data["total"].as_u64().map_or(comments.len(), |t| t as usize);
    (comments, total)
}

/// Calls a tool and parses its first text block as JSON.
async fn call(mcp: &Peer<RoleClient>, name: &'static str, args: Value) -> Result<Value, Error> {
    let params = CallToolRequestParams::new(name).with_arguments(args.as_object().cloned().unwrap_or_default());
    let res = tokio::time::timeout(CALL_TIMEOUT, mcp.call_tool(params))
        .await
        .map_err(|_| format!("{name} didn't answer within {}s", CALL_TIMEOUT.as_secs()))??;
    let text = res.content.iter().find_map(|c| c.as_text()).map(|t| t.text.clone());
    if res.is_error == Some(true) {
        let text = text.unwrap_or_default();
        return Err(format!("{name}: {}", text.chars().take(200).collect::<String>()).into());
    }
    let text = text.ok_or_else(|| format!("{name} answered with no text"))?;
    Ok(serde_json::from_str(&text).map_err(|e| format!("{name} answered with unreadable JSON: {e}"))?)
}

/// One page of `searchJiraIssuesUsingJql` into tickets, plus the next page's token.
pub fn parse_search(page: &Value, site_url: &str, me: &str) -> Result<(Vec<Ticket>, Option<String>), Error> {
    let data = &page["data"];
    let issues = data["issues"].as_array().ok_or("search response has no issues")?;
    let tickets = issues
        .iter()
        .filter_map(|i| {
            let key = i["key"].as_str()?.to_string();
            let f = &i["fields"];
            let flagged = f["customFields"][FLAGGED_NAME]["value"].as_array().is_some_and(|a| !a.is_empty());
            let name = |v: &Value| v["name"].as_str().map(String::from);
            Some(Ticket {
                url: format!("{site_url}/browse/{key}"),
                summary: f["summary"].as_str().unwrap_or_default().to_string(),
                status: name(&f["status"]).unwrap_or_default(),
                status_category: name(&f["status"]["statusCategory"]).unwrap_or_default(),
                issue_type: name(&f["issuetype"]),
                priority: name(&f["priority"]).filter(|p| p != "Unassigned"),
                flagged,
                updated: f["updated"].as_str().and_then(normalise_time),
                assignee: f["assignee"]["displayName"].as_str().map(String::from),
                mine: f["assignee"]["accountId"].as_str() == Some(me),
                description: f["description"].as_str().and_then(description),
                key,
            })
        })
        .collect();
    let next = if data["isLast"].as_bool() == Some(false) { data["nextPageToken"].as_str().map(String::from) } else { None };
    Ok((tickets, next))
}

/// A description as markdown. The MCP returns markdown, or HTML for bodies markdown can't hold
/// (mentions, media, panels); attachments drop out, since they need Jira's auth to show.
fn description(s: &str) -> Option<String> {
    let s = s.trim();
    let md = if s.starts_with('<') { htmd::convert(s).ok()? } else { s.to_string() };
    // Jira ends bodies with a zero-width non-joiner.
    let md = md.trim_matches(|c: char| c.is_whitespace() || c == '\u{200c}');
    (!md.is_empty()).then(|| md.to_string())
}

/// Jira's `2026-11-27T12:34:03.669+0000` as UTC RFC 3339, so stored times sort as strings.
fn normalise_time(s: &str) -> Option<String> {
    DateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f%z")
        .or_else(|_| DateTime::parse_from_rfc3339(s))
        .ok()
        .map(|d| d.with_timezone(&Utc).to_rfc3339_opts(SecondsFormat::Secs, true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sign_in_without_the_write_scope_cant_move_tickets() {
        let scopes = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(granted_write(&scopes(&["read:jira:agent-interface", WRITE_SCOPE])), Some(true));
        assert_eq!(granted_write(&scopes(&["read:jira:agent-interface"])), Some(false));
        assert_eq!(granted_write(&[]), None, "it doesn't say");
    }

    #[test]
    fn a_move_says_where_it_landed() {
        assert_eq!(landed(&json!({"data": {"status": {"name": "Code Review"}}})).as_deref(), Some("Code Review"));
        assert_eq!(landed(&json!({"data": {"status": "In Progress"}})).as_deref(), Some("In Progress"));
        assert_eq!(landed(&json!({"data": {}})), None);
    }

    #[test]
    fn parses_a_search_page() {
        let page = json!({"data":{"isLast":false,"nextPageToken":"abc","issues":[
            {"id":"1","key":"ENROLY-6896","fields":{"summary":"Identity guard","status":{"name":"Backlog","statusCategory":{"name":"To Do"}},
             "priority":{"name":"Unassigned"},"issuetype":{"name":"Task"},"updated":"2026-11-27T12:34:03.669+0100",
             "customFields":{"Flagged":{"id":"customfield_10026","value":[{"value":"Impediment","id":"10019"}]}}}},
            {"id":"2","key":"ENROLY-6248","fields":{"summary":"Email cadence","status":{"name":"In Progress","statusCategory":{"name":"In Progress"}},
             "priority":{"name":"High"},"issuetype":{"name":"Story"},"updated":"2026-11-27T11:59:17.340+0000",
             "assignee":{"accountId":"me-id","displayName":"Oliver Bryan"},
             "customFields":{"Flagged":{"id":"customfield_10026"}}}}
        ]}});
        let (t, next) = parse_search(&page, "https://enroly.atlassian.net", "me-id").unwrap();
        assert_eq!(next.as_deref(), Some("abc"));
        assert_eq!(t.len(), 2);
        assert!(t[0].flagged);
        assert_eq!(t[0].priority, None);
        assert_eq!(t[0].updated.as_deref(), Some("2026-11-27T11:34:03Z"));
        assert_eq!(t[0].url, "https://enroly.atlassian.net/browse/ENROLY-6896");
        assert!(!t[1].flagged);
        assert_eq!(t[1].status_category, "In Progress");
        assert_eq!(t[1].priority.as_deref(), Some("High"));
        assert!(t[1].mine && !t[0].mine);
        assert_eq!(t[0].assignee, None);
    }

    #[test]
    fn descriptions_come_out_as_markdown() {
        assert_eq!(description("### Story\n\nText\n\n\u{200c}").as_deref(), Some("### Story\n\nText"));
        let html = r#"<p data-local-id="1"><span data-type="mention" data-user-id="x">@Simon Thomas</span> see <strong>this</strong>&#039;s <span data-type="media-inline" data-media-id="y"></span></p><figure data-type="media-single"><div data-type="media" data-id="z"></div></figure><ul><li>one</li></ul>"#;
        let md = description(html).unwrap();
        assert!(md.starts_with("@Simon Thomas see **this**'s"), "{md}");
        assert!(md.contains("*   one") || md.contains("* one") || md.contains("- one"), "{md}");
        assert_eq!(description("<figure><div data-type=\"media\"></div></figure>"), None);
        assert_eq!(description(""), None);
    }

    #[test]
    fn jql_includes_involved_keys() {
        assert!(jql("ENROLY", true, &[]).contains("AND assignee = currentUser() AND"));
        let q = jql("ENROLY", true, &["ENROLY-1".into(), "ENROLY-2".into()]);
        assert!(q.contains("(assignee = currentUser() OR key in (ENROLY-1, ENROLY-2))"));
    }

    #[test]
    fn jql_follows_project_and_board_type() {
        assert!(jql("ENROLY", true, &[]).starts_with("project = \"ENROLY\" AND sprint in openSprints() AND"));
        let kanban = jql("ABC", false, &[]);
        assert!(kanban.starts_with("project = \"ABC\" AND assignee"));
        assert!(!kanban.contains("sprint"));
    }

    #[test]
    fn sites_and_the_default() {
        let v = json!({"data": {"resources": [
            {"cloudId": "1", "url": "https://other.atlassian.net/", "name": "other"},
            {"cloudId": "2", "url": "https://enroly.atlassian.net", "name": "enroly"},
            {"url": "https://no-id.atlassian.net"}
        ]}});
        let sites = parse_sites(&v);
        assert_eq!(sites.len(), 2);
        assert_eq!(sites[0].url, "https://other.atlassian.net");
        assert_eq!(default_site(&sites).unwrap().cloud_id, "2");
        assert_eq!(default_site(&sites[..1]).unwrap().cloud_id, "1");
        assert!(default_site(&[]).is_none());
    }

    #[test]
    fn finds_the_flagged_field_by_name() {
        let page = json!({"data": {"issues": [{"fields": {"customFields": {
            "Story Points": {"id": "customfield_10028", "value": 2},
            "Flagged": {"id": "customfield_10026", "value": []}
        }}}]}});
        assert_eq!(flagged_id(&page).as_deref(), Some("customfield_10026"));
        assert_eq!(flagged_id(&json!({"data": {"issues": []}})), None);
    }

    #[test]
    fn parses_an_issue_with_its_relations() {
        let v = json!({"data": {"key": "LUM-7", "fields": {
            "summary": "Copy button", "description": "Add one.\n\n\u{200c}",
            "status": {"name": "Code Review", "statusCategory": {"name": "In Progress"}},
            "issuetype": {"name": "Story"}, "priority": {"name": "Unassigned"},
            "assignee": {"displayName": "Sam Rivera"}, "reporter": {"displayName": "Alex Kim"}, "labels": ["ui"],
            "parent": {"key": "LUM-1", "fields": {"summary": "Polish"}},
            "subtasks": [{"key": "LUM-8", "fields": {"summary": "Icon", "status": {"name": "Done"}}}],
            "issuelinks": [
                {"type": {"name": "Blocks", "inward": "is blocked by", "outward": "blocks"}, "inwardIssue": {"key": "LUM-2", "fields": {"summary": "API", "status": {"name": "To Do"}}}},
                {"type": {"name": "Blocks", "inward": "is blocked by", "outward": "blocks"}, "outwardIssue": {"key": "LUM-3", "fields": {"summary": "Docs"}}}
            ]
        }}});
        let i = parse_issue(&v, "https://lumen.atlassian.net").unwrap();
        assert_eq!((i.key.as_str(), i.url.as_str()), ("LUM-7", "https://lumen.atlassian.net/browse/LUM-7"));
        assert_eq!((i.status.as_str(), i.priority.clone(), i.description.as_deref()), ("Code Review", None, Some("Add one.")));
        assert_eq!((i.assignee.as_deref(), i.reporter.as_deref(), i.labels.clone()), (Some("Sam Rivera"), Some("Alex Kim"), vec!["ui".to_owned()]));
        assert_eq!(i.parent.as_ref().map(|p| (p.key.as_str(), p.status.clone())), Some(("LUM-1", None)));
        assert_eq!(i.subtasks[0].status.as_deref(), Some("Done"));
        let links: Vec<_> = i.links.iter().map(|l| (l.relation.as_str(), l.key.as_str())).collect();
        assert_eq!(links, [("is blocked by", "LUM-2"), ("blocks", "LUM-3")]);
        assert!(parse_issue(&json!({"data": {}}), "x").is_err());
    }

    #[test]
    fn comments_come_oldest_first_as_markdown() {
        let v = json!({"data": {"total": 5, "comments": [
            {"author": {"displayName": "Sam Rivera"}, "created": "2026-12-02T17:37:38.000+0000", "body": "<p>Newer <strong>one</strong></p>"},
            {"author": {"displayName": "Alex Kim"}, "created": "2026-12-01T09:00:00.000+0000", "body": "Older"},
            {"author": {}, "body": ""}
        ]}});
        let (c, total) = parse_comments(&v);
        assert_eq!(total, 5);
        assert_eq!(c.iter().map(|c| (c.author.as_str(), c.body.as_str())).collect::<Vec<_>>(), [("Alex Kim", "Older"), ("Sam Rivera", "Newer **one**")]);
        assert_eq!(c[1].created.as_deref(), Some("2026-12-02T17:37:38Z"));
    }

    #[test]
    fn last_page_has_no_token() {
        let page = json!({"data":{"isLast":true,"nextPageToken":"ignored","issues":[]}});
        assert_eq!(parse_search(&page, "x", "me").unwrap().1, None);
    }
}
