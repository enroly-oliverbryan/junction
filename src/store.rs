//! Local SQLite cache. The UI renders from it at startup, so the app opens instantly and works
//! offline; sources replace their rows after each successful fetch.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};

use crate::model::{AgentSession, CalEvent, CommitState, CommitSuggestion, PrState, PrSuggestion, PullRequest, Ticket};
use crate::sources::automations::{Automation, Outcome, Run, Schedule};
use crate::sources::pr_watch::Row as WatchRow;

pub struct Store {
    conn: Connection,
}

/// An agent session's first prompt, kept so a failed send goes again with the same message id.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FirstPrompt {
    pub text: String,
    pub message_id: String,
    /// Files attached in the Start agent dialog: inline (images, PDFs) and by path.
    pub files: Vec<opencode_kit::model::Attachment>,
    pub paths: Vec<opencode_kit::client::PathAttachment>,
}

impl FirstPrompt {
    /// Nothing to send: the session starts with no prompt.
    pub fn is_empty(&self) -> bool {
        self.text.is_empty() && self.files.is_empty() && self.paths.is_empty()
    }
}

/// Last sync outcome for one source.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SyncState {
    /// Unix seconds of the last successful sync.
    pub last_ok: Option<i64>,
    pub last_error: Option<String>,
}

/// `~/Library/Application Support/Junction`: the cache, and the folders of sessions without a checkout.
pub fn app_dir() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    home.join("Library/Application Support/Junction")
}

pub fn default_path() -> PathBuf {
    app_dir().join("junction.db")
}

impl Store {
    pub fn open(path: &Path) -> rusqlite::Result<Store> {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        Self::init(Connection::open(path)?)
    }

    /// Another connection to the same database, for work on its own thread. None in memory.
    pub fn reopen(&self) -> Option<rusqlite::Result<Store>> {
        Some(Store::open(&self.path()?))
    }

    /// The database's file. None in memory.
    pub fn path(&self) -> Option<PathBuf> {
        self.conn.path().filter(|p| !p.is_empty()).map(PathBuf::from)
    }

    #[cfg(test)]
    pub fn in_memory() -> rusqlite::Result<Store> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> rusqlite::Result<Store> {
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA busy_timeout = 2000;")?;
        let mut store = Store { conn };
        store.migrate()?;
        Ok(store)
    }

    /// Brings the schema up to `MIGRATIONS.len()`, recorded in `PRAGMA user_version`: each step
    /// runs once, in a transaction with the version bump. A database from a newer Junction is
    /// left alone.
    fn migrate(&mut self) -> rusqlite::Result<()> {
        let version: i64 = self.conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        let version = usize::try_from(version).unwrap_or(0);
        for (i, step) in MIGRATIONS.iter().enumerate().skip(version) {
            let tx = self.conn.transaction()?;
            tx.execute_batch(step)?;
            tx.execute_batch(&format!("PRAGMA user_version = {}", i + 1))?;
            tx.commit()?;
        }
        Ok(())
    }
}

/// The schema's steps, oldest first. Never edit or reorder one that shipped: add a step. The
/// first is the schema from before versioning, so it's written to apply over it too.
const MIGRATIONS: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS tickets (
                 key        TEXT PRIMARY KEY,
                 data       TEXT NOT NULL,
                 fetched_at INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS prs (
                 id         TEXT PRIMARY KEY,
                 data       TEXT NOT NULL,
                 fetched_at INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS events (
                 id         TEXT PRIMARY KEY,
                 data       TEXT NOT NULL,
                 fetched_at INTEGER NOT NULL
             );
             -- Quick notes were removed.
             DROP TABLE IF EXISTS notes;
             CREATE TABLE IF NOT EXISTS settings (
                 key   TEXT PRIMARY KEY,
                 value TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS sync_state (
                 source     TEXT PRIMARY KEY,
                 last_ok    INTEGER,
                 last_error TEXT
             );
             -- OpenCode sessions started from a ticket. Written once the session exists and
             -- before its first prompt goes, so a failed send is retried in the same session.
             CREATE TABLE IF NOT EXISTS agent_sessions (
                 session_id TEXT PRIMARY KEY,
                 ticket_key TEXT NOT NULL,
                 service    TEXT NOT NULL,
                 checkout   TEXT NOT NULL,
                 directory  TEXT NOT NULL,
                 worktree   INTEGER NOT NULL,
                 title      TEXT NOT NULL,
                 prompt     TEXT NOT NULL,
                 message_id TEXT NOT NULL,
                 created_at INTEGER NOT NULL,
                 sent_at    INTEGER,
                 error      TEXT
             );
             -- Commits agents suggested (`commits.rs`). Not a cache either: the user's record of
             -- what they committed or dismissed.
             CREATE TABLE IF NOT EXISTS commit_suggestions (
                 id          INTEGER PRIMARY KEY AUTOINCREMENT,
                 session_id  TEXT NOT NULL,
                 directory   TEXT NOT NULL,
                 message     TEXT NOT NULL,
                 files       TEXT NOT NULL,
                 fingerprint TEXT NOT NULL,
                 created_at  INTEGER NOT NULL,
                 state       TEXT NOT NULL DEFAULT 'pending',
                 sha         TEXT
             );",
    // Files attached to an agent session's first prompt, kept until it's sent: inline ones with
    // their bytes, by-path ones (`path` set) for the server to read.
    "CREATE TABLE IF NOT EXISTS first_prompt_files (
         session_id TEXT NOT NULL,
         position   INTEGER NOT NULL,
         name       TEXT NOT NULL,
         mime       TEXT NOT NULL,
         path       TEXT,
         bytes      BLOB,
         PRIMARY KEY (session_id, position)
     );",
    // Pull requests agents suggested (`pr_suggest.rs`), kept as commit suggestions are.
    "CREATE TABLE IF NOT EXISTS pr_suggestions (
         id         INTEGER PRIMARY KEY AUTOINCREMENT,
         session_id TEXT NOT NULL,
         directory  TEXT NOT NULL,
         title      TEXT NOT NULL,
         body       TEXT NOT NULL,
         base       TEXT NOT NULL,
         number     INTEGER,
         created_at INTEGER NOT NULL,
         state      TEXT NOT NULL DEFAULT 'pending',
         url        TEXT
     );",
    // What a session was to Junction: '' an ordinary one, 'master' the master's, 'master-archived'
    // one a fresh start replaced. Dropped with the master, below.
    "ALTER TABLE agent_sessions ADD COLUMN role TEXT NOT NULL DEFAULT '';",
    // Emoji agents reacted to my prompts with (`react_tool`, `reactions.rs`), by message id, in
    // the order they came.
    "CREATE TABLE IF NOT EXISTS message_reactions (
         message_id TEXT NOT NULL,
         session_id TEXT NOT NULL,
         emoji      TEXT NOT NULL,
         position   INTEGER NOT NULL,
         created_at INTEGER NOT NULL,
         PRIMARY KEY (message_id, emoji)
     );",
    // Review feedback on my open pull requests (the master's, since removed), by GitHub's node id:
    // 'old' (there when its pull request was first watched), 'new' (to send), 'delivered' (to
    // `session_id`), 'unrouted' (no session worked on it) or 'dropped' (its pull request left).
    // `pr_feedback_watch` holds the pull requests watched, so one's first look marks what it has
    // as old.
    "CREATE TABLE IF NOT EXISTS pr_feedback (
         id         TEXT PRIMARY KEY,
         pr         TEXT NOT NULL,
         data       TEXT NOT NULL,
         state      TEXT NOT NULL,
         session_id TEXT,
         seen_at    INTEGER NOT NULL
     );
     CREATE TABLE IF NOT EXISTS pr_feedback_watch (
         pr    TEXT PRIMARY KEY,
         since INTEGER NOT NULL
     );",
    // The master is gone: its sessions' records, their role and the review feedback it gated.
    "DELETE FROM first_prompt_files WHERE session_id IN (SELECT session_id FROM agent_sessions WHERE role != '');
     DELETE FROM agent_sessions WHERE role != '';
     ALTER TABLE agent_sessions DROP COLUMN role;
     DROP TABLE IF EXISTS pr_feedback;
     DROP TABLE IF EXISTS pr_feedback_watch;",
    // PR watching (`sources/pr_watch.rs`), by pull request id: the eye's choice (`watch`, NULL
    // following the default), the last look's state (`looked` once there was one), the wakes in
    // a row, the session last woken, and the pull request as last on the board. `pr_watch_seen`
    // holds the feedback seen on each, by GitHub's node id.
    "CREATE TABLE IF NOT EXISTS pr_watch (
         pr          TEXT PRIMARY KEY,
         watch       INTEGER,
         looked      INTEGER NOT NULL DEFAULT 0,
         head        TEXT NOT NULL DEFAULT '',
         ci_seen     TEXT NOT NULL DEFAULT '[]',
         conflicting INTEGER NOT NULL DEFAULT 0,
         wakes       INTEGER NOT NULL DEFAULT 0,
         session     TEXT,
         unrouted    INTEGER NOT NULL DEFAULT 0,
         data        TEXT
     );
     CREATE TABLE IF NOT EXISTS pr_watch_seen (
         pr TEXT NOT NULL,
         id TEXT NOT NULL,
         PRIMARY KEY (pr, id)
     );",
    // Pull requests whose tickets were moved to the ready status in Jira, or that were already
    // ready when moving was turned on (`sources/jira_moves.rs`): each moves its tickets once.
    "CREATE TABLE IF NOT EXISTS jira_moved_prs (
         pr TEXT PRIMARY KEY,
         at INTEGER NOT NULL
     );",
    // Each session's `JUNCTION_PORT`, picked when its first terminal starts (`terminal.rs`).
    "CREATE TABLE IF NOT EXISTS session_ports (
         session_id TEXT PRIMARY KEY,
         port INTEGER NOT NULL
     );",
    // Whose a session is (`model::Owner`): '' the user's own, 'master' the Master session,
    // 'by-master' one Master started or was handed, 'automation' an automation's run.
    "ALTER TABLE agent_sessions ADD COLUMN owner TEXT NOT NULL DEFAULT '';",
    // What last woke a watched pull request's session (`pr_watch::description`), for Master's
    // `list_watches`.
    "ALTER TABLE pr_watch ADD COLUMN last_woke TEXT NOT NULL DEFAULT '';",
    // Automations (`sources/automations.rs`, `docs/AUTOMATIONS.md`): the user's record of each,
    // scheduled by OpenCode once approved (`opencode_id`), its runs children of `home`.
    "CREATE TABLE IF NOT EXISTS automations (
         id          INTEGER PRIMARY KEY,
         name        TEXT NOT NULL,
         prompt      TEXT NOT NULL,
         schedule    TEXT NOT NULL,
         checkout    TEXT,
         worktree    INTEGER NOT NULL DEFAULT 0,
         model       TEXT,
         allow       TEXT NOT NULL DEFAULT '[]',
         state       TEXT NOT NULL DEFAULT 'active',
         approved    TEXT NOT NULL DEFAULT '',
         failures    INTEGER NOT NULL DEFAULT 0,
         opencode_id TEXT,
         home        TEXT,
         directory   TEXT,
         created_at  INTEGER NOT NULL,
         updated_at  INTEGER NOT NULL
     );
     CREATE TABLE IF NOT EXISTS automation_runs (
         session_id TEXT PRIMARY KEY,
         automation INTEGER NOT NULL,
         outcome    TEXT NOT NULL DEFAULT 'running',
         cleaned    INTEGER NOT NULL DEFAULT 0,
         started_at INTEGER NOT NULL,
         ended_at   INTEGER
     );",
];

impl Store {
    pub fn tickets(&self) -> rusqlite::Result<Vec<Ticket>> {
        let mut stmt = self.conn.prepare("SELECT data FROM tickets ORDER BY key")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        // A row that no longer deserialises (the struct changed) is skipped; the next sync rewrites it.
        Ok(rows.filter_map(|r| r.ok()).filter_map(|s| serde_json::from_str(&s).ok()).collect())
    }

    pub fn prs(&self) -> rusqlite::Result<Vec<PullRequest>> {
        let mut stmt = self.conn.prepare("SELECT data FROM prs ORDER BY id")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        Ok(rows.filter_map(|r| r.ok()).filter_map(|s| serde_json::from_str(&s).ok()).collect())
    }

    pub fn events(&self) -> rusqlite::Result<Vec<CalEvent>> {
        let mut stmt = self.conn.prepare("SELECT data FROM events")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut v: Vec<CalEvent> = rows.filter_map(|r| r.ok()).filter_map(|s| serde_json::from_str(&s).ok()).collect();
        v.sort_by_key(|e| (e.start, e.end));
        Ok(v)
    }

    /// Replaces today's events with this fetch's result and records the sync.
    pub fn replace_events(&mut self, events: &[CalEvent], now: i64) -> rusqlite::Result<()> {
        let rows = events.iter().map(|e| (e.id.as_str(), serde_json::to_string(e).expect("CalEvent serialises")));
        self.replace("events", "id", "calendar", rows, now)
    }

    /// Replaces every ticket with this fetch's result and records the sync.
    pub fn replace_tickets(&mut self, tickets: &[Ticket], now: i64) -> rusqlite::Result<()> {
        let rows = tickets.iter().map(|t| (t.key.as_str(), serde_json::to_string(t).expect("Ticket serialises")));
        self.replace("tickets", "key", "jira", rows, now)
    }

    /// Replaces every pull request with this fetch's result and records the sync.
    pub fn replace_prs(&mut self, prs: &[PullRequest], now: i64) -> rusqlite::Result<()> {
        let rows = prs.iter().map(|p| (p.id.as_str(), serde_json::to_string(p).expect("PullRequest serialises")));
        self.replace("prs", "id", "github", rows, now)
    }

    fn replace<'a>(
        &mut self,
        table: &str,
        id_col: &str,
        source: &str,
        rows: impl Iterator<Item = (&'a str, String)>,
        now: i64,
    ) -> rusqlite::Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(&format!("DELETE FROM {table}"), [])?;
        {
            let mut ins = tx.prepare(&format!("INSERT INTO {table} ({id_col}, data, fetched_at) VALUES (?1, ?2, ?3)"))?;
            for (id, data) in rows {
                ins.execute(params![id, data, now])?;
            }
        }
        tx.execute(
            "INSERT INTO sync_state (source, last_ok, last_error) VALUES (?1, ?2, NULL)
             ON CONFLICT(source) DO UPDATE SET last_ok = excluded.last_ok, last_error = NULL",
            params![source, now],
        )?;
        tx.commit()
    }

    pub fn record_error(&self, source: &str, error: &str) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO sync_state (source, last_error) VALUES (?1, ?2)
             ON CONFLICT(source) DO UPDATE SET last_error = excluded.last_error",
            params![source, error],
        )?;
        Ok(())
    }

    pub fn setting(&self, key: &str) -> rusqlite::Result<Option<String>> {
        self.conn.query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| r.get(0)).optional()
    }

    pub fn set_setting(&self, key: &str, value: &str) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn delete_setting(&self, key: &str) -> rusqlite::Result<()> {
        self.conn.execute("DELETE FROM settings WHERE key = ?1", [key])?;
        Ok(())
    }

    /// Every agent session, newest first.
    pub fn agent_sessions(&self) -> rusqlite::Result<Vec<AgentSession>> {
        let mut stmt = self.conn.prepare(
            "SELECT session_id, ticket_key, service, checkout, directory, worktree, title, created_at, sent_at IS NOT NULL, error, owner
             FROM agent_sessions ORDER BY created_at DESC, session_id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(AgentSession {
                id: r.get(0)?,
                ticket_key: r.get(1)?,
                service: r.get(2)?,
                checkout: r.get(3)?,
                directory: r.get(4)?,
                worktree: r.get(5)?,
                title: r.get(6)?,
                created_at: r.get(7)?,
                sent: r.get(8)?,
                error: r.get(9)?,
                owner: crate::model::Owner::parse(&r.get::<_, String>(10)?),
            })
        })?;
        rows.collect()
    }

    /// Records a session before its first prompt is sent, with that prompt and its message id.
    pub fn add_agent_session(&self, s: &AgentSession, prompt: &FirstPrompt) -> rusqlite::Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO agent_sessions (session_id, ticket_key, service, checkout, directory, worktree, title, prompt, message_id, created_at, owner)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![s.id, s.ticket_key, s.service, s.checkout, s.directory, s.worktree, s.title, prompt.text, prompt.message_id, s.created_at, s.owner.as_str()],
        )?;
        let mut insert = tx.prepare("INSERT INTO first_prompt_files (session_id, position, name, mime, path, bytes) VALUES (?1, ?2, ?3, ?4, ?5, ?6)")?;
        let mut position = 0;
        for f in &prompt.files {
            insert.execute(params![s.id, position, f.name, f.mime, None::<String>, &f.bytes[..]])?;
            position += 1;
        }
        for p in &prompt.paths {
            insert.execute(params![s.id, position, p.name, p.mime, p.path, None::<Vec<u8>>])?;
            position += 1;
        }
        drop(insert);
        tx.commit()
    }

    /// The first prompt as recorded, to send again.
    pub fn first_prompt(&self, session_id: &str) -> rusqlite::Result<Option<FirstPrompt>> {
        let Some(mut prompt) = self
            .conn
            .query_row("SELECT prompt, message_id FROM agent_sessions WHERE session_id = ?1", [session_id], |r| {
                Ok(FirstPrompt { text: r.get(0)?, message_id: r.get(1)?, ..FirstPrompt::default() })
            })
            .optional()?
        else {
            return Ok(None);
        };
        let mut stmt = self.conn.prepare("SELECT name, mime, path, bytes FROM first_prompt_files WHERE session_id = ?1 ORDER BY position")?;
        let mut rows = stmt.query([session_id])?;
        while let Some(r) = rows.next()? {
            let (name, mime): (String, String) = (r.get(0)?, r.get(1)?);
            match r.get::<_, Option<String>>(2)? {
                Some(path) => prompt.paths.push(opencode_kit::client::PathAttachment { name, mime, path, mentions: Vec::new() }),
                None => {
                    let bytes: Vec<u8> = r.get::<_, Option<Vec<u8>>>(3)?.unwrap_or_default();
                    prompt.files.push(opencode_kit::model::Attachment { name, mime, bytes: bytes.into(), media: None });
                }
            }
        }
        Ok(Some(prompt))
    }

    /// Whose the session is (Take over, Hand to Master).
    /// Every automation, oldest first (`sources/automations.rs`).
    pub fn automations(&self) -> rusqlite::Result<Vec<Automation>> {
        let mut stmt = self.conn.prepare(&format!("SELECT {AUTOMATION_COLUMNS} FROM automations ORDER BY id"))?;
        let rows = stmt.query_map([], automation_row)?;
        rows.collect()
    }

    pub fn automation(&self, id: i64) -> rusqlite::Result<Option<Automation>> {
        self.conn.query_row(&format!("SELECT {AUTOMATION_COLUMNS} FROM automations WHERE id = ?1"), [id], automation_row).optional()
    }

    /// Adds `a` (its `id` ignored), returning its id.
    pub fn add_automation(&self, a: &Automation) -> rusqlite::Result<i64> {
        self.conn.execute(
            "INSERT INTO automations (name, prompt, schedule, checkout, worktree, model, allow, state, approved, failures, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![a.name, a.prompt, schedule_json(a), a.checkout, a.worktree, a.model_label(), allow_json(a), a.state, a.approved, a.failures, a.created_at, a.updated_at],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Writes `a`'s settings (name, prompt, schedule, checkout, worktree, model, allow-list): what
    /// Master's `update_automation` changes.
    pub fn update_automation(&self, a: &Automation, now: i64) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE automations SET name = ?2, prompt = ?3, schedule = ?4, checkout = ?5, worktree = ?6, model = ?7, allow = ?8, updated_at = ?9 WHERE id = ?1",
            params![a.id, a.name, a.prompt, schedule_json(a), a.checkout, a.worktree, a.model_label(), allow_json(a), now],
        )?;
        Ok(())
    }

    pub fn set_automation_home(&self, id: i64, home: &str, directory: &str) -> rusqlite::Result<()> {
        self.conn.execute("UPDATE automations SET home = ?2, directory = ?3 WHERE id = ?1", params![id, home, directory])?;
        Ok(())
    }

    pub fn set_automation_opencode(&self, id: i64, opencode_id: &str) -> rusqlite::Result<()> {
        self.conn.execute("UPDATE automations SET opencode_id = ?2 WHERE id = ?1", params![id, opencode_id])?;
        Ok(())
    }

    /// Approved as `fingerprint`: active again, its failures cleared.
    pub fn set_automation_approved(&self, id: i64, fingerprint: &str, now: i64) -> rusqlite::Result<()> {
        self.conn.execute("UPDATE automations SET approved = ?2, state = 'active', failures = 0, updated_at = ?3 WHERE id = ?1", params![id, fingerprint, now])?;
        Ok(())
    }

    /// Its state, and its failures in a row when given.
    pub fn set_automation_state(&self, id: i64, state: &str, failures: Option<u32>, now: i64) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE automations SET state = ?2, failures = COALESCE(?3, failures), updated_at = ?4 WHERE id = ?1",
            params![id, state, failures, now],
        )?;
        Ok(())
    }

    /// The automation and its runs' rows (their sessions' records are the caller's).
    pub fn delete_automation(&self, id: i64) -> rusqlite::Result<()> {
        self.conn.execute("DELETE FROM automation_runs WHERE automation = ?1", [id])?;
        self.conn.execute("DELETE FROM automations WHERE id = ?1", [id])?;
        Ok(())
    }

    /// Every run Junction heard of, newest first.
    pub fn automation_runs(&self) -> rusqlite::Result<Vec<Run>> {
        let mut stmt = self.conn.prepare("SELECT session_id, automation, outcome, cleaned, started_at, ended_at FROM automation_runs ORDER BY started_at DESC, session_id DESC")?;
        let rows = stmt.query_map([], |r| {
            Ok(Run { session: r.get(0)?, automation: r.get(1)?, outcome: Outcome::parse(&r.get::<_, String>(2)?), cleaned: r.get(3)?, started_at: r.get(4)?, ended_at: r.get(5)? })
        })?;
        rows.collect()
    }

    /// Records a run: its row, and its session as one of Junction's (`Owner::Automation`).
    pub fn add_automation_run(&self, session: &AgentSession, automation: i64, outcome: Outcome, started_at: i64) -> rusqlite::Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "INSERT OR IGNORE INTO agent_sessions (session_id, ticket_key, service, checkout, directory, worktree, title, prompt, message_id, created_at, sent_at, owner)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, '', '', ?8, ?8, ?9)",
            params![session.id, session.ticket_key, session.service, session.checkout, session.directory, session.worktree, session.title, session.created_at, session.owner.as_str()],
        )?;
        tx.execute(
            "INSERT OR IGNORE INTO automation_runs (session_id, automation, outcome, started_at) VALUES (?1, ?2, ?3, ?4)",
            params![session.id, automation, outcome.as_str(), started_at],
        )?;
        tx.commit()
    }

    pub fn set_run_outcome(&self, session: &str, outcome: Outcome, at: i64) -> rusqlite::Result<()> {
        self.conn.execute("UPDATE automation_runs SET outcome = ?2, ended_at = ?3 WHERE session_id = ?1", params![session, outcome.as_str(), at])?;
        Ok(())
    }

    pub fn set_run_cleaned(&self, session: &str) -> rusqlite::Result<()> {
        self.conn.execute("UPDATE automation_runs SET cleaned = 1 WHERE session_id = ?1", [session])?;
        Ok(())
    }

    /// The sessions with a pending commit or pull request suggestion.
    pub fn pending_suggestion_sessions(&self) -> rusqlite::Result<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT session_id FROM commit_suggestions WHERE state = 'pending' UNION SELECT session_id FROM pr_suggestions WHERE state = 'pending'",
        )?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        rows.collect()
    }

    pub fn set_agent_owner(&self, session_id: &str, owner: crate::model::Owner) -> rusqlite::Result<()> {
        self.conn.execute("UPDATE agent_sessions SET owner = ?2 WHERE session_id = ?1", params![session_id, owner.as_str()])?;
        Ok(())
    }

    pub fn rename_agent_session(&self, session_id: &str, title: &str) -> rusqlite::Result<()> {
        self.conn.execute("UPDATE agent_sessions SET title = ?2 WHERE session_id = ?1", params![session_id, title])?;
        Ok(())
    }

    /// A session moved to another folder (`session.moved`), maybe in another checkout.
    pub fn move_agent_session(&self, session_id: &str, directory: &str, checkout: &str, worktree: bool) -> rusqlite::Result<()> {
        self.conn.execute("UPDATE agent_sessions SET directory = ?2, checkout = ?3, worktree = ?4 WHERE session_id = ?1", params![session_id, directory, checkout, worktree])?;
        Ok(())
    }

    pub fn delete_agent_session(&self, session_id: &str) -> rusqlite::Result<()> {
        self.conn.execute("DELETE FROM agent_sessions WHERE session_id = ?1", [session_id])?;
        self.conn.execute("DELETE FROM first_prompt_files WHERE session_id = ?1", [session_id])?;
        self.conn.execute("DELETE FROM session_ports WHERE session_id = ?1", [session_id])?;
        Ok(())
    }

    /// Every session's `JUNCTION_PORT` (`terminal.rs`).
    pub fn session_ports(&self) -> rusqlite::Result<Vec<(String, u16)>> {
        let mut stmt = self.conn.prepare("SELECT session_id, port FROM session_ports")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, u16>(1)?)))?;
        rows.collect()
    }

    /// Session `session_id`'s `JUNCTION_PORT`, if it has one.
    pub fn session_port(&self, session_id: &str) -> rusqlite::Result<Option<u16>> {
        self.conn.query_row("SELECT port FROM session_ports WHERE session_id = ?1", [session_id], |r| r.get(0)).optional()
    }

    pub fn set_session_port(&self, session_id: &str, port: u16) -> rusqlite::Result<()> {
        self.conn.execute("INSERT OR REPLACE INTO session_ports (session_id, port) VALUES (?1, ?2)", params![session_id, port])?;
        Ok(())
    }

    /// A send of the first prompt is under way again: no error until it answers.
    pub fn clear_first_prompt_error(&self, session_id: &str) -> rusqlite::Result<()> {
        self.conn.execute("UPDATE agent_sessions SET error = NULL WHERE session_id = ?1", [session_id])?;
        Ok(())
    }

    /// The first prompt went (`error` None at `now`), or didn't.
    pub fn first_prompt_result(&self, session_id: &str, error: Option<&str>, now: i64) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE agent_sessions SET sent_at = CASE WHEN ?2 IS NULL THEN ?3 ELSE sent_at END, error = ?2 WHERE session_id = ?1",
            params![session_id, error, now],
        )?;
        // Sent, its files are the server's now.
        if error.is_none() {
            self.conn.execute("DELETE FROM first_prompt_files WHERE session_id = ?1", [session_id])?;
        }
        Ok(())
    }

    /// Every pull request's watch (`sources/pr_watch.rs`).
    pub fn pr_watch_rows(&self) -> rusqlite::Result<Vec<WatchRow>> {
        let mut stmt = self.conn.prepare("SELECT pr, watch, looked, head, ci_seen, conflicting, wakes, session, unrouted, data, last_woke FROM pr_watch ORDER BY pr")?;
        let rows = stmt.query_map([], |r| {
            Ok(WatchRow {
                pr: r.get(0)?,
                watch: r.get(1)?,
                looked: r.get(2)?,
                head: r.get(3)?,
                ci_seen: serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default(),
                conflicting: r.get(5)?,
                wakes: r.get(6)?,
                session: r.get(7)?,
                unrouted: r.get(8)?,
                data: r.get::<_, Option<String>>(9)?.and_then(|d| serde_json::from_str(&d).ok()),
                last_woke: r.get(10)?,
            })
        })?;
        rows.collect()
    }

    /// The feedback seen on a watched pull request, by GitHub's node id.
    pub fn pr_watch_seen(&self, pr: &str) -> rusqlite::Result<std::collections::HashSet<String>> {
        let mut stmt = self.conn.prepare("SELECT id FROM pr_watch_seen WHERE pr = ?1")?;
        let rows = stmt.query_map([pr], |r| r.get::<_, String>(0))?;
        rows.collect()
    }

    /// The eye's choice for a pull request (None: the default), which also resets its wakes in a
    /// row and whether it found a session.
    pub fn set_pr_watch(&self, pr: &str, watch: Option<bool>) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO pr_watch (pr, watch) VALUES (?1, ?2)
             ON CONFLICT (pr) DO UPDATE SET watch = excluded.watch, wakes = 0, unrouted = 0",
            params![pr, watch],
        )?;
        Ok(())
    }

    /// A prompt from me in `session`: the pull requests it was woken for start counting again.
    pub fn reset_pr_wakes(&self, session: &str) -> rusqlite::Result<usize> {
        self.conn.execute("UPDATE pr_watch SET wakes = 0 WHERE session = ?1 AND wakes > 0", [session])
    }

    /// Records a look at a watched pull request (`pr_watch::step`) and how it went for its session.
    pub fn pr_watch_look(&self, pr: &PullRequest, step: &crate::sources::pr_watch::Step, wake: &crate::sources::pr_watch::Wake) -> rusqlite::Result<()> {
        use crate::sources::pr_watch::Wake;
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("INSERT OR IGNORE INTO pr_watch (pr) VALUES (?1)", [&pr.id])?;
        tx.execute(
            "UPDATE pr_watch SET looked = 1, head = ?2, ci_seen = ?3, conflicting = ?4, data = ?5 WHERE pr = ?1",
            params![pr.id, step.head, serde_json::to_string(&step.ci_seen).expect("strings serialise"), step.conflicting, serde_json::to_string(pr).expect("PullRequest serialises")],
        )?;
        match wake {
            Wake::None => {}
            Wake::Unrouted => {
                tx.execute("UPDATE pr_watch SET unrouted = 1 WHERE pr = ?1", [&pr.id])?;
            }
            Wake::Sent { session, counts, why } => {
                tx.execute(
                    "UPDATE pr_watch SET unrouted = 0, session = ?2, wakes = wakes + ?3, last_woke = ?4 WHERE pr = ?1",
                    params![pr.id, session, u32::from(*counts), why],
                )?;
            }
        }
        let mut seen = tx.prepare("INSERT OR IGNORE INTO pr_watch_seen (pr, id) VALUES (?1, ?2)")?;
        for id in &step.seen {
            seen.execute(params![pr.id, id])?;
        }
        drop(seen);
        tx.commit()
    }

    /// A pull request no longer watched: what it saw goes, so watching it again is a first look.
    /// One the eye never set goes whole.
    pub fn pr_watch_unlook(&self, pr: &str) -> rusqlite::Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("DELETE FROM pr_watch WHERE pr = ?1 AND watch IS NULL", [pr])?;
        tx.execute("UPDATE pr_watch SET looked = 0, head = '', ci_seen = '[]', conflicting = 0, wakes = 0, unrouted = 0 WHERE pr = ?1", [pr])?;
        tx.execute("DELETE FROM pr_watch_seen WHERE pr = ?1", [pr])?;
        tx.commit()
    }

    /// A watched pull request merged, closed or gone: its watch ends.
    pub fn pr_watch_end(&self, pr: &str) -> rusqlite::Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("DELETE FROM pr_watch WHERE pr = ?1", [pr])?;
        tx.execute("DELETE FROM pr_watch_seen WHERE pr = ?1", [pr])?;
        tx.commit()
    }

    /// The pull requests whose tickets were moved (or were ready when moving was turned on).
    pub fn moved_prs(&self) -> rusqlite::Result<std::collections::HashSet<String>> {
        let mut stmt = self.conn.prepare("SELECT pr FROM jira_moved_prs")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        rows.collect()
    }

    pub fn mark_prs_moved(&self, prs: &[String], now: i64) -> rusqlite::Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        {
            let mut ins = tx.prepare("INSERT OR IGNORE INTO jira_moved_prs (pr, at) VALUES (?1, ?2)")?;
            for pr in prs {
                ins.execute(params![pr, now])?;
            }
        }
        tx.commit()
    }

    /// Every message's reactions, each message's in the order they came.
    pub fn reactions(&self) -> rusqlite::Result<Vec<(String, Vec<String>)>> {
        let mut stmt = self.conn.prepare("SELECT message_id, emoji FROM message_reactions ORDER BY message_id, position")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut out: Vec<(String, Vec<String>)> = Vec::new();
        for row in rows {
            let (message, emoji) = row?;
            match out.last_mut() {
                Some((m, list)) if *m == message => list.push(emoji),
                _ => out.push((message, vec![emoji])),
            }
        }
        Ok(out)
    }

    /// One message's reactions, in the order they came.
    pub fn reactions_on(&self, message: &str) -> rusqlite::Result<Vec<String>> {
        let mut stmt = self.conn.prepare("SELECT emoji FROM message_reactions WHERE message_id = ?1 ORDER BY position")?;
        let rows = stmt.query_map([message], |r| r.get::<_, String>(0))?;
        rows.collect()
    }

    /// Sets a message's reactions to `all` (what it had, then the new ones: `react_tool::check`),
    /// keeping the ones it had where they were.
    pub fn set_reactions(&self, session: &str, message: &str, all: &[String], now: i64) -> rusqlite::Result<()> {
        for (i, emoji) in all.iter().enumerate() {
            self.conn.execute(
                "INSERT OR IGNORE INTO message_reactions (message_id, session_id, emoji, position, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![message, session, emoji, i as i64, now],
            )?;
        }
        Ok(())
    }

    /// Every pending commit suggestion, oldest first.
    pub fn pending_commits(&self) -> rusqlite::Result<Vec<CommitSuggestion>> {
        let mut stmt = self.conn.prepare(&format!("SELECT {COMMIT_COLUMNS} FROM commit_suggestions WHERE state = 'pending' ORDER BY created_at, id"))?;
        let rows = stmt.query_map([], commit_row)?;
        rows.collect()
    }

    /// Commit suggestion `id`, in whatever state it's in.
    pub fn commit_suggestion(&self, id: i64) -> rusqlite::Result<Option<CommitSuggestion>> {
        self.conn.query_row(&format!("SELECT {COMMIT_COLUMNS} FROM commit_suggestions WHERE id = ?1"), [id], commit_row).optional()
    }

    /// The agent took pending suggestion `id` back; whether it was still pending.
    pub fn retract_commit(&self, id: i64) -> rusqlite::Result<bool> {
        Ok(self.conn.execute("UPDATE commit_suggestions SET state = 'retracted' WHERE id = ?1 AND state = 'pending'", [id])? > 0)
    }

    /// Records a suggestion; returns its id.
    pub fn add_commit(&self, c: &CommitSuggestion) -> rusqlite::Result<i64> {
        let files = serde_json::to_string(&c.files).expect("paths serialise");
        self.conn.execute(
            "INSERT INTO commit_suggestions (session_id, directory, message, files, fingerprint, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![c.session, c.directory, c.message, files, c.fingerprint, c.created_at],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// A suggestion was committed (as `sha`) or dismissed.
    pub fn settle_commit(&self, id: i64, state: &CommitState) -> rusqlite::Result<()> {
        let (name, sha) = match state {
            CommitState::Pending => ("pending", None),
            CommitState::Committed(sha) => ("committed", Some(sha.as_str())),
            CommitState::Dismissed => ("dismissed", None),
            CommitState::Retracted => ("retracted", None),
        };
        self.conn.execute("UPDATE commit_suggestions SET state = ?2, sha = ?3 WHERE id = ?1", params![id, name, sha])?;
        Ok(())
    }

    /// Every pending pull request suggestion, oldest first.
    pub fn pending_prs(&self) -> rusqlite::Result<Vec<PrSuggestion>> {
        let mut stmt = self.conn.prepare(&format!("SELECT {PR_COLUMNS} FROM pr_suggestions WHERE state = 'pending' ORDER BY created_at, id"))?;
        let rows = stmt.query_map([], pr_row)?;
        rows.collect()
    }

    /// The session's newest pull request suggestion, in whatever state it's in.
    pub fn last_pr(&self, session: &str) -> rusqlite::Result<Option<PrSuggestion>> {
        self.conn.query_row(&format!("SELECT {PR_COLUMNS} FROM pr_suggestions WHERE session_id = ?1 ORDER BY created_at DESC, id DESC LIMIT 1"), [session], pr_row).optional()
    }

    /// The agent took pending suggestion `id` back; whether it was still pending.
    pub fn retract_pr(&self, id: i64) -> rusqlite::Result<bool> {
        Ok(self.conn.execute("UPDATE pr_suggestions SET state = 'retracted' WHERE id = ?1 AND state = 'pending'", [id])? > 0)
    }

    /// Records a suggestion, replacing the session's pending one; returns its id.
    pub fn add_pr(&self, p: &PrSuggestion) -> rusqlite::Result<i64> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("UPDATE pr_suggestions SET state = 'replaced' WHERE session_id = ?1 AND state = 'pending'", [&p.session])?;
        tx.execute(
            "INSERT INTO pr_suggestions (session_id, directory, title, body, base, number, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![p.session, p.directory, p.title, p.body, p.base, p.number.map(|n| n as i64), p.created_at],
        )?;
        let id = tx.last_insert_rowid();
        tx.commit()?;
        Ok(id)
    }

    /// A suggestion was opened (at `url`) or dismissed.
    pub fn settle_pr(&self, id: i64, state: &PrState) -> rusqlite::Result<()> {
        let (name, url) = match state {
            PrState::Pending => ("pending", None),
            PrState::Opened(url) => ("opened", Some(url.as_str())),
            PrState::Dismissed => ("dismissed", None),
            PrState::Replaced => ("replaced", None),
            PrState::Retracted => ("retracted", None),
        };
        self.conn.execute("UPDATE pr_suggestions SET state = ?2, url = ?3 WHERE id = ?1", params![id, name, url])?;
        Ok(())
    }

    pub fn sync_state(&self, source: &str) -> rusqlite::Result<SyncState> {
        Ok(self
            .conn
            .query_row("SELECT last_ok, last_error FROM sync_state WHERE source = ?1", [source], |r| {
                Ok(SyncState { last_ok: r.get(0)?, last_error: r.get(1)? })
            })
            .optional()?
            .unwrap_or_default())
    }
}

const COMMIT_COLUMNS: &str = "id, session_id, directory, message, files, fingerprint, created_at, state, sha";

fn commit_row(r: &rusqlite::Row) -> rusqlite::Result<CommitSuggestion> {
    let state = match r.get::<_, String>(7)?.as_str() {
        "committed" => CommitState::Committed(r.get::<_, Option<String>>(8)?.unwrap_or_default()),
        "dismissed" => CommitState::Dismissed,
        "retracted" => CommitState::Retracted,
        _ => CommitState::Pending,
    };
    Ok(CommitSuggestion {
        id: r.get(0)?,
        session: r.get(1)?,
        directory: r.get(2)?,
        message: r.get(3)?,
        files: serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default(),
        fingerprint: r.get(5)?,
        created_at: r.get(6)?,
        state,
    })
}

const PR_COLUMNS: &str = "id, session_id, directory, title, body, base, number, created_at, state, url";

fn pr_row(r: &rusqlite::Row) -> rusqlite::Result<PrSuggestion> {
    let state = match r.get::<_, String>(8)?.as_str() {
        "opened" => PrState::Opened(r.get::<_, Option<String>>(9)?.unwrap_or_default()),
        "dismissed" => PrState::Dismissed,
        "replaced" => PrState::Replaced,
        "retracted" => PrState::Retracted,
        _ => PrState::Pending,
    };
    Ok(PrSuggestion {
        id: r.get(0)?,
        session: r.get(1)?,
        directory: r.get(2)?,
        title: r.get(3)?,
        body: r.get(4)?,
        base: r.get(5)?,
        number: r.get::<_, Option<i64>>(6)?.map(|n| n as u64),
        created_at: r.get(7)?,
        state,
    })
}

const AUTOMATION_COLUMNS: &str = "id, name, prompt, schedule, checkout, worktree, model, allow, state, approved, failures, opencode_id, home, directory, created_at, updated_at";

fn automation_row(r: &rusqlite::Row) -> rusqlite::Result<Automation> {
    Ok(Automation {
        id: r.get(0)?,
        name: r.get(1)?,
        prompt: r.get(2)?,
        schedule: serde_json::from_str::<Schedule>(&r.get::<_, String>(3)?).ok(),
        checkout: r.get(4)?,
        worktree: r.get(5)?,
        model: r.get::<_, Option<String>>(6)?.as_deref().and_then(crate::sources::automations::parse_model),
        allow: serde_json::from_str(&r.get::<_, String>(7)?).unwrap_or_default(),
        state: r.get(8)?,
        approved: r.get(9)?,
        failures: r.get(10)?,
        opencode_id: r.get(11)?,
        home: r.get(12)?,
        directory: r.get(13)?,
        created_at: r.get(14)?,
        updated_at: r.get(15)?,
    })
}

fn schedule_json(a: &Automation) -> String {
    a.schedule.as_ref().map_or_else(|| "null".to_owned(), |s| serde_json::to_string(s).expect("Schedule serialises"))
}

fn allow_json(a: &Automation) -> String {
    serde_json::to_string(&a.allow).expect("rules serialise")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{pr, ticket};

    #[test]
    fn prs_round_trip_separately_from_tickets() {
        let mut s = Store::in_memory().unwrap();
        s.replace_tickets(&[ticket("ENROLY-1", "To Do", "To Do")], 50).unwrap();
        s.replace_prs(&[pr(2, "ENROLY-1 b"), pr(1, "a")], 100).unwrap();
        assert_eq!(s.prs().unwrap().iter().map(|p| p.number).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(s.prs().unwrap()[1].ticket_keys, ["ENROLY-1"]);
        assert_eq!(s.tickets().unwrap().len(), 1);
        assert_eq!(s.sync_state("github").unwrap().last_ok, Some(100));
        assert_eq!(s.sync_state("jira").unwrap().last_ok, Some(50));
    }

    #[test]
    fn replace_round_trips_and_clears_errors() {
        let mut s = Store::in_memory().unwrap();
        s.record_error("jira", "offline").unwrap();
        assert_eq!(s.sync_state("jira").unwrap().last_error.as_deref(), Some("offline"));

        s.replace_tickets(&[ticket("ENROLY-2", "In Progress", "In Progress"), ticket("ENROLY-1", "To Do", "To Do")], 100)
            .unwrap();
        let keys: Vec<_> = s.tickets().unwrap().into_iter().map(|t| t.key).collect();
        assert_eq!(keys, ["ENROLY-1", "ENROLY-2"]);
        assert_eq!(s.sync_state("jira").unwrap(), SyncState { last_ok: Some(100), last_error: None });

        s.replace_tickets(&[ticket("ENROLY-3", "To Do", "To Do")], 200).unwrap();
        assert_eq!(s.tickets().unwrap().len(), 1);
    }

    #[test]
    fn settings_round_trip() {
        let s = Store::in_memory().unwrap();
        assert_eq!(s.setting("show_others").unwrap(), None);
        s.set_setting("show_others", "true").unwrap();
        s.set_setting("show_others", "false").unwrap();
        assert_eq!(s.setting("show_others").unwrap().as_deref(), Some("false"));
    }

    #[test]
    fn agent_sessions_record_the_first_prompt_and_its_result() {
        let s = Store::in_memory().unwrap();
        let session = AgentSession {
            id: "ses_1".into(),
            ticket_key: "ENROLY-1".into(),
            service: "mac.local".into(),
            checkout: "cas-shield".into(),
            directory: "/w/cas-shield".into(),
            worktree: false,
            title: "ENROLY-1: Fix it".into(),
            created_at: 10,
            sent: false,
            error: None,
            owner: crate::model::Owner::ByMaster,
        };
        let prompt = FirstPrompt {
            text: "plan ENROLY-1".into(),
            message_id: "msg_1".into(),
            files: vec![opencode_kit::model::Attachment { mime: "image/png".into(), name: "pasted-image-1.png".into(), bytes: vec![1, 2, 3].into(), media: None }],
            paths: vec![opencode_kit::client::PathAttachment { name: "notes.md".into(), mime: "text/plain".into(), path: "/w/notes.md".into(), mentions: Vec::new() }],
        };
        s.add_agent_session(&session, &prompt).unwrap();
        assert_eq!(s.agent_sessions().unwrap(), std::slice::from_ref(&session));
        assert_eq!(s.first_prompt("ses_1").unwrap(), Some(prompt.clone()), "with its files, to send again");

        s.first_prompt_result("ses_1", Some("offline"), 20).unwrap();
        let failed = &s.agent_sessions().unwrap()[0];
        assert!(!failed.sent);
        assert_eq!(failed.error.as_deref(), Some("offline"));
        assert_eq!(s.first_prompt("ses_1").unwrap(), Some(prompt), "a failed send keeps them");

        s.first_prompt_result("ses_1", None, 30).unwrap();
        let sent = &s.agent_sessions().unwrap()[0];
        assert!(sent.sent);
        assert_eq!(sent.error, None);
        let left = s.first_prompt("ses_1").unwrap().unwrap();
        assert!(left.files.is_empty() && left.paths.is_empty(), "sent, the files go");

        s.delete_agent_session("ses_1").unwrap();
        assert!(s.agent_sessions().unwrap().is_empty());
        assert_eq!(s.first_prompt("ses_1").unwrap(), None);
    }

    #[test]
    fn the_masters_records_go_with_it() {
        // Rows from before the master was removed: an ordinary session, the master and an
        // archived one, then the migration dropping them.
        let conn = Connection::open_in_memory().unwrap();
        // The steps up to the one removing the master.
        let master = MIGRATIONS.iter().position(|m| m.contains("ALTER TABLE agent_sessions DROP COLUMN role")).unwrap();
        for step in &MIGRATIONS[..master] {
            conn.execute_batch(step).unwrap();
        }
        conn.execute_batch(&format!("PRAGMA user_version = {master}")).unwrap();
        for (id, role) in [("ses_old", ""), ("ses_m", "master"), ("ses_a", "master-archived")] {
            conn.execute(
                "INSERT INTO agent_sessions (session_id, ticket_key, service, checkout, directory, worktree, title, prompt, message_id, created_at, role)
                 VALUES (?1, '', 'local', 'lumen', '/w/lumen', 0, 'A session', '', 'msg_1', 5, ?2)",
                [id, role],
            )
            .unwrap();
        }
        let s = Store::init(conn).unwrap();
        assert_eq!(s.agent_sessions().unwrap().into_iter().map(|a| a.id).collect::<Vec<_>>(), ["ses_old"]);
    }

    #[test]
    fn reactions_keep_their_order_per_message() {
        let s = Store::in_memory().unwrap();
        s.set_reactions("ses_1", "msg_a", &["🔭".into()], 1).unwrap();
        s.set_reactions("ses_1", "msg_b", &["🪓".into()], 2).unwrap();
        s.set_reactions("ses_1", "msg_a", &["🔭".into(), "🧠".into(), "🎉".into()], 3).unwrap();
        assert_eq!(s.reactions_on("msg_a").unwrap(), ["🔭", "🧠", "🎉"]);
        assert_eq!(s.reactions().unwrap(), [("msg_a".to_owned(), vec!["🔭".to_owned(), "🧠".into(), "🎉".into()]), ("msg_b".to_owned(), vec!["🪓".to_owned()])]);
    }

    #[test]
    fn commit_suggestions_stay_pending_until_committed_or_dismissed() {
        let s = Store::in_memory().unwrap();
        let mut c = CommitSuggestion {
            id: 0,
            session: "ses_1".into(),
            directory: "/w/cas-shield".into(),
            message: "Hide archived tags".into(),
            files: vec!["src/tags.ts".into(), "src/tags.test.ts".into()],
            fingerprint: "abc".into(),
            created_at: 10,
            state: CommitState::Pending,
        };
        c.id = s.add_commit(&c).unwrap();
        let b = s.add_commit(&CommitSuggestion { message: "Second".into(), created_at: 20, ..c.clone() }).unwrap();
        let d = s.add_commit(&CommitSuggestion { message: "Third".into(), created_at: 30, ..c.clone() }).unwrap();
        assert_eq!(s.pending_commits().unwrap()[0], c);
        s.settle_commit(b, &CommitState::Committed("1a2b3c4".into())).unwrap();
        s.settle_commit(d, &CommitState::Dismissed).unwrap();
        assert_eq!(s.pending_commits().unwrap().iter().map(|x| x.id).collect::<Vec<_>>(), [c.id]);
        assert_eq!(s.commit_suggestion(b).unwrap().unwrap().state, CommitState::Committed("1a2b3c4".into()));
        assert!(s.retract_commit(c.id).unwrap());
        assert!(!s.retract_commit(c.id).unwrap() && !s.retract_commit(b).unwrap(), "only a pending one");
        assert!(s.pending_commits().unwrap().is_empty());
        assert_eq!(s.commit_suggestion(999).unwrap(), None);
    }

    #[test]
    fn a_pr_suggestion_replaces_the_sessions_pending_one() {
        let s = Store::in_memory().unwrap();
        let mut p = PrSuggestion {
            id: 0,
            session: "ses_1".into(),
            directory: "/w/cas-shield".into(),
            title: "Hide archived tags".into(),
            body: "Body".into(),
            base: "master".into(),
            number: None,
            created_at: 10,
            state: PrState::Pending,
        };
        let first = s.add_pr(&p).unwrap();
        let other = s.add_pr(&PrSuggestion { session: "ses_2".into(), number: Some(7), ..p.clone() }).unwrap();
        p.id = s.add_pr(&PrSuggestion { title: "Second".into(), created_at: 20, ..p.clone() }).unwrap();
        p.title = "Second".into();
        p.created_at = 20;
        let pending = s.pending_prs().unwrap();
        assert_eq!(pending.iter().map(|x| x.id).collect::<Vec<_>>(), [other, p.id], "the first was replaced");
        assert_eq!(pending[1], p);
        assert_eq!(pending[0].number, Some(7));
        s.settle_pr(other, &PrState::Opened("https://github.com/x/y/pull/7".into())).unwrap();
        s.settle_pr(p.id, &PrState::Dismissed).unwrap();
        assert!(s.pending_prs().unwrap().is_empty());
        assert_ne!(first, p.id);
    }

    #[test]
    fn migrations_run_once_and_record_the_version() {
        let mut s = Store::in_memory().unwrap();
        let version = |s: &Store| s.conn.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!(version(&s), MIGRATIONS.len() as i64);
        s.set_setting("kept", "yes").unwrap();
        s.migrate().unwrap();
        assert_eq!(s.setting("kept").unwrap().as_deref(), Some("yes"), "nothing ran again");
    }

    #[test]
    fn a_database_from_before_versioning_migrates() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(MIGRATIONS[0]).unwrap();
        conn.execute("INSERT INTO settings (key, value) VALUES ('kept', 'yes')", []).unwrap();
        let s = Store::init(conn).unwrap();
        assert_eq!(s.setting("kept").unwrap().as_deref(), Some("yes"));
    }

    #[test]
    fn errors_keep_the_last_success() {
        let mut s = Store::in_memory().unwrap();
        s.replace_tickets(&[], 100).unwrap();
        s.record_error("jira", "HTTP 500").unwrap();
        assert_eq!(s.sync_state("jira").unwrap(), SyncState { last_ok: Some(100), last_error: Some("HTTP 500".into()) });
    }

    #[test]
    fn moved_prs_are_kept_once() {
        let s = Store::in_memory().unwrap();
        s.mark_prs_moved(&["o/r#1".into(), "o/r#2".into()], 1).unwrap();
        s.mark_prs_moved(&["o/r#1".into()], 2).unwrap();
        let mut got: Vec<String> = s.moved_prs().unwrap().into_iter().collect();
        got.sort();
        assert_eq!(got, ["o/r#1", "o/r#2"]);
    }

    #[test]
    fn a_pr_watch_records_its_looks_wakes_and_end() {
        use crate::sources::pr_watch::{Step, Wake};
        let s = Store::in_memory().unwrap();
        let pr = crate::model::pr(7, "LUM-7: copy");
        let step = |head: &str, seen: &[&str]| Step { head: head.into(), ci_seen: vec!["Test".into()], conflicting: true, seen: seen.iter().map(|x| x.to_string()).collect(), ..Step::default() };
        s.pr_watch_look(&pr, &step("a", &["c1"]), &Wake::None).unwrap();
        let row = &s.pr_watch_rows().unwrap()[0];
        assert_eq!((row.looked, row.head.as_str(), row.ci_seen.as_slice(), row.conflicting, row.watch), (true, "a", &["Test".to_owned()][..], true, None));
        assert_eq!(row.data.as_ref().map(|p| p.number), Some(7));
        s.pr_watch_look(&pr, &step("b", &["c2"]), &Wake::Sent { session: "ses_1".into(), counts: true, why: "From GitHub: #7 conflicts with master".into() }).unwrap();
        s.pr_watch_look(&pr, &step("b", &[]), &Wake::Sent { session: "ses_1".into(), counts: true, why: "From GitHub: #7 conflicts with master".into() }).unwrap();
        let row = &s.pr_watch_rows().unwrap()[0];
        assert_eq!((row.wakes, row.session.as_deref(), row.unrouted), (2, Some("ses_1"), false));
        assert_eq!(row.last_woke, "From GitHub: #7 conflicts with master");
        assert_eq!(s.pr_watch_seen(&pr.id).unwrap().len(), 2);
        s.pr_watch_look(&pr, &step("b", &[]), &Wake::Unrouted).unwrap();
        assert!(s.pr_watch_rows().unwrap()[0].unrouted);
        // A prompt in the session counts afresh; the eye does too, and keeps its choice.
        assert_eq!(s.reset_pr_wakes("ses_1").unwrap(), 1);
        assert_eq!(s.pr_watch_rows().unwrap()[0].wakes, 0);
        s.set_pr_watch(&pr.id, Some(false)).unwrap();
        let row = &s.pr_watch_rows().unwrap()[0];
        assert_eq!((row.watch, row.unrouted, row.looked), (Some(false), false, true));
        // Not watched: forgets what it saw, keeping the eye's choice; one without a choice goes.
        s.pr_watch_unlook(&pr.id).unwrap();
        let row = &s.pr_watch_rows().unwrap()[0];
        assert_eq!((row.watch, row.looked, row.head.as_str()), (Some(false), false, ""));
        assert!(s.pr_watch_seen(&pr.id).unwrap().is_empty());
        let other = crate::model::pr(8, "LUM-8: x");
        s.pr_watch_look(&other, &step("a", &["c9"]), &Wake::None).unwrap();
        s.pr_watch_unlook(&other.id).unwrap();
        assert_eq!(s.pr_watch_rows().unwrap().len(), 1);
        s.pr_watch_end(&pr.id).unwrap();
        assert!(s.pr_watch_rows().unwrap().is_empty());
    }
}
