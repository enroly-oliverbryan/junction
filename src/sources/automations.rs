//! Scheduled automations, the worker's half (`docs/AUTOMATIONS.md`): Junction keeps each
//! automation's record (`automations`), and OpenCode schedules it once the user approves it
//! (`/api/experimental/automation`, experimental). Approving creates its home session (in its
//! checkout, a worktree of it, or a folder of its own under `app_dir()/automations`), sets the
//! allow-list as the home session's permissions and creates the OpenCode automation, whose runs
//! are children of the home session running the `general` subagent (`ses_aut_…`). The home
//! session isn't recorded in `agent_sessions`; each run is, as `Owner::Automation`, once Junction
//! hears of it (`refresh`: the run ids follow from the automation's id and run count), so runs
//! get the board's status, chat and notifications as any session does. Every call here is
//! blocking.

use std::collections::HashMap;
use std::fmt::Write as _;

use opencode_kit::client::Server;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::model::{AgentSession, Owner};
use crate::settings::{Checkout, ModelChoice, Settings};
use crate::store::Store;

/// The OpenCode subagent each run starts as: its built-in general-purpose one.
pub const RUN_AGENT: &str = "general";
/// Failed runs in a row that pause an automation (`Standing::Failing`).
pub const PAUSE_AFTER: u32 = 3;
/// The shortest interval a schedule takes.
pub const MIN_EVERY_MINUTES: u32 = 5;
/// The runs `refresh` looks for per automation: the newest this many.
const LOOK_BACK: u32 = 20;
/// What a no-checkout automation's folder is called in its runs' records, as a checkout.
pub const NO_CHECKOUT: &str = "Automation";

/// When an automation runs. Times are the system's local time (OpenCode's time zone).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Schedule {
    Every { minutes: u32 },
    /// At `hour:minute` on `days` (1 Monday to 7 Sunday).
    Weekly { hour: u8, minute: u8, days: Vec<u8> },
    /// Once, at a local wall-clock time, "2026-12-19T09:00".
    Once { at: String },
}

const DAY_NAMES: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

impl Schedule {
    /// OpenCode's trigger for it.
    pub fn trigger(&self) -> Value {
        match self {
            Schedule::Every { minutes } => json!({ "type": "every", "every": format!("{minutes} minutes") }),
            Schedule::Weekly { hour, minute, days } => {
                let mut cron: Vec<u8> = days.iter().map(|d| d % 7).collect();
                cron.sort_unstable();
                cron.dedup();
                let days = if cron.len() == 7 { "*".to_owned() } else { cron.iter().map(u8::to_string).collect::<Vec<_>>().join(",") };
                json!({ "type": "cron", "cron": format!("{minute} {hour} * * {days}") })
            }
            Schedule::Once { at } => json!({ "type": "at", "at": at }),
        }
    }

    /// In words: "Every 2 hours", "Weekdays at 09:00", "Mon, Thu at 17:30", "Once, 2026-12-19 09:00".
    pub fn label(&self) -> String {
        match self {
            Schedule::Every { minutes } if minutes % 60 == 0 => match minutes / 60 {
                1 => "Every hour".into(),
                h => format!("Every {h} hours"),
            },
            Schedule::Every { minutes } => format!("Every {minutes} minutes"),
            Schedule::Weekly { hour, minute, days } => {
                let mut d = days.clone();
                d.sort_unstable();
                d.dedup();
                let when = match d.as_slice() {
                    [1, 2, 3, 4, 5, 6, 7] => "Daily".to_owned(),
                    [1, 2, 3, 4, 5] => "Weekdays".to_owned(),
                    [6, 7] => "Weekends".to_owned(),
                    _ => d.iter().filter_map(|n| DAY_NAMES.get(usize::from(*n).wrapping_sub(1))).copied().collect::<Vec<_>>().join(", "),
                };
                format!("{when} at {hour:02}:{minute:02}")
            }
            Schedule::Once { at } => format!("Once, {}", at.replace('T', " ")),
        }
    }

    /// The schedule Master's tools describe: `{"every": "2 hours"}`, `{"at": "09:00", "days":
    /// "weekdays"}` (or "daily", "weekends", or a list of day names) or `{"once":
    /// "2026-12-19T09:00"}`.
    pub fn parse(v: &Value) -> Result<Schedule, String> {
        if let Some(every) = v["every"].as_str() {
            let minutes = duration_minutes(every).ok_or_else(|| format!("`every` takes a duration such as \"30 minutes\" or \"2 hours\", not {every:?}."))?;
            if minutes < MIN_EVERY_MINUTES {
                return Err(format!("Runs are at least {MIN_EVERY_MINUTES} minutes apart."));
            }
            return Ok(Schedule::Every { minutes });
        }
        if let Some(at) = v["once"].as_str() {
            let at = at.trim();
            chrono::NaiveDateTime::parse_from_str(at, "%Y-%m-%dT%H:%M").map_err(|_| format!("`once` takes a local time as 2026-12-19T09:00, not {at:?}."))?;
            return Ok(Schedule::Once { at: at.to_owned() });
        }
        if let Some(at) = v["at"].as_str() {
            let t = chrono::NaiveTime::parse_from_str(at.trim(), "%H:%M").map_err(|_| format!("`at` takes a time of day as 09:00, not {at:?}."))?;
            use chrono::Timelike as _;
            let days = match &v["days"] {
                Value::Null => (1..=7).collect(),
                Value::String(s) => match s.trim().to_lowercase().as_str() {
                    "daily" | "every day" => (1..=7).collect(),
                    "weekdays" => (1..=5).collect(),
                    "weekends" => vec![6, 7],
                    other => vec![day(other)?],
                },
                Value::Array(a) => a.iter().map(|d| d.as_str().ok_or_else(|| "`days` lists day names.".to_owned()).and_then(day)).collect::<Result<Vec<u8>, String>>()?,
                _ => return Err("`days` is \"daily\", \"weekdays\", \"weekends\" or a list of day names.".into()),
            };
            if days.is_empty() {
                return Err("`days` names no day.".into());
            }
            return Ok(Schedule::Weekly { hour: t.hour() as u8, minute: t.minute() as u8, days });
        }
        Err("`schedule` is {\"every\": \"2 hours\"}, {\"at\": \"09:00\", \"days\": \"weekdays\"} or {\"once\": \"2026-12-19T09:00\"}.".into())
    }
}

/// A day's number (1 Monday to 7 Sunday) from its name or its first three letters.
fn day(name: &str) -> Result<u8, String> {
    let n = name.trim().to_lowercase();
    DAY_NAMES
        .iter()
        .position(|d| n.len() >= 3 && d.to_lowercase().starts_with(&n[..3]))
        .map(|i| i as u8 + 1)
        .ok_or_else(|| format!("{name:?} isn't a day of the week."))
}

/// "90 minutes", "2 hours", "1 day", "45m", "2h" in minutes.
fn duration_minutes(s: &str) -> Option<u32> {
    let s = s.trim().to_lowercase();
    let split = s.find(|c: char| !c.is_ascii_digit())?;
    let n: u32 = s[..split].parse().ok()?;
    let unit = s[split..].trim();
    let per = match unit {
        "m" | "min" | "mins" | "minute" | "minutes" => 1,
        "h" | "hr" | "hrs" | "hour" | "hours" => 60,
        "d" | "day" | "days" => 24 * 60,
        _ => return None,
    };
    n.checked_mul(per)
}

/// One allow-list rule: OpenCode's permission `action` (`shell`, `edit`, `webfetch`, an MCP
/// tool's name, ...) on `resource` (`*` wildcards), allowed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    pub action: String,
    pub resource: String,
}

impl Rule {
    pub fn label(&self) -> String {
        if self.resource == "*" { format!("{} *", self.action) } else { format!("{} {}", self.action, self.resource) }
    }
}

/// The allow-list as OpenCode's ruleset on the home session: the rules, and the `general`
/// subagent each run starts as, which OpenCode needs allowed outright.
pub fn ruleset(allow: &[Rule]) -> Value {
    let mut rules: Vec<Value> = allow.iter().map(|r| json!({ "action": r.action, "resource": r.resource, "effect": "allow" })).collect();
    rules.push(json!({ "action": "subagent", "resource": RUN_AGENT, "effect": "allow" }));
    Value::Array(rules)
}

/// The allow-list Master's tools give: `[{"action": "shell", "resource": "npm run *"}, ...]`, the
/// resource `*` when left out.
pub fn parse_allow(v: &Value) -> Result<Vec<Rule>, String> {
    let Some(items) = v.as_array() else {
        return if v.is_null() { Ok(Vec::new()) } else { Err("`allow` is a list of {action, resource}.".into()) };
    };
    items
        .iter()
        .map(|i| {
            let action = i["action"].as_str().map(str::trim).filter(|a| !a.is_empty()).ok_or("Each `allow` rule needs an `action`.")?;
            let resource = i["resource"].as_str().map(str::trim).filter(|r| !r.is_empty()).unwrap_or("*");
            Ok(Rule { action: action.to_owned(), resource: resource.to_owned() })
        })
        .collect()
}

/// Where an automation stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    /// Its prompt or allow-list isn't as the user approved it (or never was): nothing runs.
    Pending,
    Active,
    Paused,
    /// Paused after `PAUSE_AFTER` failed runs in a row.
    Failing,
}

impl Standing {
    pub fn label(self) -> &'static str {
        match self {
            Standing::Pending => "Pending approval",
            Standing::Active => "Active",
            Standing::Paused => "Paused",
            Standing::Failing => "Failing",
        }
    }
}

/// An automation as Junction records it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Automation {
    pub id: i64,
    pub name: String,
    pub prompt: String,
    pub schedule: Option<Schedule>,
    /// A checkout's name; None: a folder of its own.
    pub checkout: Option<String>,
    pub worktree: bool,
    pub model: Option<ModelChoice>,
    pub allow: Vec<Rule>,
    /// `active`, `paused` or `failing`; pending is a mismatched `approved`.
    pub state: String,
    /// `fingerprint` of the prompt and allow-list as approved; empty until approved.
    pub approved: String,
    pub failures: u32,
    /// Its OpenCode automation (`aut_…`), once approved.
    pub opencode_id: Option<String>,
    /// Its home session and that session's folder, once approved.
    pub home: Option<String>,
    pub directory: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl Automation {
    pub fn standing(&self) -> Standing {
        if self.approved != fingerprint(&self.prompt, &self.allow) {
            return Standing::Pending;
        }
        match self.state.as_str() {
            "paused" => Standing::Paused,
            "failing" => Standing::Failing,
            _ => Standing::Active,
        }
    }

    pub fn schedule_label(&self) -> String {
        self.schedule.as_ref().map_or_else(|| "No schedule".to_owned(), Schedule::label)
    }

    pub fn model_label(&self) -> Option<String> {
        self.model.as_ref().map(|m| format!("{}/{}", m.provider, m.id))
    }

    /// Where its runs work, in words.
    pub fn place(&self) -> String {
        match (&self.checkout, self.worktree) {
            (Some(c), true) => format!("a worktree of {c}"),
            (Some(c), false) => c.clone(),
            (None, _) => "a folder of its own".into(),
        }
    }

    /// Run `n`'s session (OpenCode's `runSessionID`: `ses_aut_<id>_<n>`).
    pub fn run_session(&self, n: u32) -> Option<String> {
        self.opencode_id.as_deref().map(|id| format!("ses_aut_{}_{n}", id.trim_start_matches("aut_")))
    }
}

/// The prompt and allow-list's fingerprint: what approval covers. FNV-1a, stable across builds.
pub fn fingerprint(prompt: &str, allow: &[Rule]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut feed = |b: &[u8]| {
        for x in b {
            h ^= u64::from(*x);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    };
    feed(prompt.as_bytes());
    for r in allow {
        feed(&[0]);
        feed(r.action.as_bytes());
        feed(&[1]);
        feed(r.resource.as_bytes());
    }
    format!("{h:016x}")
}

/// How a run ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Running,
    Finished,
    Failed,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Running => "running",
            Outcome::Finished => "finished",
            Outcome::Failed => "failed",
        }
    }

    pub fn parse(s: &str) -> Outcome {
        match s {
            "finished" => Outcome::Finished,
            "failed" => Outcome::Failed,
            _ => Outcome::Running,
        }
    }
}

/// A run Junction heard of.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub session: String,
    pub automation: i64,
    pub outcome: Outcome,
    /// Its session was deleted by cleanup.
    pub cleaned: bool,
    pub started_at: i64,
    pub ended_at: Option<i64>,
}

/// What OpenCode says of an approved automation.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Remote {
    /// `active`, `paused`, `expired`, ...
    pub status: String,
    /// Unix seconds.
    pub next_due: Option<i64>,
    pub last_run: Option<i64>,
    pub run_count: u32,
}

impl Remote {
    fn from_info(a: &opencode_kit::model::AutomationInfo) -> Remote {
        Remote { status: a.status.as_str().to_owned(), next_due: a.next_due_at.map(|ms| ms / 1000), last_run: a.last_run_at.map(|ms| ms / 1000), run_count: a.run_count as u32 }
    }
}

/// Everything the UI shows of automations.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub automations: Vec<Automation>,
    /// Newest first.
    pub runs: Vec<Run>,
    /// By Junction's id, for the approved ones OpenCode answered for.
    pub remote: HashMap<i64, Remote>,
}

impl Snapshot {
    pub fn get(&self, id: i64) -> Option<&Automation> {
        self.automations.iter().find(|a| a.id == id)
    }

    /// The automation run `session` belongs to.
    pub fn of_run(&self, session: &str) -> Option<&Automation> {
        let run = self.runs.iter().find(|r| r.session == session)?;
        self.get(run.automation)
    }
}

/// What the UI asks of the worker (`sync::Command::Automation`).
#[derive(Clone, Debug)]
pub enum Job {
    Approve(i64),
    Pause(i64),
    Resume(i64),
    RunNow(i64),
    Delete(i64),
    /// A run's session ended a run (`LiveEvent::Notice`).
    RunEnded { session: String, failed: bool },
    /// Record runs Junction hasn't yet, read OpenCode's view, clean old runs up.
    Refresh,
}

/// What a job did, for a toast: the automation's name, and what happened or why not.
#[derive(Clone, Debug)]
pub struct Done {
    pub id: i64,
    pub name: String,
    pub result: Result<String, String>,
}

/// A run's ending, for the UI to act on: the automation, and whether it just paused itself.
#[derive(Clone, Debug)]
pub struct Ended {
    pub automation: Automation,
    pub failed: bool,
    pub paused: bool,
}

/// Runs `job`: what it did (a toast), a run's ending, and the snapshot after.
pub fn run(store: &Store, job: Job) -> (Option<Done>, Option<Ended>, Option<Snapshot>) {
    let now = chrono::Utc::now().timestamp();
    let server = crate::sources::opencode::connect().map(|(s, _)| s);
    let named = |id: i64| store.automation(id).ok().flatten();
    let (done, ended) = match job {
        Job::Approve(id) | Job::Pause(id) | Job::Resume(id) | Job::RunNow(id) | Job::Delete(id) => {
            let Some(a) = named(id) else { return (None, None, snapshot(store, server.as_ref().ok())) };
            let result = server.as_ref().map_err(Clone::clone).and_then(|s| match job {
                Job::Approve(_) => approve(store, s, &a, now).map(|()| "Approved: it runs on its schedule".to_owned()),
                Job::Pause(_) => pause(store, s, &a, "paused", now).map(|()| "Paused".to_owned()),
                Job::Resume(_) => resume(store, s, &a, now).map(|()| "Resumed".to_owned()),
                Job::RunNow(_) => run_now(s, &a).map(|()| "Running now".to_owned()),
                _ => delete(store, s, &a).map(|()| "Deleted".to_owned()),
            });
            (Some(Done { id, name: a.name, result }), None)
        }
        Job::RunEnded { session, failed } => (None, ended(store, server.as_ref().ok(), &session, failed, now)),
        Job::Refresh => {
            if let Ok(s) = &server {
                refresh(store, s, now);
            }
            (None, None)
        }
    };
    (done, ended, snapshot(store, server.as_ref().ok()))
}

/// The store's automations and runs, with OpenCode's view of them when it answers.
pub fn snapshot(store: &Store, server: Option<&Server>) -> Option<Snapshot> {
    let automations = store.automations().map_err(|e| crate::log::error(format_args!("reading automations: {e}"))).ok()?;
    let runs = store.automation_runs().unwrap_or_default();
    let mut remote = HashMap::new();
    if let Some(list) = server.filter(|_| automations.iter().any(|a| a.opencode_id.is_some())).and_then(|s| list_remote(s).ok()) {
        for a in &automations {
            if let Some(r) = a.opencode_id.as_ref().and_then(|id| list.get(id)) {
                remote.insert(a.id, r.clone());
            }
        }
    }
    Some(Snapshot { automations, runs, remote })
}

fn list_remote(server: &Server) -> Result<HashMap<String, Remote>, String> {
    match server.list_automations().map_err(|e| format!("listing OpenCode's automations: {e}"))? {
        opencode_kit::client::AutomationEndpoint::Supported(list) => Ok(list.iter().map(|a| (a.id.clone(), Remote::from_info(a))).collect()),
        opencode_kit::client::AutomationEndpoint::Unsupported => Err("this OpenCode has no automations: update it".into()),
    }
}

/// Approves `a` as it stands: makes its home session if it has none, sets the allow-list as its
/// permissions, and creates its OpenCode automation or brings the existing one up to date and
/// resumes it.
fn approve(store: &Store, server: &Server, a: &Automation, now: i64) -> Result<(), String> {
    let schedule = a.schedule.as_ref().ok_or("It has no schedule.")?;
    let (home, directory) = match (&a.home, &a.directory) {
        (Some(h), Some(d)) => (h.clone(), d.clone()),
        _ => {
            let (h, d) = make_home(store, a, now)?;
            store.set_automation_home(a.id, &h, &d).map_err(|e| format!("recording its home session: {e}"))?;
            (h, d)
        }
    };
    server.write("PATCH", &format!("/api/session/{home}"), Some(json!({ "permissions": ruleset(&a.allow) }))).map_err(|e| format!("setting its allow-list: {e}"))?;
    let mut to = json!({ "subagent": RUN_AGENT });
    if let Some(m) = a.model_label() {
        to["model"] = m.into();
    }
    let action = json!({ "type": "prompt", "prompt": a.prompt, "to": to });
    match &a.opencode_id {
        Some(id) => {
            server.write("PATCH", &format!("/api/experimental/automation/{id}"), Some(json!({ "name": a.name, "trigger": schedule.trigger(), "action": action }))).map_err(|e| format!("updating it in OpenCode: {e}"))?;
            // Paused while it waited for approval; resuming an active one is a no-op.
            server.resume_automation(id).map_err(|e| format!("resuming it in OpenCode: {e}"))?;
        }
        None => {
            let body = json!({ "name": a.name, "sessionID": home, "directory": directory, "trigger": schedule.trigger(), "action": action });
            let v = server.write("POST", "/api/experimental/automation", Some(body)).map_err(|e| format!("creating it in OpenCode: {e}"))?;
            let id = v["data"]["id"].as_str().ok_or("OpenCode answered without the automation's id")?;
            store.set_automation_opencode(a.id, id).map_err(|e| format!("recording it: {e}"))?;
        }
    }
    store.set_automation_approved(a.id, &fingerprint(&a.prompt, &a.allow), now).map_err(|e| format!("recording it: {e}"))
}

/// Creates `a`'s home session, never prompted: in its checkout or a worktree of it, or a folder
/// under `app_dir()/automations` (kept apart from the session folders a purge removes).
fn make_home(store: &Store, a: &Automation, now: i64) -> Result<(String, String), String> {
    let checkout = match &a.checkout {
        Some(name) => Some(Settings::stored(store).checkouts.into_iter().find(|c| &c.name == name).ok_or_else(|| format!("its checkout {name} isn't in Settings any more"))?),
        None => {
            let dir = crate::store::app_dir().join("automations").join(format!("{}-{}", a.id, slug(&a.name)));
            std::fs::create_dir_all(&dir).map_err(|e| format!("making {}: {e}", dir.display()))?;
            Some(Checkout { name: NO_CHECKOUT.into(), path: dir.to_string_lossy().into_owned() })
        }
    };
    let worktree = a.worktree && a.checkout.is_some();
    let req = crate::sources::opencode::StartRequest { ticket: None, checkout, worktree, instructions: a.name.clone(), model: a.model.clone(), files: Vec::new(), paths: Vec::new(), owner: Owner::Automation };
    let created = crate::sources::opencode::create(&req, now)?;
    if let Err(e) = created.server.rename_session(&created.session.id, &format!("{} (automation)", a.name)) {
        crate::log::error(format_args!("naming automation home {}: {e}", created.session.id));
    }
    Ok((created.session.id, created.session.directory))
}

/// "Ticket triage!" as "ticket-triage", for a folder's name.
fn slug(name: &str) -> String {
    let s: String = name.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let s: Vec<&str> = s.split('-').filter(|p| !p.is_empty()).collect();
    let s = s.join("-");
    if s.is_empty() { "automation".into() } else { s.chars().take(40).collect() }
}

/// Pauses `a` in OpenCode and records `state` (`paused`, or `failing`).
fn pause(store: &Store, server: &Server, a: &Automation, state: &str, now: i64) -> Result<(), String> {
    if let Some(id) = &a.opencode_id {
        server.pause_automation(id).map_err(|e| format!("pausing it in OpenCode: {e}"))?;
    }
    store.set_automation_state(a.id, state, None, now).map_err(|e| format!("recording it: {e}"))
}

fn resume(store: &Store, server: &Server, a: &Automation, now: i64) -> Result<(), String> {
    if a.standing() == Standing::Pending {
        return Err("It's waiting for your approval.".into());
    }
    let id = a.opencode_id.as_ref().ok_or("It isn't in OpenCode yet: approve it.")?;
    server.resume_automation(id).map_err(|e| format!("resuming it in OpenCode: {e}"))?;
    store.set_automation_state(a.id, "active", Some(0), now).map_err(|e| format!("recording it: {e}"))
}

fn run_now(server: &Server, a: &Automation) -> Result<(), String> {
    if a.standing() == Standing::Pending {
        return Err("It's waiting for your approval.".into());
    }
    let id = a.opencode_id.as_ref().ok_or("It isn't in OpenCode yet: approve it.")?;
    server.run_automation(id).map_err(|e| format!("running it: {e}"))?;
    Ok(())
}

/// Deletes `a` everywhere: in OpenCode, its runs' sessions and records, its home session, its
/// worktree or folder, and its rows.
fn delete(store: &Store, server: &Server, a: &Automation) -> Result<(), String> {
    let gone = |e: &opencode_kit::wire_error::WireError| e.status() == Some(404) || e.is_session_not_found();
    if let Some(id) = &a.opencode_id
        && let Err(e) = server.delete_automation(id)
        && !gone(&e)
    {
        return Err(format!("deleting it in OpenCode: {e}"));
    }
    for r in store.automation_runs().unwrap_or_default().into_iter().filter(|r| r.automation == a.id && !r.cleaned) {
        if let Err(e) = server.delete_session(&r.session)
            && !gone(&e)
        {
            crate::log::error(format_args!("deleting automation run {}: {e}", r.session));
        }
        let _ = store.delete_agent_session(&r.session);
    }
    if let Some(home) = &a.home
        && let Err(e) = server.delete_session(home)
        && !gone(&e)
    {
        crate::log::error(format_args!("deleting automation home {home}: {e}"));
    }
    if let Some(dir) = &a.directory {
        if a.checkout.is_none() {
            if let Err(e) = std::fs::remove_dir_all(dir) {
                crate::log::error(format_args!("removing {dir}: {e}"));
            }
        } else if a.worktree {
            match server.resolve_location(dir) {
                Ok(l) => {
                    if let Err(e) = server.remove_worktree(&l.project_id, dir) {
                        crate::log::error(format_args!("removing the worktree {dir}: {e}"));
                    }
                }
                Err(e) => crate::log::error(format_args!("finding the worktree {dir}'s project: {e}")),
            }
        }
    }
    store.delete_automation(a.id).map_err(|e| format!("removing its record: {e}"))
}

/// A run's session ended a run: its outcome recorded, and its automation's failures in a row
/// counted, pausing it after `PAUSE_AFTER`. None when `session` isn't a run.
fn ended(store: &Store, server: Option<&Server>, session: &str, failed: bool, now: i64) -> Option<Ended> {
    let run = store.automation_runs().ok()?.into_iter().find(|r| r.session == session)?;
    let a = store.automation(run.automation).ok().flatten()?;
    let outcome = if failed { Outcome::Failed } else { Outcome::Finished };
    if let Err(e) = store.set_run_outcome(session, outcome, now) {
        crate::log::error(format_args!("recording run {session}: {e}"));
    }
    Some(count(store, server, a, failed, now))
}

/// Counts a run's ending against `a`: a failure adds to its failures in a row and pauses it at
/// `PAUSE_AFTER`; a finish clears them.
fn count(store: &Store, server: Option<&Server>, mut a: Automation, failed: bool, now: i64) -> Ended {
    let failures = if failed { a.failures + 1 } else { 0 };
    let pausing = failed && failures >= PAUSE_AFTER && a.standing() == Standing::Active;
    let paused = pausing && server.is_some_and(|s| pause(store, s, &a, "failing", now).map_err(|e| crate::log::error(format_args!("pausing automation {}: {e}", a.name))).is_ok());
    if paused {
        a.state = "failing".into();
    }
    if let Err(e) = store.set_automation_state(a.id, &a.state, Some(failures), now) {
        crate::log::error(format_args!("recording automation {}: {e}", a.name));
    }
    a.failures = failures;
    Ended { automation: a, failed, paused }
}

/// Records the runs of approved automations Junction hasn't yet (the newest `LOOK_BACK` of each,
/// by OpenCode's run count) and settles recorded ones still running that have ended (a notice
/// missed, or Junction closed), counting each ending, then cleans up old ones.
pub fn refresh(store: &Store, server: &Server, now: i64) {
    let Ok(automations) = store.automations() else { return };
    let runs = store.automation_runs().unwrap_or_default();
    for r in runs.iter().filter(|r| r.outcome == Outcome::Running && !r.cleaned) {
        let Ok(v) = server.read(&format!("/api/session/{}", r.session)) else { continue };
        let info = v.get("data").unwrap_or(&v);
        let (outcome, ended) = settled(info, now);
        if outcome != Outcome::Running {
            let _ = store.set_run_outcome(&r.session, outcome, ended);
            if let Ok(Some(a)) = store.automation(r.automation) {
                count(store, Some(server), a, outcome == Outcome::Failed, now);
            }
        }
    }
    let known: Vec<String> = runs.into_iter().map(|r| r.session).collect();
    let remote = list_remote(server).unwrap_or_default();
    for a in automations {
        let Some(r) = a.opencode_id.as_ref().and_then(|id| remote.get(id)) else { continue };
        for n in r.run_count.saturating_sub(LOOK_BACK - 1).max(1)..=r.run_count {
            let Some(sid) = a.run_session(n) else { continue };
            if known.contains(&sid) {
                continue;
            }
            let Ok(v) = server.read(&format!("/api/session/{sid}")) else { continue };
            let info = v.get("data").unwrap_or(&v);
            let started = info["time"]["created"].as_i64().map_or(now, |ms| ms / 1000);
            let (outcome, ended) = settled(info, now);
            let session = AgentSession {
                id: sid.clone(),
                ticket_key: String::new(),
                service: "local".into(),
                checkout: a.checkout.clone().unwrap_or_else(|| NO_CHECKOUT.into()),
                directory: a.directory.clone().unwrap_or_default(),
                worktree: false,
                title: a.name.clone(),
                created_at: started,
                sent: true,
                error: None,
                owner: Owner::Automation,
            };
            if let Err(e) = store.add_automation_run(&session, a.id, outcome, started) {
                crate::log::error(format_args!("recording automation run {sid}: {e}"));
                continue;
            }
            if outcome != Outcome::Running {
                let _ = store.set_run_outcome(&sid, outcome, ended);
                if let Ok(Some(a)) = store.automation(a.id) {
                    count(store, Some(server), a, outcome == Outcome::Failed, now);
                }
            }
        }
    }
    cleanup(store, server, now);
}

/// How a run's session stands, from its read: its outcome, and when it went idle (Unix seconds).
fn settled(info: &Value, now: i64) -> (Outcome, i64) {
    let outcome = match info["outcome"].as_str() {
        // Its last run ended, and it isn't busy again since.
        Some("succeeded") => Outcome::Finished,
        Some("failed" | "interrupted") => Outcome::Failed,
        _ => Outcome::Running,
    };
    (outcome, info["time"]["idle"].as_i64().map_or(now, |ms| ms / 1000))
}

/// Deletes finished runs older than the retention setting that left no pending suggestions:
/// their OpenCode session and record go, the run stays in the history marked cleaned.
fn cleanup(store: &Store, server: &Server, now: i64) {
    let Some(days) = Settings::stored(store).automation_keep_days.filter(|d| *d > 0) else { return };
    let cutoff = now - i64::from(days) * 86_400;
    let pending: Vec<String> = store.pending_suggestion_sessions().unwrap_or_default();
    for r in store.automation_runs().unwrap_or_default() {
        if r.cleaned || r.outcome != Outcome::Finished || r.ended_at.is_none_or(|t| t > cutoff) || pending.contains(&r.session) {
            continue;
        }
        match server.delete_session(&r.session) {
            Ok(()) => {}
            Err(e) if e.status() == Some(404) || e.is_session_not_found() => {}
            Err(e) => {
                crate::log::error(format_args!("cleaning up automation run {}: {e}", r.session));
                continue;
            }
        }
        let _ = store.delete_agent_session(&r.session);
        let _ = store.set_run_cleaned(&r.session);
    }
}

/// Master's `update_automation`: `args`' changes saved; an approved automation whose prompt or
/// allow-list changed is paused in OpenCode until approved again, one whose schedule, name or
/// model changed is updated there; `state` pauses or resumes it. What it did, in words.
pub fn update(store: &Store, server: Option<&Server>, id: i64, args: &Value, now: i64) -> Result<String, String> {
    let mut a = store.automation(id).map_err(|e| format!("Junction's cache: {e}"))?.ok_or_else(|| format!("No automation {id}: `list_automations` lists them."))?;
    let was = a.standing();
    let changes = ["name", "prompt", "schedule", "model", "allow", "checkout", "worktree"].iter().any(|k| !args[*k].is_null());
    let mut said = Vec::new();
    if changes {
        apply_args(&mut a, args, &Settings::stored(store))?;
        store.update_automation(&a, now).map_err(|e| format!("Junction's cache: {e}"))?;
        let now_pending = a.standing() == Standing::Pending;
        if let (Some(oc), Some(server)) = (&a.opencode_id, server) {
            if now_pending && was != Standing::Pending {
                server.pause_automation(oc).map_err(|e| format!("Saved, but pausing it in OpenCode failed: {e}"))?;
            } else if !now_pending {
                let schedule = a.schedule.as_ref().ok_or("It has no schedule.")?;
                let mut to = json!({ "subagent": RUN_AGENT });
                if let Some(m) = a.model_label() {
                    to["model"] = m.into();
                }
                let body = json!({ "name": a.name, "trigger": schedule.trigger(), "action": { "type": "prompt", "prompt": a.prompt, "to": to } });
                server.write("PATCH", &format!("/api/experimental/automation/{oc}"), Some(body)).map_err(|e| format!("Saved, but updating it in OpenCode failed: {e}"))?;
            }
        }
        said.push(if now_pending {
            format!("Saved \"{}\". Its prompt or allow-list changed, so it waits for the user's approval in Settings › Automations{}.", a.name, if was == Standing::Pending { "" } else { " and is paused until then" })
        } else {
            format!("Saved \"{}\": {}.", a.name, a.schedule_label())
        });
    }
    match args["state"].as_str() {
        None => {}
        Some("pause") | Some("resume") if a.standing() == Standing::Pending => return Err("It waits for the user's approval: it can't be paused or resumed until then.".into()),
        Some("pause") => {
            pause(store, server.ok_or("OpenCode isn't connected.")?, &a, "paused", now)?;
            said.push("Paused.".into());
        }
        Some("resume") => {
            resume(store, server.ok_or("OpenCode isn't connected.")?, &a, now)?;
            said.push("Resumed.".into());
        }
        Some(other) => return Err(format!("`state` is pause or resume, not {other}.")),
    }
    if said.is_empty() {
        return Err("Nothing to change: give the fields to change, or `state`.".into());
    }
    Ok(said.join(" "))
}

/// An automation from Master's `create_automation` arguments, pending approval.
pub fn from_args(args: &Value, settings: &Settings, now: i64) -> Result<Automation, String> {
    let name = args["name"].as_str().map(str::trim).filter(|n| !n.is_empty()).ok_or("`name` is missing or empty.")?;
    let prompt = args["prompt"].as_str().map(str::trim).filter(|p| !p.is_empty()).ok_or("`prompt` is missing or empty.")?;
    let schedule = Schedule::parse(&args["schedule"])?;
    let checkout = checkout_arg(&args["checkout"], &settings.checkouts)?;
    let worktree = checkout.is_some() && args["worktree"].as_bool().unwrap_or(false);
    let model = model_arg(&args["model"])?.or_else(|| settings.agent_model.clone());
    let allow = parse_allow(&args["allow"])?;
    Ok(Automation { name: name.into(), prompt: prompt.into(), schedule: Some(schedule), checkout, worktree, model, allow, state: "active".into(), created_at: now, updated_at: now, ..Automation::default() })
}

/// Applies `update_automation`'s arguments to `a`. The checkout and worktree are fixed once its
/// home session exists.
pub fn apply_args(a: &mut Automation, args: &Value, settings: &Settings) -> Result<(), String> {
    if let Some(n) = args["name"].as_str().map(str::trim).filter(|n| !n.is_empty()) {
        a.name = n.into();
    }
    if let Some(p) = args["prompt"].as_str().map(str::trim).filter(|p| !p.is_empty()) {
        a.prompt = p.into();
    }
    if !args["schedule"].is_null() {
        a.schedule = Some(Schedule::parse(&args["schedule"])?);
    }
    if !args["model"].is_null() {
        a.model = model_arg(&args["model"])?;
    }
    if !args["allow"].is_null() {
        a.allow = parse_allow(&args["allow"])?;
    }
    if !args["checkout"].is_null() || !args["worktree"].is_null() {
        if a.home.is_some() {
            return Err("Its checkout and worktree are fixed once it's approved: delete it and create it again to move it.".into());
        }
        if !args["checkout"].is_null() {
            a.checkout = checkout_arg(&args["checkout"], &settings.checkouts)?;
        }
        a.worktree = a.checkout.is_some() && args["worktree"].as_bool().unwrap_or(a.worktree);
    }
    Ok(())
}

fn checkout_arg(v: &Value, checkouts: &[Checkout]) -> Result<Option<String>, String> {
    let Some(want) = v.as_str().map(str::trim).filter(|v| !v.is_empty()) else { return Ok(None) };
    let path = |p: &str| std::path::Path::new(p).components().collect::<std::path::PathBuf>();
    let names: Vec<&str> = checkouts.iter().map(|c| c.name.as_str()).collect();
    checkouts
        .iter()
        .find(|c| c.name.eq_ignore_ascii_case(want) || path(&c.path) == path(want))
        .map(|c| Some(c.name.clone()))
        .ok_or_else(|| format!("No checkout named {want}. The user's checkouts: {}.", if names.is_empty() { "none".into() } else { names.join(", ") }))
}

fn model_arg(v: &Value) -> Result<Option<ModelChoice>, String> {
    let Some(m) = v.as_str().map(str::trim).filter(|v| !v.is_empty()) else { return Ok(None) };
    parse_model(m).map(Some).ok_or_else(|| format!("`model` takes provider/model, not {m}."))
}

pub fn parse_model(m: &str) -> Option<ModelChoice> {
    let (provider, id) = m.split_once('/').filter(|(p, i)| !p.is_empty() && !i.is_empty())?;
    Some(ModelChoice { provider: provider.to_owned(), id: id.to_owned() })
}

/// A local time in Unix seconds as "Today 09:00", "Tomorrow 09:00" or "19 Dec 09:00".
pub fn when(secs: i64, now: i64) -> String {
    use chrono::{Local, TimeZone as _};
    let (Some(t), Some(n)) = (Local.timestamp_opt(secs, 0).single(), Local.timestamp_opt(now, 0).single()) else { return String::new() };
    let days = (t.date_naive() - n.date_naive()).num_days();
    let day = match days {
        0 => "Today".to_owned(),
        1 => "Tomorrow".to_owned(),
        -1 => "Yesterday".to_owned(),
        _ => t.format("%-d %b").to_string(),
    };
    format!("{day} {}", t.format("%H:%M"))
}

/// `list_automations`' answer.
pub fn render_list(snap: &Snapshot, now: i64) -> String {
    let mut o = String::from("# Automations\n");
    if snap.automations.is_empty() {
        o.push_str("\nNone yet.");
        return o;
    }
    for a in &snap.automations {
        let _ = write!(o, "\n## {} (id {}): {}\n", a.name, a.id, a.standing().label());
        let _ = writeln!(o, "- schedule: {}", a.schedule_label());
        let _ = writeln!(o, "- runs in {}, on {}", a.place(), a.model_label().unwrap_or_else(|| "OpenCode's default model".into()));
        if a.failures > 0 {
            let _ = writeln!(o, "- {} failed run{} in a row", a.failures, if a.failures == 1 { "" } else { "s" });
        }
        if let Some(r) = snap.remote.get(&a.id) {
            if let Some(t) = r.next_due.filter(|_| r.status == "active") {
                let _ = writeln!(o, "- next run: {}", when(t, now));
            }
            if let Some(t) = r.last_run {
                let _ = writeln!(o, "- last run: {}", when(t, now));
            }
        }
        let allow: Vec<String> = a.allow.iter().map(Rule::label).collect();
        let _ = writeln!(o, "- allowed without asking: {}", if allow.is_empty() { "nothing".into() } else { allow.join("; ") });
        for r in snap.runs.iter().filter(|r| r.automation == a.id).take(5) {
            let _ = writeln!(o, "- run {} at {}: {}{}", r.session, when(r.started_at, now), r.outcome.as_str(), if r.cleaned { " (cleaned up)" } else { "" });
        }
        let _ = writeln!(o, "- prompt:\n\n{}\n", a.prompt.lines().map(|l| format!("  > {l}")).collect::<Vec<_>>().join("\n"));
    }
    o.trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedules_read_as_words_and_as_opencode_triggers() {
        let every = Schedule::parse(&json!({ "every": "2 hours" })).unwrap();
        assert_eq!(every, Schedule::Every { minutes: 120 });
        assert_eq!(every.label(), "Every 2 hours");
        assert_eq!(every.trigger(), json!({ "type": "every", "every": "120 minutes" }));
        assert_eq!(Schedule::parse(&json!({ "every": "90 minutes" })).unwrap().label(), "Every 90 minutes");
        assert!(Schedule::parse(&json!({ "every": "1 minute" })).unwrap_err().contains("at least"));

        let weekdays = Schedule::parse(&json!({ "at": "9:00", "days": "weekdays" })).unwrap();
        assert_eq!(weekdays.label(), "Weekdays at 09:00");
        assert_eq!(weekdays.trigger(), json!({ "type": "cron", "cron": "0 9 * * 1,2,3,4,5" }));
        let daily = Schedule::parse(&json!({ "at": "17:30" })).unwrap();
        assert_eq!((daily.label().as_str(), daily.trigger()["cron"].as_str()), ("Daily at 17:30", Some("30 17 * * *")));
        let some = Schedule::parse(&json!({ "at": "08:15", "days": ["sunday", "Wed"] })).unwrap();
        assert_eq!((some.label().as_str(), some.trigger()["cron"].as_str()), ("Wed, Sun at 08:15", Some("15 8 * * 0,3")));

        let once = Schedule::parse(&json!({ "once": "2026-12-19T09:00" })).unwrap();
        assert_eq!(once.label(), "Once, 2026-12-19 09:00");
        assert_eq!(once.trigger(), json!({ "type": "at", "at": "2026-12-19T09:00" }));
        assert!(Schedule::parse(&json!({ "once": "tomorrow" })).is_err());
        assert!(Schedule::parse(&json!({})).is_err());
    }

    #[test]
    fn approval_covers_the_prompt_and_the_allow_list() {
        let allow = parse_allow(&json!([{ "action": "shell", "resource": "npm run *" }, { "action": "edit" }])).unwrap();
        assert_eq!(allow[1], Rule { action: "edit".into(), resource: "*".into() });
        let mut a = Automation { prompt: "Triage".into(), allow: allow.clone(), state: "active".into(), ..Automation::default() };
        assert_eq!(a.standing(), Standing::Pending, "never approved");
        a.approved = fingerprint(&a.prompt, &a.allow);
        assert_eq!(a.standing(), Standing::Active);
        a.allow.push(Rule { action: "webfetch".into(), resource: "*".into() });
        assert_eq!(a.standing(), Standing::Pending, "the allow-list changed");
        a.allow = allow;
        a.prompt.push('!');
        assert_eq!(a.standing(), Standing::Pending, "the prompt changed");
        assert!(parse_allow(&json!([{ "resource": "x" }])).is_err());
    }

    #[test]
    fn the_ruleset_allows_the_run_agent_too() {
        let r = ruleset(&[Rule { action: "shell".into(), resource: "date".into() }]);
        assert_eq!(r, json!([{ "action": "shell", "resource": "date", "effect": "allow" }, { "action": "subagent", "resource": "general", "effect": "allow" }]));
    }

    #[test]
    fn a_runs_session_follows_from_the_automation() {
        let a = Automation { opencode_id: Some("aut_28a144570001lSl3YylG8mKfqU".into()), ..Automation::default() };
        assert_eq!(a.run_session(1).as_deref(), Some("ses_aut_28a144570001lSl3YylG8mKfqU_1"));
        assert_eq!(Automation::default().run_session(1), None);
    }

    fn store_with(a: &Automation) -> (Store, i64) {
        let store = Store::in_memory().unwrap();
        let id = store.add_automation(a).unwrap();
        (store, id)
    }

    #[test]
    fn three_failures_in_a_row_mark_it_failing_and_a_finish_clears_them() {
        let mut a = Automation { name: "Triage".into(), prompt: "p".into(), schedule: Some(Schedule::Every { minutes: 60 }), state: "active".into(), ..Automation::default() };
        a.approved = fingerprint(&a.prompt, &a.allow);
        let (store, id) = store_with(&a);
        let get = || store.automation(id).unwrap().unwrap();
        // No server: pausing in OpenCode can't happen, so it stays active, counting.
        let e = count(&store, None, get(), true, 1);
        assert_eq!((e.automation.failures, e.paused), (1, false));
        count(&store, None, get(), false, 2);
        assert_eq!(get().failures, 0, "a finish clears them");
        for t in 0..3 {
            count(&store, None, get(), true, t);
        }
        assert_eq!(get().failures, 3);
        assert_eq!(get().standing(), Standing::Active, "not paused without OpenCode");
    }

    #[test]
    fn the_store_keeps_automations_and_their_runs() {
        let a = Automation {
            name: "Triage".into(),
            prompt: "Go".into(),
            schedule: Some(Schedule::Weekly { hour: 9, minute: 0, days: vec![1, 2, 3, 4, 5] }),
            checkout: Some("lumen".into()),
            worktree: true,
            model: parse_model("anthropic/claude-sonnet-4-5"),
            allow: vec![Rule { action: "edit".into(), resource: "*".into() }],
            state: "active".into(),
            created_at: 5,
            updated_at: 5,
            ..Automation::default()
        };
        let (store, id) = store_with(&a);
        assert_eq!(store.automation(id).unwrap().unwrap(), Automation { id, ..a.clone() });
        store.set_automation_home(id, "ses_home", "/w/lumen-triage").unwrap();
        store.set_automation_opencode(id, "aut_1").unwrap();
        store.set_automation_approved(id, &fingerprint("Go", &a.allow), 6).unwrap();
        let got = store.automation(id).unwrap().unwrap();
        assert_eq!((got.home.as_deref(), got.opencode_id.as_deref(), got.standing()), (Some("ses_home"), Some("aut_1"), Standing::Active));

        let run = AgentSession { id: "ses_aut_1_1".into(), title: "Triage".into(), owner: Owner::Automation, ..Default::default() };
        store.add_automation_run(&run, id, Outcome::Running, 10).unwrap();
        assert_eq!(store.agent_sessions().unwrap()[0].owner, Owner::Automation, "recorded as a session too");
        store.set_run_outcome("ses_aut_1_1", Outcome::Finished, 20).unwrap();
        assert_eq!(store.automation_runs().unwrap(), vec![Run { session: "ses_aut_1_1".into(), automation: id, outcome: Outcome::Finished, cleaned: false, started_at: 10, ended_at: Some(20) }]);
        store.delete_automation(id).unwrap();
        assert!(store.automations().unwrap().is_empty() && store.automation_runs().unwrap().is_empty());
    }

    #[test]
    fn master_creates_one_pending_with_the_users_defaults() {
        let settings = Settings { checkouts: vec![Checkout { name: "lumen".into(), path: "/w/lumen".into() }], agent_model: parse_model("anthropic/claude-opus-4-5"), ..Settings::default() };
        let args = json!({ "name": "Triage", "prompt": "Go", "schedule": { "every": "2 hours" }, "checkout": "Lumen", "worktree": true, "allow": [{ "action": "edit" }] });
        let a = from_args(&args, &settings, 7).unwrap();
        assert_eq!((a.checkout.as_deref(), a.worktree, a.model_label().as_deref()), (Some("lumen"), true, Some("anthropic/claude-opus-4-5")));
        assert_eq!(a.standing(), Standing::Pending);
        let mut a = Automation { home: Some("ses_home".into()), ..a };
        assert!(apply_args(&mut a, &json!({ "checkout": "lumen" }), &settings).unwrap_err().contains("fixed"));
        apply_args(&mut a, &json!({ "schedule": { "at": "09:00", "days": "weekdays" }, "name": "Morning triage" }), &settings).unwrap();
        assert_eq!((a.name.as_str(), a.schedule_label()), ("Morning triage", "Weekdays at 09:00".to_owned()));
    }

    #[test]
    fn the_list_says_how_each_stands() {
        let a = Automation { id: 1, name: "Triage".into(), prompt: "Go\nthen stop".into(), schedule: Some(Schedule::Every { minutes: 60 }), state: "active".into(), ..Automation::default() };
        let out = render_list(&Snapshot { automations: vec![a], ..Snapshot::default() }, 0);
        assert!(out.contains("## Triage (id 1): Pending approval"), "{out}");
        assert!(out.contains("- schedule: Every hour") && out.contains("  > then stop") && out.contains("allowed without asking: nothing"), "{out}");
    }

    /// An automation's whole life against the running service: approved (its home session, the
    /// allow-list, OpenCode's automation), run now, the run recorded and counted, then deleted
    /// with everything it made. `cargo test live_automation -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_automation() {
        let store = Store::in_memory().unwrap();
        let (server, _) = crate::sources::opencode::connect().unwrap();
        let a = Automation {
            name: "Junction live test".into(),
            prompt: "Run `date` in the shell and reply with its output only.".into(),
            schedule: Some(Schedule::Every { minutes: 60 }),
            allow: vec![Rule { action: "shell".into(), resource: "date".into() }],
            state: "active".into(),
            ..Automation::default()
        };
        let id = store.add_automation(&a).unwrap();
        let (done, _, _) = run(&store, Job::Approve(id));
        assert!(done.unwrap().result.is_ok(), "approved");
        let a = store.automation(id).unwrap().unwrap();
        assert_eq!(a.standing(), Standing::Active);
        let home = a.home.clone().unwrap();
        let perms = server.read(&format!("/api/session/{home}")).unwrap();
        assert_eq!(perms["data"]["permissions"], ruleset(&a.allow), "the allow-list is the home session's permissions");
        let (done, _, snap) = run(&store, Job::RunNow(id));
        assert!(done.unwrap().result.is_ok(), "ran");
        println!("remote: {:?}", snap.unwrap().remote.get(&id));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
        let run_id = loop {
            assert!(std::time::Instant::now() < deadline, "the run never ended");
            std::thread::sleep(std::time::Duration::from_secs(3));
            refresh(&store, &server, chrono::Utc::now().timestamp());
            let runs = store.automation_runs().unwrap();
            println!("runs: {runs:?}");
            if let Some(r) = runs.into_iter().find(|r| r.outcome != Outcome::Running) {
                break r;
            }
        };
        assert_eq!(run_id.outcome, Outcome::Finished, "date was allowed: no permission asked");
        assert!(store.agent_sessions().unwrap().iter().any(|s| s.id == run_id.session && s.owner == Owner::Automation), "recorded as a session");
        let (done, _, _) = run(&store, Job::Delete(id));
        assert!(done.unwrap().result.is_ok(), "deleted");
        assert!(store.automations().unwrap().is_empty() && store.agent_sessions().unwrap().is_empty());
        assert!(server.read(&format!("/api/session/{home}")).is_err(), "its home session went");
        assert!(!std::path::Path::new(a.directory.as_deref().unwrap()).exists(), "and its folder");
    }

    #[test]
    fn slugs_name_folders() {
        assert_eq!(slug("Ticket triage!"), "ticket-triage");
        assert_eq!(slug("!!"), "automation");
    }
}
