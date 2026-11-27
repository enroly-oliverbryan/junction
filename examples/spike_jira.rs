//! M0 spike: Atlassian remote MCP from Rust via rmcp.
//!
//! - OAuth 2.1 with dynamic client registration + PKCE, loopback redirect, opens the browser.
//! - Credentials cached in target/spike/atlassian-creds.json (spike only; the app will use the Keychain).
//! - Lists tools, calls the Jira tools the dashboard needs, times each call, and prints the
//!   X-RateLimit-* headers the server returns.
//!
//! cargo run --example spike_jira

use std::{
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    path::PathBuf,
    time::Instant,
};

use async_trait::async_trait;
use rmcp::{
    ServiceExt,
    model::CallToolRequestParams,
    transport::{
        AuthClient, AuthError, AuthorizationManager, AuthorizationRequest, CredentialStore,
        StoredCredentials, StreamableHttpClientTransport, auth::OAuthState,
        streamable_http_client::StreamableHttpClientTransportConfig,
    },
};
use serde_json::{Value, json};

const MCP_URL: &str = "https://mcp.atlassian.com/v2/mcp";
const REDIRECT_PORT: u16 = 47_821;
const SCOPES: &[&str] = &[
    "read:me",
    "read:account",
    "offline_access",
    "read:jira:agent-interface",
    "search:jira:agent-interface",
];

struct FileStore(PathBuf);

#[async_trait]
impl CredentialStore for FileStore {
    async fn load(&self) -> Result<Option<StoredCredentials>, AuthError> {
        match std::fs::read(&self.0) {
            Ok(b) => Ok(serde_json::from_slice(&b).ok()),
            Err(_) => Ok(None),
        }
    }
    async fn save(&self, c: StoredCredentials) -> Result<(), AuthError> {
        std::fs::create_dir_all(self.0.parent().unwrap()).ok();
        std::fs::write(&self.0, serde_json::to_vec(&c).unwrap())
            .map_err(|e| AuthError::InternalError(e.to_string()))
    }
    async fn clear(&self) -> Result<(), AuthError> {
        std::fs::remove_file(&self.0).ok();
        Ok(())
    }
}

/// Blocks until the browser hits the loopback redirect, returns the full callback URL.
fn wait_for_callback(listener: TcpListener) -> String {
    let (mut stream, _) = listener.accept().expect("accept");
    let mut line = String::new();
    BufReader::new(&stream).read_line(&mut line).unwrap();
    let path = line.split_whitespace().nth(1).unwrap_or("/").to_string();
    let body = "Junction: authorised. You can close this tab.";
    write!(
        stream,
        "HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    format!("http://127.0.0.1:{REDIRECT_PORT}{path}")
}

async fn authorize() -> Result<AuthorizationManager, Box<dyn std::error::Error>> {
    let store_path = PathBuf::from("target/spike/atlassian-creds.json");

    let mut manager = AuthorizationManager::new(MCP_URL).await?;
    manager.set_credential_store(FileStore(store_path.clone()));
    if manager.initialize_from_store().await? {
        println!("auth: reusing stored credentials");
        return Ok(manager);
    }

    let listener = TcpListener::bind(("127.0.0.1", REDIRECT_PORT))?;
    let redirect = format!("http://127.0.0.1:{REDIRECT_PORT}/callback");
    let mut state = OAuthState::Unauthorized(manager);
    state
        .start_authorization(
            AuthorizationRequest::new(&redirect)
                .with_client_name("Junction")
                .with_scopes(SCOPES.iter().copied()),
        )
        .await?;
    let url = state.get_authorization_url().await?;
    println!("auth: opening browser for consent");
    std::process::Command::new("open").arg(&url).status()?;

    let callback = tokio::task::spawn_blocking(move || wait_for_callback(listener)).await?;
    state.handle_callback_url(&callback).await?;
    println!("auth: token obtained");
    Ok(state.into_authorization_manager().ok_or("not authorized")?)
}

fn summarise(v: &Value) -> String {
    let s = v.to_string();
    if s.len() > 300 && std::env::var_os("FULL").is_none() { format!("{}… ({} bytes)", &s[..300], s.len()) } else { s }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let manager = authorize().await?;
    let token = manager.get_access_token().await?;

    // Raw initialize so we can see rate-limit headers (rmcp doesn't surface them).
    let res = reqwest::Client::new()
        .post(MCP_URL)
        .bearer_auth(&token)
        .header("accept", "application/json, text/event-stream")
        .json(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
            "protocolVersion":"2025-06-18","capabilities":{},
            "clientInfo":{"name":"junction-spike","version":"0"}}}))
        .send()
        .await?;
    println!("raw initialize: HTTP {}", res.status());
    for (k, v) in res.headers() {
        let k = k.as_str();
        if k.starts_with("x-ratelimit") || k == "retry-after" {
            println!("  {k}: {}", v.to_str().unwrap_or("?"));
        }
    }

    let client = AuthClient::new(reqwest::Client::default(), manager);
    let transport = StreamableHttpClientTransport::with_client(
        client,
        StreamableHttpClientTransportConfig::with_uri(MCP_URL),
    );
    let t = Instant::now();
    let mcp = ().serve(transport).await?;
    println!("mcp connected in {:?}: {:?}", t.elapsed(), mcp.peer_info().map(|i| i.server_info.clone()));

    let tools = mcp.list_all_tools().await?;
    let names: Vec<_> = tools.iter().map(|t| t.name.as_ref()).collect();
    println!("{} tools: {}", names.len(), names.join(", "));

    let call = |name: &'static str, args: Value| {
        let mcp = &mcp;
        async move {
            let t = Instant::now();
            let r = mcp
                .call_tool(
                    CallToolRequestParams::new(name)
                        .with_arguments(args.as_object().cloned().unwrap_or_default()),
                )
                .await;
            match &r {
                Ok(r) => println!(
                    "{name} ({:?}) error={:?}: {}",
                    t.elapsed(),
                    r.is_error,
                    summarise(&serde_json::to_value(&r.content).unwrap_or_default())
                ),
                Err(e) => println!("{name} ({:?}) FAILED: {e}", t.elapsed()),
            }
            r.ok()
        }
    };

    let resources = call("getAccessibleAtlassianResources", json!({})).await;
    let cloud_id = resources
        .as_ref()
        .and_then(|r| r.content.first())
        .and_then(|c| c.as_text())
        .and_then(|t| serde_json::from_str::<Value>(&t.text).ok())
        .and_then(|v| v["data"]["resources"][0]["cloudId"].as_str().map(String::from));
    println!("cloudId: {cloud_id:?}");

    if let Some(cloud_id) = cloud_id {
        let jql = "sprint in openSprints() AND assignee = currentUser() ORDER BY updated DESC";
        call(
            "searchJiraIssuesUsingJql",
            json!({ "cloudId": cloud_id, "jql": jql, "maxResults": 50,
                    "fields": ["summary", "status", "flagged", "customfield_10021", "updated"] }),
        )
        .await;
        // Burst to see whether a 2-minute poll pattern (a handful of calls) gets anywhere near a limit.
        let t = Instant::now();
        for i in 0..5 {
            let r = mcp
                .call_tool(
                    CallToolRequestParams::new("searchJiraIssuesUsingJql").with_arguments(
                        json!({ "cloudId": cloud_id, "jql": jql, "maxResults": 50 })
                            .as_object()
                            .cloned()
                            .unwrap(),
                    ),
                )
                .await;
            println!("burst {i}: ok={}", r.map(|r| r.is_error != Some(true)).unwrap_or(false));
        }
        println!("5 searches in {:?}", t.elapsed());
    }

    mcp.cancel().await?;
    Ok(())
}
