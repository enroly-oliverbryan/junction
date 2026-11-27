//! M0 spike: does Slack Socket Mode deliver user-scoped events (mentions, DMs, thread replies)?
//!
//! Reads SLACK_APP_TOKEN (xapp-) and SLACK_USER_TOKEN (xoxp-) from .env, connects, acks every
//! envelope and logs event metadata only (no message text).
//!
//! cargo run --example spike_slack

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    dotenvy::dotenv()?;
    let app_token = std::env::var("SLACK_APP_TOKEN")?;
    let user_token = std::env::var("SLACK_USER_TOKEN")?;
    let http = reqwest::Client::new();

    let me: Value = http
        .post("https://slack.com/api/auth.test")
        .bearer_auth(&user_token)
        .send()
        .await?
        .json()
        .await?;
    let my_id = me["user_id"].as_str().unwrap_or_default().to_string();
    println!("user token ok={} user_id={my_id}", me["ok"]);

    let open: Value = http
        .post("https://slack.com/api/apps.connections.open")
        .bearer_auth(&app_token)
        .send()
        .await?
        .json()
        .await?;
    let url = open["url"].as_str().ok_or("apps.connections.open failed")?;
    let (mut ws, _) = tokio_tungstenite::connect_async(url).await?;
    println!("socket connected, waiting for events (ctrl-c to stop)");

    while let Some(msg) = ws.next().await {
        let text = match msg? {
            Message::Text(t) => t,
            Message::Ping(p) => {
                ws.send(Message::Pong(p)).await?;
                continue;
            }
            Message::Close(c) => {
                println!("closed: {c:?}");
                break;
            }
            _ => continue,
        };
        let env: Value = serde_json::from_str(&text)?;
        if let Some(id) = env["envelope_id"].as_str() {
            ws.send(Message::text(json!({ "envelope_id": id }).to_string())).await?;
        }
        match env["type"].as_str() {
            Some("hello") => println!("hello: {}", env["num_connections"]),
            Some("disconnect") => println!("disconnect requested: {}", env["reason"]),
            Some("events_api") => {
                let e = &env["payload"]["event"];
                let body = e["text"].as_str().unwrap_or_default();
                println!(
                    "event type={} subtype={} channel_type={} channel={} from_me={} mentions_me={} thread={} is_reply={} authorizations={}",
                    e["type"],
                    e["subtype"],
                    e["channel_type"],
                    e["channel"],
                    e["user"].as_str() == Some(&my_id),
                    body.contains(&format!("<@{my_id}>")),
                    e["thread_ts"].is_string(),
                    e["thread_ts"].is_string() && e["thread_ts"] != e["ts"],
                    env["payload"]["authorizations"]
                        .as_array()
                        .map(|a| a.len())
                        .unwrap_or(0),
                );
            }
            other => println!("other envelope: {other:?}"),
        }
    }
    Ok(())
}
