//! Google Calendar: today's events on the primary calendar. OAuth 2.0 desktop flow (loopback
//! redirect + PKCE); the refresh token lives in the Keychain, the access token in memory.
//!
//! Each user brings their own OAuth client (a "Desktop app" client in Google Cloud), entered in
//! setup and kept in the Keychain. `GOOGLE_CLIENT_ID` and `GOOGLE_CLIENT_SECRET` in the
//! environment override it, for development. A desktop client's secret isn't confidential
//! (Google says so), but it stays out of the repo.

use chrono::{DateTime, Duration, Local, NaiveDate, TimeZone, Utc};
use oauth2::{CsrfToken, PkceCodeChallenge};
use serde_json::Value;

use super::oauth::{self, Error};
use crate::model::CalEvent;

const KEYCHAIN_SERVICE: &str = "dev.junction.google";
const CLIENT_SERVICE: &str = "dev.junction.google-client";
const AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const SCOPE: &str = "https://www.googleapis.com/auth/calendar.events.readonly";

#[derive(Clone)]
struct Client {
    id: String,
    secret: String,
}

/// The OAuth client: the environment's, else the one saved in setup.
fn client() -> Result<Client, Error> {
    let get = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
    if let (Some(id), Some(secret)) = (get("GOOGLE_CLIENT_ID"), get("GOOGLE_CLIENT_SECRET")) {
        return Ok(Client { id, secret });
    }
    let bytes = oauth::read_secret(CLIENT_SERVICE)?.ok_or(NOT_CONFIGURED)?;
    let v: Value = serde_json::from_slice(&bytes)?;
    match (v["id"].as_str(), v["secret"].as_str()) {
        (Some(id), Some(secret)) => Ok(Client { id: id.into(), secret: secret.into() }),
        _ => Err(NOT_CONFIGURED.into()),
    }
}

/// The client ID in use, if there is one (for setup to show).
pub fn client_id() -> Option<String> {
    client().ok().map(|c| c.id)
}

/// Saves the OAuth client from setup. A different client can't use the old refresh token, so
/// that goes too. True when a sign-in is still stored (the same client was saved again).
pub fn save_client(id: &str, secret: &str) -> Result<bool, Error> {
    let (id, secret) = (id.trim(), secret.trim());
    if !id.ends_with(".apps.googleusercontent.com") {
        return Err("the client ID ends in .apps.googleusercontent.com".into());
    }
    if secret.is_empty() {
        return Err("the client secret is empty".into());
    }
    if client().is_ok_and(|c| c.id != id) {
        // Nothing stored is fine too.
        let _ = oauth::delete_secret(KEYCHAIN_SERVICE);
    }
    oauth::write_secret(CLIENT_SERVICE, "client", serde_json::json!({ "id": id, "secret": secret }).to_string().as_bytes())?;
    Ok(oauth::read_secret(KEYCHAIN_SERVICE)?.is_some())
}

/// The error when Google no longer takes the stored grant (revoked, or expired): only a new
/// sign-in helps.
pub const SIGN_IN_EXPIRED: &str = "sign-in expired, connect Google Calendar again";

/// The error text when there's no OAuth client; the UI shows setup help for it.
pub const NOT_CONFIGURED: &str = "Calendar needs a Google OAuth client: add it in Settings";

pub struct Calendar {
    http: reqwest::Client,
    client: Client,
    refresh_token: String,
    /// Access token and when it expires (unix seconds).
    access: Option<(String, i64)>,
}

impl Calendar {
    /// The stored session, if there is one. `None` means the user has to sign in.
    pub fn stored() -> Result<Option<Calendar>, Error> {
        let client = client()?;
        let Some(bytes) = oauth::read_secret(KEYCHAIN_SERVICE)? else { return Ok(None) };
        let v: Value = serde_json::from_slice(&bytes)?;
        let Some(refresh_token) = v["refresh_token"].as_str() else { return Ok(None) };
        Ok(Some(Calendar { http: super::http(), client, refresh_token: refresh_token.to_string(), access: None }))
    }

    /// Interactive sign-in: opens the browser and waits (up to five minutes) for the redirect.
    pub async fn sign_in() -> Result<Calendar, Error> {
        let client = client()?;
        // Google's desktop clients accept a loopback redirect on any port.
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let redirect = format!("http://127.0.0.1:{}/callback", listener.local_addr()?.port());
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let state = CsrfToken::new_random();
        let url = reqwest::Url::parse_with_params(
            AUTH_URL,
            &[
                ("client_id", client.id.as_str()),
                ("redirect_uri", &redirect),
                ("response_type", "code"),
                ("scope", SCOPE),
                ("code_challenge", challenge.as_str()),
                ("code_challenge_method", "S256"),
                ("state", state.secret()),
                // A refresh token every time, even if Junction was authorised before.
                ("access_type", "offline"),
                ("prompt", "consent"),
            ],
        )?;
        oauth::open_browser(url.as_str())?;
        let callback = oauth::wait_for_callback(listener, "Google Calendar").await?;
        if oauth::query_param(&callback, "state").as_deref() != Some(state.secret().as_str()) {
            return Err("sign-in state mismatch".into());
        }
        if let Some(err) = oauth::query_param(&callback, "error") {
            return Err(format!("sign-in refused: {err}").into());
        }
        let code = oauth::query_param(&callback, "code").ok_or("sign-in returned no code")?;

        let http = super::http();
        let res = http
            .post(TOKEN_URL)
            .form(&[
                ("client_id", client.id.as_str()),
                ("client_secret", client.secret.as_str()),
                ("code", code.as_str()),
                ("code_verifier", verifier.secret().as_str()),
                ("grant_type", "authorization_code"),
                ("redirect_uri", redirect.as_str()),
            ])
            .send()
            .await?;
        let res = token_response(res).await?;
        let refresh_token = res["refresh_token"].as_str().ok_or_else(|| token_error(&res))?.to_string();
        oauth::write_secret(KEYCHAIN_SERVICE, "oauth", serde_json::json!({ "refresh_token": refresh_token }).to_string().as_bytes())?;
        let access = access_from(&res);
        Ok(Calendar { http, client, refresh_token, access })
    }

    async fn access_token(&mut self) -> Result<String, Error> {
        let now = Utc::now().timestamp();
        if let Some((token, expires)) = &self.access
            && *expires > now + 60
        {
            return Ok(token.clone());
        }
        let res = self
            .http
            .post(TOKEN_URL)
            .form(&[
                ("client_id", self.client.id.as_str()),
                ("client_secret", self.client.secret.as_str()),
                ("refresh_token", self.refresh_token.as_str()),
                ("grant_type", "refresh_token"),
            ])
            .send()
            .await?;
        let res = token_response(res).await?;
        self.access = access_from(&res);
        self.access.as_ref().map(|(t, _)| t.clone()).ok_or_else(|| token_error(&res))
    }

    /// Today's events on the primary calendar, in local time.
    pub async fn today(&mut self) -> Result<Vec<CalEvent>, Error> {
        let token = self.access_token().await?;
        let (start, end) = local_day(Local::now().date_naive());
        let mut events = Vec::new();
        let mut page: Option<String> = None;
        // A day rarely needs a second page of 100; five is plenty.
        for _ in 0..5 {
            let mut query = vec![
                ("timeMin", start.to_rfc3339()),
                ("timeMax", end.to_rfc3339()),
                ("singleEvents", "true".into()),
                ("orderBy", "startTime".into()),
                ("maxResults", "100".into()),
            ];
            if let Some(p) = page.take() {
                query.push(("pageToken", p));
            }
            let res = self.http.get("https://www.googleapis.com/calendar/v3/calendars/primary/events").bearer_auth(&token).query(&query).send().await?;
            let status = res.status();
            let body = res.text().await?;
            let v: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            if !status.is_success() {
                // A revoked grant shows up here as 401; the next sync refreshes the access token.
                self.access = None;
                return Err(format!("HTTP {status}: {}", v["error"]["message"].as_str().unwrap_or("")).into());
            }
            events.extend(parse_events(&v));
            match v["nextPageToken"].as_str() {
                Some(t) => page = Some(t.to_owned()),
                None => break,
            }
        }
        Ok(events)
    }
}

/// A token endpoint's answer as JSON. Google answers errors as JSON too (`token_error` reads
/// them); anything else (a proxy's HTML page) says its status instead of a parse error.
async fn token_response(res: reqwest::Response) -> Result<Value, Error> {
    let status = res.status();
    let body = res.text().await?;
    serde_json::from_str(&body).map_err(|_| format!("Google's token endpoint answered HTTP {status} without JSON").into())
}

fn access_from(res: &Value) -> Option<(String, i64)> {
    let token = res["access_token"].as_str()?.to_string();
    let expires_in = res["expires_in"].as_i64().unwrap_or(3600);
    Some((token, Utc::now().timestamp() + expires_in))
}

fn token_error(res: &Value) -> Error {
    let msg = res["error_description"].as_str().or(res["error"].as_str()).unwrap_or("token request failed");
    if res["error"] == "invalid_grant" {
        return SIGN_IN_EXPIRED.into();
    }
    msg.to_string().into()
}

/// Local midnight to the next local midnight.
fn local_day(day: NaiveDate) -> (DateTime<Local>, DateTime<Local>) {
    let at = |d: NaiveDate| Local.from_local_datetime(&d.and_hms_opt(0, 0, 0).expect("midnight")).earliest().expect("local midnight");
    (at(day), at(day + Duration::days(1)))
}

/// `events.list` items into events. Skips cancelled events and working-location entries.
pub fn parse_events(v: &Value) -> Vec<CalEvent> {
    v["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|i| i["status"] != "cancelled" && i["eventType"] != "workingLocation")
        .filter_map(|i| {
            let (start, all_day) = when(&i["start"])?;
            let (end, _) = when(&i["end"])?;
            let declined = i["attendees"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|a| a["self"] == true && a["responseStatus"] == "declined");
            Some(CalEvent {
                id: i["id"].as_str()?.to_string(),
                title: i["summary"].as_str().unwrap_or("(No title)").to_string(),
                start,
                end,
                all_day,
                join_url: join_url(i),
                url: i["htmlLink"].as_str().unwrap_or_default().to_string(),
                declined,
            })
        })
        .collect()
}

/// `{ "dateTime": ... }` or an all-day `{ "date": "YYYY-MM-DD" }` (local midnight).
fn when(v: &Value) -> Option<(i64, bool)> {
    if let Some(dt) = v["dateTime"].as_str() {
        return Some((DateTime::parse_from_rfc3339(dt).ok()?.timestamp(), false));
    }
    let date = NaiveDate::parse_from_str(v["date"].as_str()?, "%Y-%m-%d").ok()?;
    Some((local_day(date).0.timestamp(), true))
}

/// Meet link, else the conference's video entry point, else a Zoom / Meet / Teams link in the
/// location or description.
fn join_url(i: &Value) -> Option<String> {
    if let Some(u) = i["hangoutLink"].as_str() {
        return Some(u.to_string());
    }
    let video = i["conferenceData"]["entryPoints"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|e| e["entryPointType"] == "video")
        .and_then(|e| e["uri"].as_str());
    if let Some(u) = video {
        return Some(u.to_string());
    }
    [i["location"].as_str(), i["description"].as_str()].into_iter().flatten().find_map(meeting_link)
}

fn meeting_link(text: &str) -> Option<String> {
    text.split(|c: char| c.is_whitespace() || matches!(c, '"' | '<' | '>' | '(' | ')'))
        .filter(|w| w.starts_with("https://"))
        .find(|w| ["zoom.us/", "meet.google.com/", "teams.microsoft.com/"].iter().any(|h| w.contains(h)))
        .map(|w| w.trim_end_matches(['.', ',', ';']).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_events() {
        let v = json!({"items": [
            {"id": "a", "summary": "Standup", "status": "confirmed", "htmlLink": "https://calendar.google.com/a",
             "start": {"dateTime": "2026-11-27T09:30:00Z"}, "end": {"dateTime": "2026-11-27T09:45:00Z"},
             "hangoutLink": "https://meet.google.com/abc-defg-hij"},
            {"id": "b", "summary": "1:1", "start": {"dateTime": "2026-11-27T14:00:00Z"}, "end": {"dateTime": "2026-11-27T14:30:00Z"},
             "location": "https://enroly.zoom.us/j/123?pwd=x.", "attendees": [{"self": true, "responseStatus": "declined"}]},
            {"id": "c", "summary": "Office", "eventType": "workingLocation", "start": {"date": "2026-11-27"}, "end": {"date": "2026-11-28"}},
            {"id": "d", "status": "cancelled", "start": {"dateTime": "2026-11-27T15:00:00Z"}, "end": {"dateTime": "2026-11-27T16:00:00Z"}},
            {"id": "e", "summary": "Holiday", "start": {"date": "2026-11-27"}, "end": {"date": "2026-11-28"},
             "conferenceData": {"entryPoints": [{"entryPointType": "phone", "uri": "tel:+44"}, {"entryPointType": "video", "uri": "https://teams.microsoft.com/l/x"}]}}
        ]});
        let e = parse_events(&v);
        assert_eq!(e.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["a", "b", "e"]);
        assert_eq!(e[0].join_url.as_deref(), Some("https://meet.google.com/abc-defg-hij"));
        assert_eq!(e[0].end - e[0].start, 15 * 60);
        assert_eq!(e[1].join_url.as_deref(), Some("https://enroly.zoom.us/j/123?pwd=x"));
        assert!(e[1].declined);
        assert!(e[2].all_day);
        assert_eq!(e[2].end - e[2].start, 86_400);
        assert_eq!(e[2].join_url.as_deref(), Some("https://teams.microsoft.com/l/x"));
    }

    /// Signs in if needed and fetches today: `cargo test live_google -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_google() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let events = rt.block_on(async {
            let mut cal = match Calendar::stored().unwrap() {
                Some(c) => c,
                None => Calendar::sign_in().await.unwrap(),
            };
            cal.today().await.unwrap()
        });
        println!("{} events today", events.len());
        for e in &events {
            println!(
                "{} {}min all_day={} declined={} join={}",
                chrono::DateTime::from_timestamp(e.start, 0).unwrap().with_timezone(&Local).format("%H:%M"),
                (e.end - e.start) / 60,
                e.all_day,
                e.declined,
                e.join_url.as_deref().map(|u| u.split('/').nth(2).unwrap_or("?")).unwrap_or("-"),
            );
        }
    }

    #[test]
    fn events_without_an_id_or_a_time_are_skipped_and_all_day_ones_read() {
        let v = json!({"items": [
            {"summary": "No id", "start": {"dateTime": "2026-11-27T10:00:00Z"}, "end": {"dateTime": "2026-11-27T11:00:00Z"}},
            {"id": "no-end", "summary": "No end", "start": {"dateTime": "2026-11-27T10:00:00Z"}},
            {"id": "day", "summary": "Offsite", "start": {"date": "2026-11-27"}, "end": {"date": "2026-11-28"}},
        ]});
        let events = parse_events(&v);
        assert_eq!(events.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["day"]);
        assert!(events[0].all_day);
        assert!(events[0].end > events[0].start);
    }

    #[test]
    fn token_answers() {
        let ok = json!({"access_token": "tok", "expires_in": 120});
        let (token, expires) = access_from(&ok).unwrap();
        assert_eq!(token, "tok");
        assert!(expires > Utc::now().timestamp() + 100);
        assert_eq!(access_from(&json!({"error": "invalid_grant"})), None);
        assert_eq!(token_error(&json!({"error": "invalid_grant"})).to_string(), SIGN_IN_EXPIRED);
        assert_eq!(token_error(&json!({"error": "invalid_client", "error_description": "Unauthorized"})).to_string(), "Unauthorized");
    }

    #[test]
    fn meeting_links_in_text() {
        assert_eq!(meeting_link("Join: <https://meet.google.com/x-y-z>").as_deref(), Some("https://meet.google.com/x-y-z"));
        assert_eq!(meeting_link("Room 4, https://example.com/notes"), None);
    }
}
