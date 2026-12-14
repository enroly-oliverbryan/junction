//! Local SQLite cache. The UI renders from it at startup, so the app opens instantly and works
//! offline; sources replace their rows after each successful fetch.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};

use crate::master::feedback::Feedback;
use crate::model::{AgentSession, CalEvent, CommitState, CommitSuggestion, PrState, PrSuggestion, PullRequest, Role, Ticket};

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

/// `~/Library/Application Support/Junction`: the cache, and the master's folder.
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
        let version: usize = self.conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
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
    // What a session is to Junction (`model::Role`): '' an ordinary one, 'master' the master's,
    // 'master-archived' one a fresh start replaced.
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
    // Review feedback on my open pull requests (`master/feedback.rs`), by GitHub's node id:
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

    /// Records a fetch of review feedback (`read.watched`: the pull requests it read in full). One
    /// watched for the first time has what it has marked old; after that, an item not seen before
    /// is new. Pull requests no longer watched (merged, closed) are forgotten, but not those whose
    /// read failed (`read.failed`): forgotten, their next look would be a first one, marking what
    /// arrived meanwhile old, never sent.
    pub fn record_feedback(&mut self, read: &crate::master::feedback::Read, now: i64) -> rusqlite::Result<()> {
        let (watched, items) = (&read.watched, &read.items);
        let tx = self.conn.transaction()?;
        let known: Vec<String> = {
            let mut stmt = tx.prepare("SELECT pr FROM pr_feedback_watch")?;
            stmt.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
        };
        for pr in known.iter().filter(|k| !watched.contains(k) && !read.failed.contains(k)) {
            tx.execute("DELETE FROM pr_feedback WHERE pr = ?1", [pr])?;
            tx.execute("DELETE FROM pr_feedback_watch WHERE pr = ?1", [pr])?;
        }
        {
            let mut ins = tx.prepare("INSERT OR IGNORE INTO pr_feedback (id, pr, data, state, seen_at) VALUES (?1, ?2, ?3, ?4, ?5)")?;
            for pr in watched {
                let state = if known.contains(pr) { "new" } else { "old" };
                for f in items.iter().filter(|f| f.pr == *pr) {
                    ins.execute(params![f.id, f.pr, serde_json::to_string(f).expect("Feedback serialises"), state, now])?;
                }
            }
        }
        for pr in watched.iter().filter(|w| !known.contains(w)) {
            tx.execute("INSERT INTO pr_feedback_watch (pr, since) VALUES (?1, ?2)", params![pr, now])?;
        }
        tx.commit()
    }

    /// Feedback waiting to be sent, by pull request, oldest seen first.
    pub fn new_feedback(&self) -> rusqlite::Result<Vec<Feedback>> {
        let mut stmt = self.conn.prepare("SELECT data FROM pr_feedback WHERE state = 'new' ORDER BY pr, seen_at, id")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        Ok(rows.filter_map(|r| r.ok()).filter_map(|s| serde_json::from_str(&s).ok()).collect())
    }

    pub fn settle_feedback(&self, ids: &[&str], state: &str, session: Option<&str>) -> rusqlite::Result<()> {
        let mut stmt = self.conn.prepare("UPDATE pr_feedback SET state = ?2, session_id = ?3 WHERE id = ?1")?;
        for id in ids {
            stmt.execute(params![id, state, session])?;
        }
        Ok(())
    }

    /// Forgets every watched pull request and its feedback: with the master off nothing is
    /// fetched, and turning it on again starts from what's there then.
    pub fn forget_feedback(&self) -> rusqlite::Result<()> {
        self.conn.execute_batch("DELETE FROM pr_feedback; DELETE FROM pr_feedback_watch;")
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
            "SELECT session_id, ticket_key, service, checkout, directory, worktree, title, created_at, sent_at IS NOT NULL, error, role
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
                role: Role::parse(&r.get::<_, String>(10)?),
            })
        })?;
        rows.collect()
    }

    /// Records a session before its first prompt is sent, with that prompt and its message id.
    pub fn add_agent_session(&self, s: &AgentSession, prompt: &FirstPrompt) -> rusqlite::Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO agent_sessions (session_id, ticket_key, service, checkout, directory, worktree, title, prompt, message_id, created_at, role)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![s.id, s.ticket_key, s.service, s.checkout, s.directory, s.worktree, s.title, prompt.text, prompt.message_id, s.created_at, s.role.as_str()],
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

    pub fn rename_agent_session(&self, session_id: &str, title: &str) -> rusqlite::Result<()> {
        self.conn.execute("UPDATE agent_sessions SET title = ?2 WHERE session_id = ?1", params![session_id, title])?;
        Ok(())
    }

    /// A session moved to another folder (`session.moved`), maybe in another checkout.
    pub fn move_agent_session(&self, session_id: &str, directory: &str, checkout: &str, worktree: bool) -> rusqlite::Result<()> {
        self.conn.execute("UPDATE agent_sessions SET directory = ?2, checkout = ?3, worktree = ?4 WHERE session_id = ?1", params![session_id, directory, checkout, worktree])?;
        Ok(())
    }

    /// Sets a session's role: a fresh start archives the master it replaces (`Role::MasterArchived`).
    pub fn set_agent_role(&self, session_id: &str, role: Role) -> rusqlite::Result<()> {
        self.conn.execute("UPDATE agent_sessions SET role = ?2 WHERE session_id = ?1", params![session_id, role.as_str()])?;
        Ok(())
    }

    pub fn delete_agent_session(&self, session_id: &str) -> rusqlite::Result<()> {
        self.conn.execute("DELETE FROM agent_sessions WHERE session_id = ?1", [session_id])?;
        self.conn.execute("DELETE FROM first_prompt_files WHERE session_id = ?1", [session_id])?;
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
            params![p.session, p.directory, p.title, p.body, p.base, p.number, p.created_at],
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
        number: r.get(6)?,
        created_at: r.get(7)?,
        state,
    })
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
            role: Role::Session,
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
    fn a_sessions_role_round_trips_and_older_rows_are_ordinary() {
        // A row from before the role column, then the migration adding it.
        let conn = Connection::open_in_memory().unwrap();
        for step in &MIGRATIONS[..MIGRATIONS.len() - 1] {
            conn.execute_batch(step).unwrap();
        }
        conn.execute_batch(&format!("PRAGMA user_version = {}", MIGRATIONS.len() - 1)).unwrap();
        conn.execute(
            "INSERT INTO agent_sessions (session_id, ticket_key, service, checkout, directory, worktree, title, prompt, message_id, created_at)
             VALUES ('ses_old', 'LUM-1', 'local', 'lumen', '/w/lumen', 0, 'LUM-1: Old', '', 'msg_1', 5)",
            [],
        )
        .unwrap();
        let s = Store::init(conn).unwrap();
        assert_eq!(s.agent_sessions().unwrap()[0].role, Role::Session);

        let master = AgentSession { id: "ses_m".into(), title: "Master".into(), directory: "/m".into(), created_at: 10, role: Role::Master, ..Default::default() };
        record_sent_for_test(&s, &master);
        let read = s.agent_sessions().unwrap();
        assert_eq!(read[0], AgentSession { sent: true, ..master });
        let archived = AgentSession { id: "ses_a".into(), created_at: 1, role: Role::MasterArchived, ..Default::default() };
        record_sent_for_test(&s, &archived);
        assert_eq!(s.agent_sessions().unwrap().iter().map(|a| a.role).collect::<Vec<_>>(), [Role::Master, Role::Session, Role::MasterArchived]);

        // A fresh start: the master is archived, a new one takes its role.
        s.set_agent_role("ses_m", Role::MasterArchived).unwrap();
        s.set_agent_role("ses_a", Role::Master).unwrap();
        let roles: Vec<(String, Role)> = s.agent_sessions().unwrap().into_iter().map(|a| (a.id, a.role)).collect();
        assert_eq!(roles, [("ses_m".into(), Role::MasterArchived), ("ses_old".into(), Role::Session), ("ses_a".into(), Role::Master)]);
    }

    fn record_sent_for_test(s: &Store, a: &AgentSession) {
        s.add_agent_session(a, &FirstPrompt::default()).unwrap();
        s.first_prompt_result(&a.id, None, a.created_at).unwrap();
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
        let version = |s: &Store| s.conn.query_row("PRAGMA user_version", [], |r| r.get::<_, usize>(0)).unwrap();
        assert_eq!(version(&s), MIGRATIONS.len());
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
    fn feedback_is_new_only_after_its_pull_requests_first_look() {
        use crate::master::feedback::Read;
        let mut s = Store::in_memory().unwrap();
        let f = |id: &str, pr: &str| Feedback { id: id.into(), pr: pr.into(), author: "thomas".into(), ..Default::default() };
        let read = |watched: &[&str], failed: &[&str], items: Vec<Feedback>| Read {
            watched: watched.iter().map(|w| w.to_string()).collect(),
            failed: failed.iter().map(|w| w.to_string()).collect(),
            items,
        };
        s.record_feedback(&read(&["x/y#1"], &[], vec![f("a", "x/y#1")]), 1).unwrap();
        assert!(s.new_feedback().unwrap().is_empty(), "there on the first look: old");
        // A pull request with nothing on it at first still has its later feedback count.
        s.record_feedback(&read(&["x/y#1", "x/y#2"], &[], vec![f("a", "x/y#1")]), 2).unwrap();
        s.record_feedback(&read(&["x/y#1", "x/y#2"], &[], vec![f("a", "x/y#1"), f("b", "x/y#1"), f("c", "x/y#2")]), 3).unwrap();
        let ids = |s: &Store| s.new_feedback().unwrap().into_iter().map(|f| f.id).collect::<Vec<_>>();
        assert_eq!(ids(&s), ["b", "c"]);
        s.settle_feedback(&["b"], "delivered", Some("ses_1")).unwrap();
        s.record_feedback(&read(&["x/y#1", "x/y#2"], &[], vec![f("b", "x/y#1"), f("c", "x/y#2")]), 4).unwrap();
        assert_eq!(ids(&s), ["c"], "settled once, never again");
        // A read that failed keeps what's known: what arrived meanwhile is new on the next read.
        s.record_feedback(&read(&["x/y#1"], &["x/y#2"], vec![]), 5).unwrap();
        s.record_feedback(&read(&["x/y#1", "x/y#2"], &[], vec![f("c", "x/y#2"), f("e", "x/y#2")]), 6).unwrap();
        assert_eq!(ids(&s), ["c", "e"], "not a first look again");
        // Merged: forgotten.
        s.record_feedback(&read(&["x/y#1"], &[], vec![]), 7).unwrap();
        assert!(ids(&s).is_empty());
        s.forget_feedback().unwrap();
        s.record_feedback(&read(&["x/y#1"], &[], vec![f("d", "x/y#1")]), 8).unwrap();
        assert!(ids(&s).is_empty(), "after forgetting, a first look again");
    }
}
