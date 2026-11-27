//! T3 Code sessions, read straight from T3's state database (read-only, WAL, safe beside the
//! running app). The schema is internal to T3, so this checks its projection version and reports
//! a clear error when it moves, rather than guessing.

use std::path::PathBuf;

use rusqlite::{Connection, OpenFlags};

use super::oauth::Error;
use crate::model::{Session, SessionState, ticket_keys};

const QUERY: &str = include_str!("t3_sessions.sql");
/// `orchestration_v2_projection_metadata.schema_version` this was written against.
const SCHEMA_VERSION: i64 = 2;

fn userdata() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    home.join(".t3/userdata")
}

pub fn db_path() -> PathBuf {
    userdata().join("statev2.sqlite")
}

/// This machine's T3 environment id: the first half of a thread's app path.
fn environment_id() -> Option<String> {
    let id = std::fs::read_to_string(userdata().join("environment-id")).ok()?;
    let id = id.trim();
    (!id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')).then(|| id.to_string())
}

/// The link T3 routes to a thread (its `promptLinkAppPath`: `t3code://threads/<env>/<thread>`).
pub fn thread_url(environment: &str, thread: &str) -> String {
    format!("t3code://threads/{environment}/{thread}")
}

/// Whether T3 Code looks installed (its state database exists).
pub fn installed() -> bool {
    db_path().exists()
}

pub struct T3 {
    conn: Connection,
    last_sequence: Option<i64>,
    environment: Option<String>,
    /// The Jira project key, to link sessions to tickets.
    project: String,
}

impl T3 {
    pub fn open(project: &str) -> Result<T3, Error> {
        let path = db_path();
        if !path.exists() {
            return Err("T3 Code's state database isn't there (is T3 installed?)".into());
        }
        let conn = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
        conn.busy_timeout(std::time::Duration::from_secs(2))?;
        let version: i64 = conn.query_row(
            "SELECT schema_version FROM orchestration_v2_projection_metadata WHERE projection_name = 'thread-projections'",
            [],
            |r| r.get(0),
        )?;
        if version != SCHEMA_VERSION {
            return Err(format!("T3's data format changed (v{version}, expected v{SCHEMA_VERSION}); sessions need updating").into());
        }
        Ok(T3 { conn, last_sequence: None, environment: environment_id(), project: project.into() })
    }

    /// The projection's sequence number: it moves whenever any thread changes.
    fn sequence(&self) -> Result<i64, Error> {
        Ok(self.conn.query_row(
            "SELECT last_sequence FROM orchestration_v2_projection_metadata WHERE projection_name = 'thread-projections'",
            [],
            |r| r.get(0),
        )?)
    }

    /// Sessions, if anything changed since the last call (always on the first).
    pub fn changed_sessions(&mut self) -> Result<Option<Vec<Session>>, Error> {
        let seq = self.sequence()?;
        if self.last_sequence == Some(seq) {
            return Ok(None);
        }
        let sessions = self.sessions()?;
        self.last_sequence = Some(seq);
        Ok(Some(sessions))
    }

    pub fn sessions(&self) -> Result<Vec<Session>, Error> {
        let mut stmt = self.conn.prepare_cached(QUERY)?;
        let rows = stmt.query_map([], |r| {
            Ok(Row {
                id: r.get("thread_id")?,
                title: r.get::<_, Option<String>>("title")?.unwrap_or_default(),
                provider: r.get::<_, Option<String>>("default_provider")?.unwrap_or_default(),
                branch: r.get("branch")?,
                project: r.get::<_, Option<String>>("project")?.unwrap_or_default(),
                first_prompt: r.get("first_prompt")?,
                state: r.get("state")?,
                last_activity: r.get::<_, Option<String>>("last_activity")?.unwrap_or_default(),
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            if let Some(mut s) = row?.into_session(&self.project) {
                s.url = self.environment.as_deref().map(|env| thread_url(env, &s.id));
                out.push(s);
            }
        }
        Ok(out)
    }
}

struct Row {
    id: String,
    title: String,
    provider: String,
    branch: Option<String>,
    project: String,
    first_prompt: Option<String>,
    state: String,
    last_activity: String,
}

impl Row {
    /// None for settled (archived) threads.
    fn into_session(self, project: &str) -> Option<Session> {
        let state = match self.state.as_str() {
            "waiting:approval" => SessionState::WaitingApproval,
            "waiting:input" => SessionState::WaitingInput,
            "finished:unreviewed" => SessionState::Finished,
            "failed" => SessionState::Failed,
            "running" => SessionState::Running,
            "idle" => SessionState::Idle,
            _ => return None,
        };
        let ticket_key = ticket_key(&self.title, self.branch.as_deref(), self.first_prompt.as_deref(), project);
        Some(Session {
            title: if self.title.trim().is_empty() { "Untitled session".into() } else { self.title },
            provider: provider_name(&self.provider),
            project: self.project.rsplit('/').next().unwrap_or_default().to_string(),
            branch: self.branch,
            state,
            ticket_key,
            last_activity: self.last_activity,
            url: None,
            id: self.id,
        })
    }
}

/// The first ticket key in the title, else the branch, else the first prompt (a `/ticket <url>`
/// prompt names its ticket first).
fn ticket_key(title: &str, branch: Option<&str>, first_prompt: Option<&str>, project: &str) -> Option<String> {
    [Some(title), branch, first_prompt].into_iter().flatten().find_map(|t| ticket_keys(t, project).into_iter().next())
}

fn provider_name(p: &str) -> String {
    match p {
        "claudeAgent" | "claude" => "Claude".into(),
        "codex" => "Codex".into(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticket_key_priority() {
        assert_eq!(ticket_key("ENROLY-1 fix", Some("enroly-2-x"), Some("ENROLY-3"), "ENROLY").as_deref(), Some("ENROLY-1"));
        assert_eq!(ticket_key("Fix", Some("feature/enroly-2-x"), Some("ENROLY-3"), "ENROLY").as_deref(), Some("ENROLY-2"));
        let prompt = "/ticket https://enroly.atlassian.net/browse/ENROLY-6248 also see ENROLY-6190";
        assert_eq!(ticket_key("Fix", Some("feature/oliver3"), Some(prompt), "ENROLY").as_deref(), Some("ENROLY-6248"));
        assert_eq!(ticket_key("Fix", None, None, "ENROLY"), None);
    }

    #[test]
    fn thread_links() {
        assert_eq!(thread_url("env-1", "thread-2"), "t3code://threads/env-1/thread-2");
    }

    #[test]
    fn settled_threads_are_dropped() {
        let row = |state: &str| Row {
            id: "t".into(),
            title: String::new(),
            provider: "claudeAgent".into(),
            branch: None,
            project: "/Users/me/work/cas-shield".into(),
            first_prompt: None,
            state: state.into(),
            last_activity: String::new(),
        };
        assert!(row("idle:settled").into_session("ENROLY").is_none());
        let s = row("waiting:input").into_session("ENROLY").unwrap();
        assert_eq!((s.state, s.provider.as_str(), s.project.as_str(), s.title.as_str()), (SessionState::WaitingInput, "Claude", "cas-shield", "Untitled session"));
    }

    /// Reads the real T3 database: `cargo test live_t3 -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_t3() {
        let mut t3 = T3::open("ENROLY").unwrap();
        let sessions = t3.changed_sessions().unwrap().unwrap();
        for s in &sessions {
            println!("{:?} {} key={:?} {} link={}", s.state, s.provider, s.ticket_key, s.last_activity, s.url.is_some());
        }
        assert!(t3.changed_sessions().unwrap().is_none(), "no change, no requery");
    }
}
