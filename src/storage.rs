//! The process-wide storage port OpenCode Rune's feature crates save through
//! (`opencode_platform::storage`), backed by Junction's own SQLite store: each document and JSON
//! value is a row of the store's `settings` table (`doc:<key>`, `json:<namespace>:<key>`), on a
//! connection of its own. The composer's prompt history (`composer.rs`) is what saves today.
//! Configured once, in a windowed run only: tests and headless scenes keep nothing.

use std::sync::{Arc, Mutex, OnceLock};

use opencode_platform::storage::{self, DocLookup, StoragePort};
use serde_json::Value;

use crate::store::Store;

static DB: OnceLock<Mutex<Store>> = OnceLock::new();

/// Opens the port's connection and registers it. Once per process; a store that won't open
/// leaves the features keeping nothing.
pub fn configure() {
    if DB.get().is_some() {
        return;
    }
    match Store::open(&crate::store::default_path()) {
        Ok(db) => {
            let _ = DB.set(Mutex::new(db));
            storage::configure(StoragePort {
                is_ready,
                attended,
                read_json,
                write_json,
                delete,
                doc,
                load_docs,
                set_doc,
                ..StoragePort::noop()
            });
        }
        Err(e) => crate::log::error(format_args!("storage: {e}")),
    }
}

fn with<T>(f: impl FnOnce(&Store) -> rusqlite::Result<T>) -> Option<T> {
    let db = DB.get()?.lock().unwrap_or_else(|e| e.into_inner());
    f(&db).map_err(|e| crate::log::error(format_args!("storage: {e}"))).ok()
}

fn doc_key(key: &str) -> String {
    format!("doc:{key}")
}

fn json_key(namespace: &str, key: &str) -> String {
    format!("json:{namespace}:{key}")
}

/// Reads go straight to SQLite, so it's ready as soon as it's open.
fn is_ready() -> bool {
    DB.get().is_some()
}

fn attended() -> bool {
    crate::live()
}

fn read_json(namespace: &str, key: &str) -> Option<Value> {
    with(|db| db.setting(&json_key(namespace, key))).flatten().and_then(|t| serde_json::from_str(&t).ok())
}

fn write_json(namespace: &str, key: &str, value: &Value) {
    with(|db| db.set_setting(&json_key(namespace, key), &value.to_string()));
}

fn delete(namespace: &str, key: &str) {
    with(|db| db.delete_setting(&json_key(namespace, key)));
}

fn doc(key: &str) -> DocLookup {
    DocLookup::Ready(with(|db| db.setting(&doc_key(key))).flatten().map(Arc::from))
}

/// Nothing to load ahead: `doc` reads the row when asked.
fn load_docs(_keys: &[&str], done: Box<dyn FnOnce() + Send>) {
    done();
}

fn set_doc(key: &str, value: Option<String>) {
    match value {
        Some(v) => with(|db| db.set_setting(&doc_key(key), &v)),
        None => with(|db| db.delete_setting(&doc_key(key))),
    };
}
