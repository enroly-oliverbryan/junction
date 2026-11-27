//! Jira via Atlassian's remote MCP server (the same host Claude uses). OAuth 2.1 with dynamic
//! client registration and PKCE; the token set lives in the Keychain.

use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use rmcp::{
    RoleClient, ServiceExt,
    model::CallToolRequestParams,
    service::RunningService,
    transport::{
        AuthClient, AuthError, AuthorizationManager, AuthorizationRequest, CredentialStore, StoredCredentials,
        StreamableHttpClientTransport, auth::OAuthState, streamable_http_client::StreamableHttpClientTransportConfig,
    },
};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::model::Ticket;

const MCP_URL: &str = "https://mcp.atlassian.com/v2/mcp";
const KEYCHAIN_SERVICE: &str = "dev.junction.atlassian-mcp";
/// Fixed so the redirect URI registered with the client stays valid across launches.
const REDIRECT_PORT: u16 = 47_821;
const SCOPES: &[&str] =
    &["read:me", "read:account", "offline_access", "read:jira:agent-interface", "search:jira:agent-interface"];
const FLAGGED_FIELD: &str = "customfield_10026";
/// Current-sprint ENROLY tickets assigned to me, or named by a pull request I'm involved in, that
/// aren't done (or went done today). Keys come from `model::ticket_keys`, so they are always
/// `ENROLY-<digits>`; Jira ignores keys that don't exist.
pub fn jql(involved: &[String]) -> String {
    let who = if involved.is_empty() {
        "assignee = currentUser()".to_string()
    } else {
        format!("(assignee = currentUser() OR key in ({}))", involved.iter().take(100).cloned().collect::<Vec<_>>().join(", "))
    };
    format!(
        "project = ENROLY AND sprint in openSprints() AND {who} \
         AND (statusCategory != Done OR statusCategoryChangedDate >= startOfDay()) ORDER BY updated DESC"
    )
}

pub type Error = Box<dyn std::error::Error + Send + Sync>;

/// rmcp credential store backed by the platform credential store (Keychain on macOS).
///
/// rmcp loads credentials on every request, and each Keychain read of an item can prompt (debug
/// builds are re-signed on every build, so "Always Allow" doesn't carry over). So the Keychain is
/// read once per process and written only when the token set changes; the copy in memory serves
/// the rest.
struct KeychainStore;

/// `None`: not read yet. `Some(None)`: read, nothing stored.
static CACHE: std::sync::Mutex<Option<Option<Vec<u8>>>> = std::sync::Mutex::new(None);

fn keychain_err(e: impl std::fmt::Display) -> AuthError {
    AuthError::CredentialStoreError(e.to_string())
}

#[async_trait]
impl CredentialStore for KeychainStore {
    async fn load(&self) -> Result<Option<StoredCredentials>, AuthError> {
        let mut cache = CACHE.lock().unwrap_or_else(|p| p.into_inner());
        if cache.is_none() {
            let found = rune::credentials::Credentials::system().read(KEYCHAIN_SERVICE).map_err(keychain_err)?;
            *cache = Some(found.map(|c| c.secret().to_vec()));
        }
        Ok(cache.as_ref().and_then(|c| c.as_deref()).and_then(|b| serde_json::from_slice(b).ok()))
    }

    async fn save(&self, creds: StoredCredentials) -> Result<(), AuthError> {
        let bytes = serde_json::to_vec(&creds).map_err(|e| AuthError::InternalError(e.to_string()))?;
        let mut cache = CACHE.lock().unwrap_or_else(|p| p.into_inner());
        if cache.as_ref().and_then(|c| c.as_deref()) == Some(bytes.as_slice()) {
            return Ok(());
        }
        rune::credentials::Credentials::system().write(KEYCHAIN_SERVICE, "oauth", &bytes).map_err(keychain_err)?;
        *cache = Some(Some(bytes));
        Ok(())
    }

    async fn clear(&self) -> Result<(), AuthError> {
        rune::credentials::Credentials::system().delete(KEYCHAIN_SERVICE).map_err(keychain_err)?;
        *CACHE.lock().unwrap_or_else(|p| p.into_inner()) = Some(None);
        Ok(())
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
    let url = state.get_authorization_url().await?;
    std::process::Command::new("open").arg(&url).status()?;

    let callback = tokio::time::timeout(Duration::from_secs(300), wait_for_callback(listener))
        .await
        .map_err(|_| "sign-in timed out")??;
    state.handle_callback_url(&callback).await?;
    Ok(state.into_authorization_manager().ok_or("sign-in did not complete")?)
}

/// Serves the loopback redirect. Ignores anything that isn't `/callback` (a favicon request, say).
async fn wait_for_callback(listener: tokio::net::TcpListener) -> Result<String, Error> {
    loop {
        let (mut stream, _) = listener.accept().await?;
        let mut buf = vec![0u8; 8192];
        let n = stream.read(&mut buf).await?;
        let head = String::from_utf8_lossy(&buf[..n]);
        let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
        let ok = path.starts_with("/callback");
        let body = if ok { "Junction is connected to Jira. You can close this tab." } else { "Not found" };
        let status = if ok { "200 OK" } else { "404 Not Found" };
        let resp =
            format!("HTTP/1.1 {status}\r\ncontent-type: text/plain\r\ncontent-length: {}\r\n\r\n{body}", body.len());
        let _ = stream.write_all(resp.as_bytes()).await;
        if ok {
            return Ok(format!("http://127.0.0.1:{REDIRECT_PORT}{path}"));
        }
    }
}

/// A connected MCP session plus the Jira site it reads.
pub struct Jira {
    mcp: RunningService<RoleClient, ()>,
    cloud_id: String,
    site_url: String,
    /// My Atlassian account id, to tell my tickets from ones I'm only involved in.
    me: String,
}

impl Jira {
    pub async fn connect(session: AuthorizationManager) -> Result<Jira, Error> {
        let client = AuthClient::new(reqwest::Client::default(), session);
        let transport =
            StreamableHttpClientTransport::with_client(client, StreamableHttpClientTransportConfig::with_uri(MCP_URL));
        let mcp = ().serve(transport).await?;
        let resources = call(&mcp, "getAccessibleAtlassianResources", json!({})).await?;
        let site = resources["data"]["resources"]
            .as_array()
            .and_then(|a| a.iter().find(|r| r["url"].as_str().is_some_and(|u| u.contains("enroly"))).or(a.first()))
            .ok_or("no accessible Atlassian site")?;
        let me = call(&mcp, "atlassianUserInfo", json!({})).await?["data"]["accountId"]
            .as_str()
            .ok_or("atlassianUserInfo has no accountId")?
            .to_string();
        Ok(Jira {
            me,
            cloud_id: site["cloudId"].as_str().ok_or("site has no cloudId")?.to_string(),
            site_url: site["url"].as_str().unwrap_or("https://enroly.atlassian.net").trim_end_matches('/').to_string(),
            mcp,
        })
    }

    pub async fn tickets(&self, involved: &[String]) -> Result<Vec<Ticket>, Error> {
        let jql = jql(involved);
        let mut out = Vec::new();
        let mut page_token: Option<String> = None;
        loop {
            let mut args = json!({
                "cloudId": self.cloud_id,
                "jql": jql,
                "maxResults": 100,
                // `full` keeps the assignee's account id.
                "view": "full",
                "fields": ["summary", "status", "updated", "issuetype", "priority", "assignee", FLAGGED_FIELD],
            });
            if let Some(t) = &page_token {
                args["nextPageToken"] = json!(t);
            }
            let page = call(&self.mcp, "searchJiraIssuesUsingJql", args).await?;
            let (tickets, next) = parse_search(&page, &self.site_url, &self.me)?;
            out.extend(tickets);
            match next {
                Some(t) if out.len() < 1000 => page_token = Some(t),
                _ => return Ok(out),
            }
        }
    }
}

/// Calls a tool and parses its first text block as JSON.
async fn call(mcp: &RunningService<RoleClient, ()>, name: &'static str, args: Value) -> Result<Value, Error> {
    let params = CallToolRequestParams::new(name).with_arguments(args.as_object().cloned().unwrap_or_default());
    let res = mcp.call_tool(params).await?;
    let text = res.content.first().and_then(|c| c.as_text()).map(|t| t.text.clone()).unwrap_or_default();
    if res.is_error == Some(true) {
        return Err(format!("{name}: {}", text.chars().take(200).collect::<String>()).into());
    }
    Ok(serde_json::from_str(&text)?)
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
            let flagged = f["customFields"]
                .as_object()
                .into_iter()
                .flat_map(|m| m.values())
                .find(|v| v["id"] == FLAGGED_FIELD)
                .and_then(|v| v["value"].as_array())
                .is_some_and(|a| !a.is_empty());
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
                key,
            })
        })
        .collect();
    let next = if data["isLast"].as_bool() == Some(false) { data["nextPageToken"].as_str().map(String::from) } else { None };
    Ok((tickets, next))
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
    fn jql_includes_involved_keys() {
        assert!(jql(&[]).contains("AND assignee = currentUser() AND"));
        let q = jql(&["ENROLY-1".into(), "ENROLY-2".into()]);
        assert!(q.contains("(assignee = currentUser() OR key in (ENROLY-1, ENROLY-2))"));
    }

    #[test]
    fn last_page_has_no_token() {
        let page = json!({"data":{"isLast":true,"nextPageToken":"ignored","issues":[]}});
        assert_eq!(parse_search(&page, "x", "me").unwrap().1, None);
    }
}
