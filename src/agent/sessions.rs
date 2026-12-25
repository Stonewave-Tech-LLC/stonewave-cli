//! The long-lived sessions of an agent: one per room (a channel; every direct message is a room of its own). A room's session is continued on
//! every wake, so the agent keeps its context the way one long working session would. One per room, not one for everything: a session that is
//! shared by all rooms would carry what was said in a narrow room (a team) into answers in a wide one (the company), and Wave keeps rooms apart
//! on purpose. That separation is an access boundary: it must not depend on what the model is told.
//!
//! A session ends for good when the agent may no longer write in its room ([`Sessions::drop_lost`]) and when the room has not woken the agent
//! for [`UNUSED_AFTER`] ([`Sessions::drop_unused`]). Only the entry goes: no folder and no file is deleted.
//!
//! The file holds session ids, counters and times only: no text, no key. It is private to the user like the key file.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use serde_json::{Value, json};

use super::claude::plain_session_id;
use super::key::atomic_write;

/// A room's session that was not woken for this long is not continued any more.
pub const UNUSED_AFTER: u64 = 30 * 86_400;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RoomSession {
    /// The session to continue; none before the first wake and after a deliberate restart.
    pub session: Option<String>,
    /// Wakes the current session has handled.
    pub wakes: u32,
    /// Unix time the session was started.
    pub started: u64,
    /// A handover note of the previous session (a path inside the working folder), read by the first wake of the next.
    pub note: Option<String>,
    /// Unix time of the last run for this room. A file of an earlier version has none: it gets one when it is first looked at.
    pub used: Option<u64>,
}

impl RoomSession {
    /// Not woken for [`UNUSED_AFTER`]. An entry without a time is not.
    pub fn unused(&self, now: u64) -> bool {
        self.used
            .is_some_and(|t| now.saturating_sub(t) >= UNUSED_AFTER)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sessions {
    pub rooms: BTreeMap<String, RoomSession>,
}

impl Sessions {
    pub fn load(path: &Path) -> Sessions {
        let Ok(text) = fs::read_to_string(path) else {
            return Sessions::default();
        };
        let Ok(v) = serde_json::from_str::<Value>(&text) else {
            return Sessions::default();
        };
        let mut rooms = BTreeMap::new();
        for (room, r) in v
            .get("rooms")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            rooms.insert(
                room.clone(),
                RoomSession {
                    session: r
                        .get("session")
                        .and_then(Value::as_str)
                        .filter(|s| plain_session_id(s))
                        .map(str::to_owned),
                    wakes: r
                        .get("wakes")
                        .and_then(Value::as_u64)
                        .map_or(0, |n| n.min(u32::MAX as u64) as u32),
                    started: r.get("started").and_then(Value::as_u64).unwrap_or(0),
                    note: r
                        .get("note")
                        .and_then(Value::as_str)
                        .filter(|n| super::claude::plain_note(n))
                        .map(str::to_owned),
                    used: r.get("used").and_then(Value::as_u64),
                },
            );
        }
        Sessions { rooms }
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let rooms: serde_json::Map<String, Value> = self
            .rooms
            .iter()
            .map(|(k, r)| (k.clone(), json!({ "session": r.session, "wakes": r.wakes, "started": r.started, "note": r.note, "used": r.used })))
            .collect();
        let text = serde_json::to_string_pretty(&json!({ "version": 1, "rooms": rooms }))
            .unwrap_or_default();
        atomic_write(path, text.as_bytes(), 0o600)
    }

    pub fn get(&self, room: &str) -> RoomSession {
        self.rooms.get(room).cloned().unwrap_or_default()
    }

    pub fn put(&mut self, room: &str, s: RoomSession) {
        self.rooms.insert(room.to_owned(), s);
    }

    /// Gives every entry without a last-use time the time `now`. True when one got it.
    pub fn stamp(&mut self, now: u64) -> bool {
        let mut changed = false;
        for r in self.rooms.values_mut().filter(|r| r.used.is_none()) {
            r.used = Some(now);
            changed = true;
        }
        changed
    }

    /// Drops the entries of rooms that are not in `writable`; says which.
    pub fn drop_lost(&mut self, writable: &BTreeSet<String>) -> Vec<String> {
        self.drop_where(|id, _| !writable.contains(id))
    }

    /// Drops the entries that were not woken for [`UNUSED_AFTER`]; says which.
    pub fn drop_unused(&mut self, now: u64) -> Vec<String> {
        self.drop_where(|_, r| r.unused(now))
    }

    fn drop_where(&mut self, gone: impl Fn(&str, &RoomSession) -> bool) -> Vec<String> {
        let ids: Vec<String> = self
            .rooms
            .iter()
            .filter(|(id, r)| gone(id, r))
            .map(|(id, _)| id.clone())
            .collect();
        for id in &ids {
            self.rooms.remove(id);
        }
        ids
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_go_after_thirty_days_without_a_wake_or_when_the_room_is_lost() {
        let mut s = Sessions::default();
        s.put("old", RoomSession::default());
        s.put(
            "new",
            RoomSession {
                used: Some(1_000 + UNUSED_AFTER - 1),
                ..RoomSession::default()
            },
        );
        assert!(
            s.drop_unused(u64::MAX / 2).iter().all(|id| id != "old"),
            "an entry without a time is not dropped for its age"
        );
        s.put("old", RoomSession::default());
        assert!(s.stamp(1_000), "a file of an earlier version gets a time");
        assert!(!s.stamp(2_000), "once");
        assert_eq!(s.get("old").used, Some(1_000));
        assert!(s.drop_unused(999 + UNUSED_AFTER).is_empty());
        s.put(
            "new",
            RoomSession {
                used: Some(5_000),
                ..RoomSession::default()
            },
        );
        assert_eq!(s.drop_unused(1_000 + UNUSED_AFTER), ["old"]);
        assert_eq!(s.drop_lost(&["other".to_owned()].into()), ["new"]);
        assert!(s.rooms.is_empty());
    }

    #[test]
    fn it_round_trips_and_drops_ids_that_are_not_plain() {
        let dir = std::env::temp_dir().join(format!("stonewave-sessions-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.sessions.json");
        let mut s = Sessions::default();
        s.put(
            "room-1",
            RoomSession {
                session: Some("d273d283-28f0-4a0b-8a50-40a463e7db5f".into()),
                wakes: 3,
                started: 100,
                note: Some("notes/x.md".into()),
                used: Some(200),
            },
        );
        s.save(&p).unwrap();
        assert_eq!(Sessions::load(&p), s);
        fs::write(
            &p,
            r#"{"rooms":{"r":{"session":"../evil","wakes":2,"note":"../../etc/passwd"}}}"#,
        )
        .unwrap();
        let l = Sessions::load(&p);
        assert_eq!(l.get("r").session, None);
        assert_eq!(l.get("r").wakes, 2);
        assert_eq!(
            l.get("r").note,
            None,
            "a note path that is not plain is dropped"
        );
        assert_eq!(
            Sessions::load(&dir.join("missing.json")),
            Sessions::default()
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            s.save(&p).unwrap();
            assert_eq!(
                fs::metadata(&p).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }
}
