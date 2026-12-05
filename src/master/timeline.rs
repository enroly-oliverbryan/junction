//! The master's timeline, `timeline.jsonl` in its folder: one JSON line per event (a digest
//! delivered; later its tool calls and resets), written by Junction only. Appending never fails
//! loudly: an error is logged and the event goes unrecorded.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

/// One line to append: its `kind` and its fields (an object; `at` and `kind` are added).
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub kind: &'static str,
    pub fields: Value,
}

/// The timeline in the master's folder.
pub fn path() -> PathBuf {
    super::folder::dir().join("timeline.jsonl")
}

/// Appends `entry` to the master's timeline, stamped now.
pub fn append(entry: &Entry) {
    if let Err(e) = append_to(&path(), entry, chrono::Utc::now().timestamp()) {
        crate::log::error(format_args!("writing the master's timeline: {e}"));
    }
}

/// `entry` as a line: `{"at": unix, "kind": .., ..fields}`.
fn line(entry: &Entry, at: i64) -> String {
    let mut obj = Map::new();
    obj.insert("at".into(), at.into());
    obj.insert("kind".into(), entry.kind.into());
    if let Value::Object(fields) = &entry.fields {
        for (k, v) in fields {
            obj.entry(k.clone()).or_insert_with(|| v.clone());
        }
    }
    Value::Object(obj).to_string()
}

fn append_to(path: &Path, entry: &Entry, at: i64) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(f, "{}", line(entry, at))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appends_one_line_per_entry() {
        let dir = std::env::temp_dir().join(format!("junction-master-timeline-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("timeline.jsonl");
        let digest = Entry { kind: "digest", fields: serde_json::json!({"id": "msg_1", "description": "LUM-1 merged", "text": "a\nb", "at": 0}) };
        append_to(&path, &digest, 100).unwrap();
        append_to(&path, &Entry { kind: "reset", fields: serde_json::json!({"how": "compact"}) }, 200).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["at"], 100, "the stamp is Junction's");
        assert_eq!(lines[0]["kind"], "digest");
        assert_eq!(lines[0]["text"], "a\nb");
        assert_eq!(lines[1]["kind"], "reset");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
