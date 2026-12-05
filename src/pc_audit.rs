//! The audit log of a Windows PC: `%LOCALAPPDATA%\stonewave\logs\audit.jsonl`.
//!
//! One JSON line for every step that `connect` and `revoke` take on this PC: the time (unix seconds), the event, how it ended and a short
//! English detail. Lines are only ever appended; nothing in this program removes it, and `revoke` leaves it in place. The only reader is `stonewave server logs` (`pc_logs.rs`), read only and redacted.
//! It never holds a key, a token or a signed header: the detail is cleaned and cut like every other text from the machine.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::PathBuf;

use serde_json::json;

use crate::agent::key::scrub;
use crate::pc_service::Layout;

pub const AUDIT_FILE: &str = "audit.jsonl";

/// The longest detail that is kept.
const DETAIL_MAX: usize = 200;

/// How a step ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Ok,
    Attention,
}

impl Verdict {
    fn word(self) -> &'static str {
        match self {
            Verdict::Ok => "ok",
            Verdict::Attention => "attention",
        }
    }
}

/// The audit log of one PC.
pub struct Audit {
    path: PathBuf,
}

impl Audit {
    pub fn new(layout: &Layout) -> Audit {
        Audit {
            path: layout.logs.join(AUDIT_FILE),
        }
    }

    /// Appends one line. A failure is returned for the caller to say; it must never stop a revoke.
    pub fn append(&self, now: u64, event: &str, result: Verdict, detail: &str) -> io::Result<()> {
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        let line = json!({
            "ts": now,
            "event": event,
            "result": result.word(),
            "detail": crate::connect::tame(&scrub(detail), DETAIL_MAX),
            "by": "stonewave-cli",
        });
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        f.write_all((line.to_string() + "\n").as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::key::testdir::TempDir;

    #[test]
    fn lines_are_appended_one_json_object_each_and_never_hold_a_key() {
        let dir = TempDir::new("audit");
        let l = Layout::in_local(dir.path());
        let a = Audit::new(&l);
        a.append(10, "revoke.marker", Verdict::Ok, "written")
            .unwrap();
        a.append(
            11,
            "revoke.task_end",
            Verdict::Attention,
            "oops wak_abcdefghijklmnop1234567890",
        )
        .unwrap();
        let text = fs::read_to_string(l.logs.join(AUDIT_FILE)).unwrap();
        let lines: Vec<serde_json::Value> = text
            .lines()
            .map(|t| serde_json::from_str(t).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["event"], "revoke.marker");
        assert_eq!(lines[0]["result"], "ok");
        assert_eq!(lines[1]["result"], "attention");
        assert!(!text.contains("wak_abcdefghijklmnop"), "{text}");
        assert_eq!(lines[0]["ts"], 10);
    }
}
