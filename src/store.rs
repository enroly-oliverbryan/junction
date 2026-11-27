//! Local SQLite cache. The UI renders from it at startup, so the app opens instantly and works
//! offline; sources replace their rows after each successful fetch.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};

use crate::model::Ticket;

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

    /// Replaces every ticket with this fetch's result and records the sync.
    pub fn replace_tickets(&mut self, tickets: &[Ticket], now: i64) -> rusqlite::Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM tickets", [])?;
        {
            let mut ins = tx.prepare("INSERT INTO tickets (key, data, fetched_at) VALUES (?1, ?2, ?3)")?;
            for t in tickets {
                let data = serde_json::to_string(t).expect("Ticket serialises");
                ins.execute(params![t.key, data, now])?;
            }
        }
        tx.execute(
            "INSERT INTO sync_state (source, last_ok, last_error) VALUES ('jira', ?1, NULL)
             ON CONFLICT(source) DO UPDATE SET last_ok = excluded.last_ok, last_error = NULL",
            params![now],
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
    use crate::model::ticket;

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
    fn errors_keep_the_last_success() {
        let mut s = Store::in_memory().unwrap();
        s.replace_tickets(&[], 100).unwrap();
        s.record_error("jira", "HTTP 500").unwrap();
        assert_eq!(s.sync_state("jira").unwrap(), SyncState { last_ok: Some(100), last_error: Some("HTTP 500".into()) });
    }
}
