//! The audit log: one JSON object per line in `audit.jsonl`, in the data
//! directory. Logins, pairings, revocations, control switched on or off,
//! connections, every direct-control action and every MCP tool call.
//!
//! What was typed is never logged, only its length: the PC's passwords
//! would end up in the file.

use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};

use super::store::DataDir;

/// File name inside the data directory.
const FILE: &str = "audit.jsonl";

/// Where audit events go.
#[derive(Debug, Clone)]
pub(crate) struct Audit {
    dir: DataDir,
}

impl Audit {
    /// The log in `dir`.
    pub(crate) fn new(dir: DataDir) -> Self {
        Self { dir }
    }

    /// Records `event` with `details` (an object; other values are put
    /// under `"details"`). A failure to write is reported on stderr and
    /// does not stop what is being audited: a full disk must not lock the
    /// user out of their own PC.
    pub(crate) fn record(&self, event: &str, details: Value) {
        let line = Self::line(now(), event, details);
        if let Err(error) = self.dir.append_line(FILE, &line) {
            eprintln!("remote-coding: cannot write the audit log: {error}");
        }
    }

    fn line(time: u64, event: &str, details: Value) -> String {
        let mut object = Map::new();
        object.insert("time".into(), json!(time));
        object.insert("event".into(), json!(event));
        match details {
            Value::Object(fields) => object.extend(fields),
            Value::Null => {}
            other => {
                object.insert("details".into(), other);
            }
        }
        Value::Object(object).to_string()
    }
}

/// Seconds since the unix epoch; 0 for a clock before 1970.
pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::fs::PermissionsExt as _};

    use super::*;

    #[test]
    fn lines_carry_time_event_and_details() {
        let line = Audit::line(5, "login", json!({ "device": "ab12" }));
        let value: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(
            value,
            json!({ "time": 5, "event": "login", "device": "ab12" })
        );
        assert!(!line.contains('\n'));
        let plain = Audit::line(5, "x", json!(3));
        assert_eq!(serde_json::from_str::<Value>(&plain).unwrap()["details"], 3);
    }

    #[test]
    fn records_append_to_the_log() {
        let root = tempfile::tempdir().unwrap();
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let audit = Audit::new(DataDir::open(root.path()).unwrap());
        audit.record("a", Value::Null);
        audit.record("b", json!({ "n": 1 }));
        let text = fs::read_to_string(root.path().join(FILE)).unwrap();
        let events: Vec<String> = text
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap()["event"].to_string())
            .collect();
        assert_eq!(events, ["\"a\"", "\"b\""]);
    }
}
