//! Usage limits of the Claude and ChatGPT plans behind Claude Code and Codex: each window's share
//! used and when it resets, as T3 Code reads them (`apps/server/src/provider/claudeUsageLimits.ts`,
//! `codexUsageLimits.ts`; the countdown from `packages/shared/src/usageLimits.ts`).
//!
//! Neither sends a prompt. Claude Code is started as the Agent SDK starts it (`stream-json` in
//! and out), initialised, and asked `get_usage`; Codex's `app-server` is initialised and asked
//! `account/rateLimits/read`. Both answer in well under a second.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::shell_env;

/// How long a probe gets, start to answer.
const PROBE_TIMEOUT: Duration = Duration::from_secs(20);
/// Codex runs git (and ssh) for its plugin marketplaces as it starts and exits without waiting
/// for them; it gets this long to finish before it's stopped (T3's `CODEX_STARTUP_WORK_GRACE`).
const CODEX_EXIT_GRACE: Duration = Duration::from_secs(60);
const SESSION_MINS: u32 = 5 * 60;
const WEEK_MINS: u32 = 7 * 24 * 60;
const MONTH_MINS: u32 = 30 * 24 * 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Claude,
    Codex,
}

impl Provider {
    pub const ALL: [Provider; 2] = [Provider::Claude, Provider::Codex];

    pub fn label(self) -> &'static str {
        match self {
            Provider::Claude => "Claude Code",
            Provider::Codex => "Codex",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Provider::Claude => "claude",
            Provider::Codex => "codex",
        }
    }

    /// Where each installer puts its CLI, relative to home, besides PATH and Homebrew.
    fn installs(self) -> &'static [&'static str] {
        match self {
            Provider::Claude => &[".local/bin/claude", ".claude/local/claude"],
            Provider::Codex => &[".local/bin/codex", ".bun/bin/codex"],
        }
    }
}

/// One allowance window.
#[derive(Clone, Debug, PartialEq)]
pub struct Window {
    pub id: String,
    pub label: String,
    /// 0 to 100.
    pub used_percent: f64,
    /// Unix ms.
    pub resets_at: Option<i64>,
    pub duration_mins: Option<u32>,
}

impl Window {
    /// The share left, rounded: what the bar shows.
    pub fn remaining(&self) -> u32 {
        (100.0 - self.used_percent.clamp(0.0, 100.0)).round() as u32
    }

    /// "resets in 2h 14m", "resets in 3d 4h", "resets now".
    pub fn resets_in(&self, now: i64) -> Option<String> {
        let at = self.resets_at?;
        Some(if at <= now {
            "resets now".into()
        } else if at - now < 60_000 {
            "resets momentarily".into()
        } else {
            format!("resets in {}", duration(at - now))
        })
    }
}

/// `3d 4h`, `2h 14m` or `9m` (T3's `formatDuration`).
pub fn duration(ms: i64) -> String {
    let m = ms.max(0) / 60_000;
    let (days, hours, minutes) = (m / 1440, m % 1440 / 60, m % 60);
    if days > 0 {
        format!("{days}d {hours}h")
    } else if hours > 0 {
        format!("{hours}h {minutes}m")
    } else {
        format!("{minutes}m")
    }
}

/// A provider's limits as last read.
#[derive(Clone, Debug, PartialEq)]
pub struct Limits {
    pub windows: Vec<Window>,
    /// The plan, as the CLI names it ("Team", "Plus").
    pub plan: Option<String>,
    /// Unix ms.
    pub checked_at: i64,
    /// Why there are no windows, when there's a reason to give.
    pub note: Option<String>,
    /// Codex's free resets of every window, unspent.
    pub reset_credits: u32,
}

/// Reads `p`'s limits from its CLI. Blocking (about a second): run it off the UI thread.
pub fn read(p: Provider) -> Result<Limits, String> {
    let cli = shell_env::find_cli(p.key(), shell_env::path().as_deref(), p.installs())
        .ok_or_else(|| format!("the {} CLI isn't installed", p.key()))?;
    let now = chrono::Utc::now().timestamp_millis();
    match p {
        Provider::Claude => claude(&cli, now),
        Provider::Codex => codex(&cli, now),
    }
}

/// A CLI speaking JSON lines on stdin and stdout.
struct Lines {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: mpsc::Receiver<String>,
    stderr: Arc<Mutex<Vec<String>>>,
    deadline: Instant,
}

impl Lines {
    fn spawn(mut cmd: Command) -> Result<Lines, String> {
        let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
        let (tx, lines) = mpsc::channel();
        let stdout = child.stdout.take().ok_or("no stdout")?;
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let stderr = Arc::new(Mutex::new(Vec::new()));
        let (err_out, err_in) = (stderr.clone(), child.stderr.take().ok_or("no stderr")?);
        std::thread::spawn(move || {
            for line in BufReader::new(err_in).lines().map_while(Result::ok) {
                let mut tail = err_out.lock().unwrap_or_else(|e| e.into_inner());
                tail.push(line);
                let excess = tail.len().saturating_sub(20);
                tail.drain(..excess);
            }
        });
        Ok(Lines { stdin: child.stdin.take(), child, lines, stderr, deadline: Instant::now() + PROBE_TIMEOUT })
    }

    fn send(&mut self, v: &Value) -> Result<(), String> {
        let stdin = self.stdin.as_mut().ok_or("stdin closed")?;
        writeln!(stdin, "{v}").and_then(|()| stdin.flush()).map_err(|e| format!("writing to it: {e}"))
    }

    /// The next message `pick` takes, skipping the rest.
    fn until(&mut self, pick: impl Fn(&Value) -> bool) -> Result<Value, String> {
        loop {
            let left = self.deadline.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(line) => match serde_json::from_str::<Value>(&line) {
                    Ok(v) if pick(&v) => return Ok(v),
                    _ => {}
                },
                Err(mpsc::RecvTimeoutError::Timeout) => return Err(format!("it didn't answer within {}s", PROBE_TIMEOUT.as_secs())),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    let tail = self.stderr.lock().unwrap_or_else(|e| e.into_inner()).iter().rev().find(|l| !l.trim().is_empty()).cloned();
                    return Err(match tail {
                        Some(t) => format!("it exited: {}", t.trim()),
                        None => "it exited without answering".into(),
                    });
                }
            }
        }
    }

    /// Closes its stdin and stops it after `grace` if it hasn't gone by then (reaped either way).
    fn finish(mut self, grace: Duration) {
        drop(self.stdin.take());
        std::thread::spawn(move || {
            let until = Instant::now() + grace;
            while Instant::now() < until {
                if let Ok(Some(_)) = self.child.try_wait() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(250));
            }
            let _ = self.child.kill();
            let _ = self.child.wait();
        });
    }
}

/// Claude Code as T3's capabilities probe starts it (`buildClaudeCapabilitiesProbeQueryOptions`):
/// no session saved, user settings only with hooks off, no MCP servers, no IDE.
fn claude(cli: &Path, now: i64) -> Result<Limits, String> {
    let mut cmd = shell_env::command(cli);
    cmd.args([
        "--output-format",
        "stream-json",
        "--verbose",
        "--input-format",
        "stream-json",
        "--no-session-persistence",
        "--setting-sources",
        "user",
        "--settings",
        r#"{"disableAllHooks":true}"#,
        "--mcp-config",
        r#"{"mcpServers":{}}"#,
        "--strict-mcp-config",
    ])
    .envs([
        ("CLAUDE_CODE_ENTRYPOINT", "sdk-ts"),
        ("ENABLE_CLAUDEAI_MCP_SERVERS", "false"),
        ("CLAUDE_CODE_AUTO_CONNECT_IDE", "0"),
        ("CLAUDE_CODE_IDE_SKIP_AUTO_INSTALL", "1"),
    ]);
    let mut p = Lines::spawn(cmd).map_err(|e| format!("running {}: {e}", cli.display()))?;
    let answer = |p: &mut Lines, id: &str, request: Value| -> Result<Value, String> {
        p.send(&json!({"type": "control_request", "request_id": id, "request": request}))?;
        let r = p.until(|v| v["type"] == "control_response" && v["response"]["request_id"] == id)?;
        let r = &r["response"];
        match r["subtype"].as_str() {
            Some("success") => Ok(r["response"].clone()),
            _ => Err(r["error"].as_str().unwrap_or("it refused the request").to_owned()),
        }
    };
    let usage = answer(&mut p, "init", json!({"subtype": "initialize"}))
        .and_then(|_| answer(&mut p, "usage", json!({"subtype": "get_usage", "skip_behaviors": true})));
    p.finish(Duration::ZERO);
    Ok(claude_limits(&usage?, now))
}

/// `get_usage`'s answer (T3's `claudeUsageResponseToLimits`): the session and weekly windows,
/// any model's own weekly allowance, and the month's extra-usage spend when it's on.
fn claude_limits(r: &Value, now: i64) -> Limits {
    let plan = r["subscription_type"].as_str().map(title);
    let rl = &r["rate_limits"];
    let mut limits = Limits { windows: Vec::new(), plan, checked_at: now, note: None, reset_credits: 0 };
    if r["rate_limits_available"] != true || !rl.is_object() {
        limits.note = Some(if r["rate_limits_available"] == false {
            "No plan limits: Claude Code is signed in with an API key or a cloud provider.".into()
        } else {
            "Claude Code didn't report its limits.".into()
        });
        return limits;
    }
    for (id, label, mins) in [("five_hour", "Session", SESSION_MINS), ("seven_day", "Weekly", WEEK_MINS)] {
        if let Some(used) = rl[id]["utilization"].as_f64() {
            limits.windows.push(Window { id: id.into(), label: label.into(), used_percent: used.clamp(0.0, 100.0), resets_at: iso_ms(&rl[id]["resets_at"]), duration_mins: Some(mins) });
        }
    }
    // A model's own weekly allowance: `model_scoped`, as T3 reads it, or (as this CLI reports
    // it) a `weekly_scoped` entry of `limits`.
    let entries = |key: &str| rl[key].as_array().cloned().unwrap_or_default();
    let mut scoped: Vec<(String, f64, Option<i64>)> = entries("model_scoped")
        .iter()
        .filter_map(|e| Some((e["display_name"].as_str()?.to_owned(), e["utilization"].as_f64()?, iso_ms(&e["resets_at"]))))
        .collect();
    if scoped.is_empty() {
        scoped = entries("limits")
            .iter()
            .filter(|e| e["kind"] == "weekly_scoped")
            .filter_map(|e| Some((e["scope"]["model"]["display_name"].as_str()?.to_owned(), e["percent"].as_f64()?, iso_ms(&e["resets_at"]))))
            .collect();
    }
    for (name, used, resets_at) in scoped {
        let token: String = name.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
        limits.windows.push(Window { id: format!("seven_day_{token}"), label: format!("Weekly · {name}"), used_percent: used.clamp(0.0, 100.0), resets_at, duration_mins: Some(WEEK_MINS) });
    }
    if let Some(used) = spend_percent(rl) {
        limits.windows.push(Window { id: "monthly_spend".into(), label: "Monthly spend".into(), used_percent: used, resets_at: None, duration_mins: None });
    }
    limits
}

/// The month's spend against its budget (T3's `readSpendPercent`): `spend` when its amounts are
/// in one currency and scale, else `extra_usage`.
fn spend_percent(rl: &Value) -> Option<f64> {
    let ratio = |used: Option<f64>, limit: Option<f64>| match (used, limit) {
        (Some(u), Some(l)) if u >= 0.0 && l > 0.0 => Some((u / l * 100.0).clamp(0.0, 100.0)),
        _ => None,
    };
    let spend = &rl["spend"];
    let (used, limit) = (&spend["used"], &spend["limit"]);
    let currency = used["currency"].as_str().map(str::trim).filter(|c| !c.is_empty());
    if spend["enabled"] == true
        && currency.is_some()
        && currency == limit["currency"].as_str().map(str::trim)
        && used["exponent"] == limit["exponent"]
        && let Some(p) = ratio(used["amount_minor"].as_f64(), limit["amount_minor"].as_f64())
    {
        return Some(p);
    }
    let extra = &rl["extra_usage"];
    if extra["is_enabled"] != true {
        return None;
    }
    ratio(extra["used_credits"].as_f64(), extra["monthly_limit"].as_f64())
        .or_else(|| extra["utilization"].as_f64().filter(|u| *u >= 0.0).map(|u| u.clamp(0.0, 100.0)))
}

/// A JSON-RPC response's result, or its error. `"error": null` beside a result is no error.
fn rpc_result(r: &Value) -> Result<Value, String> {
    match r.get("error").filter(|e| !e.is_null()) {
        Some(e) => Err(format!("Codex could not read usage (JSON-RPC {}): {}", e["code"], e["message"].as_str().unwrap_or(""))),
        None => Ok(r["result"].clone()),
    }
}

/// Codex's app server, initialised as T3 initialises it (`buildCodexInitializeParams`).
fn codex(cli: &Path, now: i64) -> Result<Limits, String> {
    let mut cmd = shell_env::command(cli);
    cmd.arg("app-server");
    let mut p = Lines::spawn(cmd).map_err(|e| format!("running {}: {e}", cli.display()))?;
    let call = |p: &mut Lines, id: u64, method: &str, params: Value| -> Result<Value, String> {
        p.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))?;
        let r = p.until(|v| v["id"] == id)?;
        rpc_result(&r)
    };
    let version = env!("CARGO_PKG_VERSION");
    let init = json!({"clientInfo": {"name": "junction", "title": "Junction", "version": version}, "capabilities": {"experimentalApi": true}});
    let read = call(&mut p, 1, "initialize", init)
        .and_then(|_| p.send(&json!({"jsonrpc": "2.0", "method": "initialized"})))
        .and_then(|()| call(&mut p, 2, "account/rateLimits/read", Value::Null));
    p.finish(CODEX_EXIT_GRACE);
    Ok(codex_limits(&read?, now))
}

/// `account/rateLimits/read`'s answer (T3's `codexRateLimitsToLimits`). Primary and secondary
/// are positions: without a duration, paid plans' are 5 hours and a week, Free and Go's primary
/// a month.
fn codex_limits(r: &Value, now: i64) -> Limits {
    let snapshot = match &r["rateLimitsByLimitId"]["codex"] {
        Value::Object(_) => &r["rateLimitsByLimitId"]["codex"],
        _ => &r["rateLimits"],
    };
    let plan_type = snapshot["planType"].as_str();
    let mut limits = Limits {
        windows: Vec::new(),
        plan: plan_type.map(title),
        checked_at: now,
        note: None,
        reset_credits: r["rateLimitResetCredits"]["availableCount"].as_u64().unwrap_or(0) as u32,
    };
    // Model-specific limits stay out of the main allowance; older CLIs omit the id.
    if snapshot["limitId"].as_str().is_some_and(|id| id != "codex") {
        return limits;
    }
    let monthly_plan = matches!(plan_type, Some("free" | "go"));
    for (id, fallback) in [("primary", if monthly_plan { MONTH_MINS } else { SESSION_MINS }), ("secondary", WEEK_MINS)] {
        let w = &snapshot[id];
        let Some(used) = w["usedPercent"].as_f64() else { continue };
        let mins = w["windowDurationMins"].as_u64().map_or(fallback, |m| m as u32);
        let label = if mins >= MONTH_MINS {
            "Monthly"
        } else if mins >= WEEK_MINS {
            "Weekly"
        } else {
            "Session"
        };
        limits.windows.push(Window { id: id.into(), label: label.into(), used_percent: used.clamp(0.0, 100.0), resets_at: secs_ms(&w["resetsAt"]), duration_mins: Some(mins) });
    }
    let individual = &snapshot["individualLimit"];
    if let Some(left) = individual["remainingPercent"].as_f64() {
        limits.windows.push(Window {
            id: "individual".into(),
            label: "Monthly credit limit".into(),
            used_percent: (100.0 - left).clamp(0.0, 100.0),
            resets_at: secs_ms(&individual["resetsAt"]),
            duration_mins: None,
        });
    }
    if limits.windows.is_empty() {
        limits.note = Some("Codex reported no limits for this account.".into());
    }
    limits
}

fn iso_ms(v: &Value) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(v.as_str()?).ok().map(|t| t.timestamp_millis())
}

fn secs_ms(v: &Value) -> Option<i64> {
    v.as_i64().filter(|s| *s > 0).map(|s| s * 1000)
}

/// "team" → "Team".
fn title(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_796_050_000_000;

    #[test]
    fn a_null_error_beside_a_result_is_no_error() {
        assert_eq!(rpc_result(&json!({"id": 1, "result": {"ok": true}, "error": null})), Ok(json!({"ok": true})));
        assert_eq!(rpc_result(&json!({"id": 1, "result": 2})), Ok(json!(2)));
        let e = rpc_result(&json!({"id": 1, "error": {"code": -32600, "message": "nope"}})).unwrap_err();
        assert!(e.contains("-32600") && e.contains("nope"), "{e}");
    }

    #[test]
    fn claudes_answer_gives_its_session_weekly_and_a_models_weekly_window() {
        let r = json!({
            "subscription_type": "team",
            "rate_limits_available": true,
            "rate_limits": {
                "five_hour": {"utilization": 18, "resets_at": "2026-11-30T18:39:59.691237+00:00"},
                "seven_day": {"utilization": 20, "resets_at": "2026-12-03T02:59:59.691259+00:00"},
                "seven_day_opus": null,
                "extra_usage": {"is_enabled": false, "monthly_limit": null, "used_credits": null, "utilization": null},
                "limits": [
                    {"kind": "session", "percent": 18, "resets_at": "2026-11-30T18:39:59+00:00", "scope": null},
                    {"kind": "weekly_scoped", "percent": 0, "resets_at": "2026-12-03T02:59:59+00:00", "scope": {"model": {"id": null, "display_name": "Fable"}}}
                ],
                "spend": {"used": {"amount_minor": 0, "currency": "GBP", "exponent": 2}, "limit": null, "enabled": false}
            }
        });
        let l = claude_limits(&r, NOW);
        assert_eq!(l.plan.as_deref(), Some("Team"));
        let rows: Vec<(&str, &str, f64)> = l.windows.iter().map(|w| (w.id.as_str(), w.label.as_str(), w.used_percent)).collect();
        assert_eq!(rows, [("five_hour", "Session", 18.0), ("seven_day", "Weekly", 20.0), ("seven_day_fable", "Weekly · Fable", 0.0)]);
        assert_eq!(l.windows[0].resets_at, Some(1_796_063_999_691));
        assert_eq!(l.windows[0].duration_mins, Some(300));
    }

    #[test]
    fn claude_with_an_api_key_has_no_windows_and_says_why() {
        let l = claude_limits(&json!({"subscription_type": null, "rate_limits_available": false, "rate_limits": null}), NOW);
        assert!(l.windows.is_empty());
        assert!(l.note.unwrap().contains("API key"));
    }

    #[test]
    fn claudes_spend_is_a_monthly_window_when_its_budget_is_on() {
        let rl = json!({"spend": {"enabled": true, "used": {"amount_minor": 2500, "currency": "USD", "exponent": 2}, "limit": {"amount_minor": 10000, "currency": "USD", "exponent": 2}}});
        assert_eq!(spend_percent(&rl), Some(25.0));
        let extra = json!({"extra_usage": {"is_enabled": true, "used_credits": 30.0, "monthly_limit": 60.0}});
        assert_eq!(spend_percent(&extra), Some(50.0));
        assert_eq!(spend_percent(&json!({"extra_usage": {"is_enabled": false}})), None);
    }

    #[test]
    fn codexs_answer_gives_its_windows_by_duration_and_its_reset_credits() {
        let r = json!({
            "rateLimits": {"limitId": "codex", "primary": {"usedPercent": 99, "windowDurationMins": 10, "resetsAt": 1}},
            "rateLimitsByLimitId": {"codex": {
                "limitId": "codex", "planType": "plus",
                "primary": {"usedPercent": 4, "windowDurationMins": 300, "resetsAt": 1_796_064_745},
                "secondary": {"usedPercent": 23, "windowDurationMins": 10080, "resetsAt": 1_796_314_269},
                "individualLimit": null
            }},
            "rateLimitResetCredits": {"availableCount": 3}
        });
        let l = codex_limits(&r, NOW);
        assert_eq!(l.plan.as_deref(), Some("Plus"));
        assert_eq!(l.reset_credits, 3);
        let rows: Vec<(&str, &str, f64, Option<i64>)> = l.windows.iter().map(|w| (w.id.as_str(), w.label.as_str(), w.used_percent, w.resets_at)).collect();
        assert_eq!(rows, [("primary", "Session", 4.0, Some(1_796_064_745_000)), ("secondary", "Weekly", 23.0, Some(1_796_314_269_000))], "the codex limit's, not the top-level one");

        let free = codex_limits(&json!({"rateLimits": {"planType": "free", "primary": {"usedPercent": 40}}}), NOW);
        assert_eq!(free.windows[0].label, "Monthly", "Free's primary window is a month");
        let other = codex_limits(&json!({"rateLimits": {"limitId": "gpt-6-sol", "primary": {"usedPercent": 40}}}), NOW);
        assert!(other.windows.is_empty(), "a model's own limit isn't the main allowance");
    }

    #[test]
    fn the_share_left_and_countdown_follow_the_window() {
        let hour = 3_600_000;
        let w = Window { id: "s".into(), label: "Session".into(), used_percent: 18.0, resets_at: Some(NOW + 3 * hour), duration_mins: Some(300) };
        assert_eq!(w.remaining(), 82);
        assert_eq!(w.resets_in(NOW).as_deref(), Some("resets in 3h 0m"));
        assert_eq!(Window { resets_at: Some(NOW + 30 * hour), ..w.clone() }.resets_in(NOW).as_deref(), Some("resets in 1d 6h"));
        assert_eq!(Window { resets_at: Some(NOW + 30_000), ..w.clone() }.resets_in(NOW).as_deref(), Some("resets momentarily"));
        assert_eq!(Window { resets_at: Some(NOW - 1), ..w }.resets_in(NOW).as_deref(), Some("resets now"));
    }

    /// Reads both from this Mac's CLIs (no prompt is sent):
    /// `cargo test live_usage -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_usage() {
        for p in Provider::ALL {
            let started = Instant::now();
            let r = read(p);
            println!("{} in {:?}: {r:#?}", p.label(), started.elapsed());
            assert!(r.is_ok());
        }
    }
}
