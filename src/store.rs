//! Local SQLite cache. The UI renders from it at startup, so the app opens instantly and works
//! offline; sources replace their rows after each successful fetch.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};

use crate::model::{CalEvent, Note, PullRequest, Ticket};

pub struct Store {
    conn: Connection,
}

/// Last sync outcome for one source.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SyncState {
    /// Unix seconds of the last successful sync.
    pub last_ok: Option<i64>,
    pub last_error: Option<String>,
}

pub fn default_path() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    home.join("Library/Application Support/Junction/junction.db")
}

impl Store {
    pub fn open(path: &Path) -> rusqlite::Result<Store> {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        Self::init(Connection::open(path)?)
    }

    #[cfg(test)]
    pub fn in_memory() -> rusqlite::Result<Store> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> rusqlite::Result<Store> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA busy_timeout = 2000;
             CREATE TABLE IF NOT EXISTS tickets (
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
             CREATE TABLE IF NOT EXISTS notes (
                 id         INTEGER PRIMARY KEY AUTOINCREMENT,
                 text       TEXT NOT NULL,
                 created_at INTEGER NOT NULL,
                 done_at    INTEGER
             );
             CREATE TABLE IF NOT EXISTS settings (
                 key   TEXT PRIMARY KEY,
                 value TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS sync_state (
                 source     TEXT PRIMARY KEY,
                 last_ok    INTEGER,
                 last_error TEXT
             );",
        )?;
        Ok(Store { conn })
    }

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

    pub fn notes(&self) -> rusqlite::Result<Vec<Note>> {
        let mut stmt = self.conn.prepare("SELECT id, text, created_at, done_at IS NOT NULL FROM notes")?;
        let rows = stmt.query_map([], |r| Ok(Note { id: r.get(0)?, text: r.get(1)?, created_at: r.get(2)?, done: r.get(3)? }))?;
        rows.collect()
    }

    pub fn add_note(&self, text: &str, now: i64) -> rusqlite::Result<Note> {
        self.conn.execute("INSERT INTO notes (text, created_at) VALUES (?1, ?2)", params![text, now])?;
        Ok(Note { id: self.conn.last_insert_rowid(), text: text.to_string(), created_at: now, done: false })
    }

    pub fn set_note_done(&self, id: i64, done: bool, now: i64) -> rusqlite::Result<()> {
        self.conn.execute("UPDATE notes SET done_at = ?2 WHERE id = ?1", params![id, done.then_some(now)])?;
        Ok(())
    }

    pub fn delete_note(&self, id: i64) -> rusqlite::Result<()> {
        self.conn.execute("DELETE FROM notes WHERE id = ?1", [id])?;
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
    fn notes_add_done_delete() {
        let s = Store::in_memory().unwrap();
        let a = s.add_note("ask Sam about the rollout", 10).unwrap();
        let b = s.add_note("ping Aidan", 20).unwrap();
        assert_ne!(a.id, b.id);
        s.set_note_done(a.id, true, 30).unwrap();
        let notes = s.notes().unwrap();
        assert!(notes.iter().find(|n| n.id == a.id).unwrap().done);
        assert!(!notes.iter().find(|n| n.id == b.id).unwrap().done);
        s.set_note_done(a.id, false, 40).unwrap();
        assert!(!s.notes().unwrap().iter().find(|n| n.id == a.id).unwrap().done);
        s.delete_note(b.id).unwrap();
        assert_eq!(s.notes().unwrap().len(), 1);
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
    fn errors_keep_the_last_success() {
        let mut s = Store::in_memory().unwrap();
        s.replace_tickets(&[], 100).unwrap();
        s.record_error("jira", "HTTP 500").unwrap();
        assert_eq!(s.sync_state("jira").unwrap(), SyncState { last_ok: Some(100), last_error: Some("HTTP 500".into()) });
    }
}
