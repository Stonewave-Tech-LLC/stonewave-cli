//! The station that runs: it asks Wave's inbox for what is addressed to the agent, and for each room where a person of the company
//! mentioned it, **continues that room's session** of the engine (Claude Code) with one wake: a fixed text with ids, strict configuration, limits.
//!
//! Who wakes it: only a person of the company (author kind `member`, text not of outside origin), never an agent, and only in rooms the agent may
//! write in (narrowed to the named ones with `--rooms`). Everything else is skipped and said with its reason, never with its text.
//!
//! What it never does: put the text of a message into a prompt, a log or a line; start a run without the limits below; start a second run at the
//! same time (also not from a second station of the same agent: a lock file); hand the run more of the environment than
//! [`spawn::clean_env`] lets through; write the key anywhere.
//!
//! Each room has its own folder inside the working folder (`<workdir>/rooms/<room>`): a run sees only that folder, so what one room's session
//! writes is not read by another room's. Claude Code also reads a `CLAUDE.md` of the parent folders, which is where shared instructions go.
//!
//! The limits count per agent, over all its rooms, and per Claude account, over all agents of this computer (`station_account`). A limit never
//! costs a mention: the inbox position stays in front of it until a run fits.
//!
//! Slice 1 polls the inbox (every `poll`, 15 s by default). The live line to Wave's doorbell is slice 2.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};

use super::claude::{self, Settings, Verdict};
use super::dirs::Dirs;
use super::engine::KEY_VAR;
use super::key::{Key, atomic_write, read_key_file, scrub};
use super::sessions::{RoomSession, Sessions};
use super::spawn::{Ended, GRACE, RunReq, Spawn, clean_env};
use super::state::State;
use super::station_account::{self as account, ClaudeAccount, DAY, HOUR};
use crate::connect::{ConnectError, Http};

pub const DEFAULT_POLL: Duration = Duration::from_secs(15);
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(20 * 60);
const PAGE: u64 = 20;
const MAX_PAGES: usize = 5;
const MAX_BASELINE_PAGES: usize = 50;
/// Entries a woken room is remembered for, so a wake is never repeated for the same entry.
const DONE_KEEP: usize = 300;
/// On the very first start at most this many of the newest open mentions are answered.
const CATCH_UP_MAX: usize = 5;
/// The very first start reads the inbox to its end; this only stops a Wave that never ends.
const CATCH_UP_PAGES: usize = 500;
/// The field of an inbox entry that says when it was written.
const WRITTEN_AT: &str = "created_at";
const NOTE: &str = "notes/handover.md";
/// While there are sessions, the rooms are asked for at least this often: a room the agent lost is noticed even when nobody mentions it.
const ROOMS_AGAIN: u64 = 10 * 60;

/// Ids go into a prompt, so they must be plain.
fn plain_id(s: &str) -> bool {
    (1..=80).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeySource {
    /// A private file (`agent connect` writes one).
    File(PathBuf),
    /// An environment variable of the station's own process (for example from a secret-store command); the key never touches a disk.
    Env(String),
}

#[derive(Debug, Clone)]
pub struct Config {
    pub agent: String,
    pub mcp_url: String,
    pub key: KeySource,
    pub workdir: PathBuf,
    /// Names, short names or ids of the rooms to serve; empty = every room the agent may write in.
    pub rooms: Vec<String>,
    pub poll: Duration,
    pub timeout: Duration,
    pub settings: Settings,
    pub per_hour: u32,
    pub per_day: u32,
    /// Runs per hour of one Claude account, over all agents on this computer.
    pub account_per_hour: u32,
    /// After this many wakes a room's session is ended on purpose (with a handover note).
    pub session_max_wakes: u32,
    pub program: Option<PathBuf>,
    pub grace: Duration,
}

impl Config {
    pub fn new(agent: &str, mcp_url: &str, key: KeySource, workdir: PathBuf) -> Config {
        Config {
            agent: agent.to_owned(),
            mcp_url: mcp_url.to_owned(),
            key,
            workdir,
            rooms: Vec::new(),
            poll: DEFAULT_POLL,
            timeout: DEFAULT_TIMEOUT,
            settings: Settings {
                max_turns: 40,
                budget_usd: Some(2.0),
                model: None,
            },
            per_hour: 10,
            per_day: 50,
            account_per_hour: 20,
            session_max_wakes: 200,
            program: None,
            grace: GRACE,
        }
    }
}

// ------------------------------------------------------------------ the key

pub fn load_key(src: &KeySource, env: &dyn Fn(&str) -> Option<String>) -> Result<Key, String> {
    match src {
        KeySource::Env(name) => {
            let v = env(name).ok_or_else(|| format!("the variable {name} is not set (start the station through your secret-store command or export it)"))?;
            Key::parse(&v).ok_or_else(|| {
                format!("the variable {name} does not hold an agent key (it starts with wak_)")
            })
        }
        KeySource::File(p) => read_key_file(p).map_err(|e| format!("{e}")),
    }
}

// ------------------------------------------------------------------ talking to Wave

#[derive(Debug, PartialEq, Eq)]
pub enum WaveErr {
    /// 401 or 403: the key is not accepted.
    Key(String),
    /// 423, 429, 503 or no connection: try again later (seconds from Wave's `Retry-After` when it sent one).
    Later(String, Option<u64>),
    /// A tool refused or the answer had an unexpected shape.
    Other(String),
}

fn rpc(
    http: &dyn Http,
    mcp: &str,
    key: &Key,
    id: u64,
    tool: &str,
    args: Value,
) -> Result<Value, WaveErr> {
    let body = json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": { "name": tool, "arguments": args } }).to_string();
    let Some(bearer) = key.for_request(mcp) else {
        return Err(WaveErr::Other(
            "this key is not for that address; nothing was sent".into(),
        ));
    };
    let r = match http.send("POST", mcp, Some(bearer), Some(&body)) {
        Ok(r) => r,
        Err(ConnectError::Network(m)) => {
            return Err(WaveErr::Later(
                format!("no connection to Wave: {}", scrub(&m)),
                None,
            ));
        }
        Err(e) => return Err(WaveErr::Later(scrub(&e.to_string()), None)),
    };
    match r.status {
        200 => {}
        401 | 403 => {
            return Err(WaveErr::Key(format!(
                "Wave does not accept the key ({})",
                r.status
            )));
        }
        423 => {
            return Err(WaveErr::Later(
                "the agent or the company is paused in Wave (423)".into(),
                r.retry_after.or(Some(60)),
            ));
        }
        429 | 503 => {
            return Err(WaveErr::Later(
                format!("Wave asks to wait ({})", r.status),
                r.retry_after.or(Some(30)),
            ));
        }
        s => return Err(WaveErr::Other(format!("Wave answered {s}"))),
    }
    let j: Value = serde_json::from_str(&r.body)
        .map_err(|_| WaveErr::Other("the answer is not JSON".into()))?;
    if j.get("error").is_some() {
        return Err(WaveErr::Other("protocol error".into()));
    }
    let text = j["result"]["content"]
        .as_array()
        .and_then(|a| {
            a.iter()
                .rev()
                .find_map(|c| c.get("text").and_then(Value::as_str))
        })
        .ok_or_else(|| WaveErr::Other("the answer has no content".into()))?;
    let data: Value = serde_json::from_str(text)
        .map_err(|_| WaveErr::Other("the tool's answer is not JSON".into()))?;
    if j["result"]["isError"].as_bool() == Some(true) {
        let code = data["error"]["code"].as_str().unwrap_or("error");
        return Err(WaveErr::Other(format!(
            "{tool} refused: {}",
            code.chars().take(40).collect::<String>()
        )));
    }
    Ok(data)
}

/// A room the agent may write in.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RoomInfo {
    id: String,
    name: String,
    /// The short name (empty when Wave gives none).
    key: String,
}

impl RoomInfo {
    fn label(&self) -> String {
        [&self.name, &self.key, &self.id]
            .into_iter()
            .find(|s| !s.trim().is_empty())
            .map(|s| {
                s.chars()
                    .filter(|c| !super::key::is_invisible(*c))
                    .take(80)
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// What the `rooms` tool is asked: only the rooms the agent may write in. The inbox also brings mentions from rooms it can only read, and a
/// run could not answer there.
fn writable_only() -> Value {
    json!({ "writable": true })
}

/// The answer of `rooms`. An entry that does not say the agent may write there is left out, and so is one without a plain id.
fn writable_rooms(d: &Value) -> Vec<RoomInfo> {
    d["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["can_write"].as_bool() == Some(true))
        .filter_map(|r| {
            let id = r["id"].as_str().filter(|s| plain_id(s))?;
            let cut = |k: &str| r[k].as_str().unwrap_or("").chars().take(80).collect();
            Some(RoomInfo {
                id: id.to_owned(),
                name: cut("name"),
                key: cut("key"),
            })
        })
        .collect()
}

/// The rooms the agent may write in, asked from Wave. An answer without a list is an error, not "none": the sessions of the rooms that are
/// not listed are dropped.
fn listed_rooms(d: &Value) -> Result<Vec<RoomInfo>, String> {
    if !d["items"].is_array() {
        return Err("the list of rooms has no items".into());
    }
    Ok(writable_rooms(d))
}

/// The rooms the agent may write in, as `(id, name)`: what the menu offers when a station is set up.
pub fn list_rooms(http: &dyn Http, mcp: &str, key: &Key) -> Result<Vec<(String, String)>, WaveErr> {
    let d = rpc(http, mcp, key, 1, "rooms", writable_only())?;
    Ok(writable_rooms(&d)
        .into_iter()
        .map(|r| (r.id.clone(), r.label()))
        .collect())
}

/// A name as it is compared when nothing matches it letter for letter: no capitals, spaces or hyphens.
fn loose(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '-' | '\u{2010}'..='\u{2015}'))
        .flat_map(char::to_lowercase)
        .collect()
}

/// How many letters have to be changed, added or removed to get from one text to the other.
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.chars().enumerate() {
        let mut before = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let keep = before + usize::from(x != *y);
            before = row[j + 1];
            row[j + 1] = keep.min(row[j] + 1).min(before + 1);
        }
    }
    row[b.len()]
}

/// The room one `--rooms` word means: its id, else its exact name or short name, else the name compared loosely, but only when exactly one
/// room matches that way. A room served by a guess is worse than not starting.
fn find_room<'r>(rooms: &'r [RoomInfo], want: &str) -> Result<&'r RoomInfo, String> {
    let w = want.trim();
    let l = loose(w);
    let by_id = |r: &RoomInfo| r.id.eq_ignore_ascii_case(w);
    let exact = |r: &RoomInfo| r.name.trim() == w || (!r.key.is_empty() && r.key.trim() == w);
    let close = |r: &RoomInfo| !l.is_empty() && (loose(&r.name) == l || loose(&r.key) == l);
    let tiers: [&dyn Fn(&RoomInfo) -> bool; 3] = [&by_id, &exact, &close];
    for tier in tiers {
        let found: Vec<&RoomInfo> = rooms.iter().filter(|r| tier(r)).collect();
        match found.as_slice() {
            [] => {}
            [one] => return Ok(one),
            many => {
                let list: Vec<String> = many
                    .iter()
                    .take(5)
                    .map(|r| format!("{} (id {})", r.label(), r.id))
                    .collect();
                return Err(format!(
                    "several rooms match `{}`: {}; name the one you mean by its id",
                    scrub(w),
                    list.join(", ")
                ));
            }
        }
    }
    let mut near: Vec<(usize, String)> = rooms
        .iter()
        .map(|r| {
            let n = loose(&r.label());
            let inside = !l.is_empty() && (n.contains(&l) || l.contains(&n));
            (if inside { 0 } else { distance(&l, &n) }, r.label())
        })
        .collect();
    near.sort();
    let names: Vec<String> = near.into_iter().take(3).map(|x| x.1).collect();
    Err(format!(
        "no room called `{}` that the agent can write in{}",
        scrub(w),
        if names.is_empty() {
            " (it can write in none yet)".to_owned()
        } else {
            format!(" (did you mean: {}?)", names.join(", "))
        }
    ))
}

// ------------------------------------------------------------------ who wakes the agent

#[derive(Debug, PartialEq, Eq)]
pub enum Verdict2 {
    Wake { room: String, entry: String },
    Skip(&'static str),
}

/// Pure: does this inbox item wake the agent? Fails closed: an item that does not say plainly that it is not of outside origin does not wake.
pub fn classify(item: &Value, rooms: &BTreeSet<String>) -> Verdict2 {
    let Some(entry) = item
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| plain_id(s))
    else {
        return Verdict2::Skip("an entry without a plain id");
    };
    let Some(room) = item
        .get("room_id")
        .and_then(Value::as_str)
        .filter(|s| plain_id(s))
    else {
        return Verdict2::Skip("an entry without a plain room id");
    };
    match item.get("untrusted").and_then(Value::as_bool) {
        Some(false) => {}
        Some(true) => return Verdict2::Skip("text of outside origin"),
        None => return Verdict2::Skip("an entry that does not say where its text comes from"),
    }
    match item.pointer("/author/kind").and_then(Value::as_str) {
        Some("member") => {}
        Some("agent") => return Verdict2::Skip("written by an agent"),
        _ => return Verdict2::Skip("not written by a person of the company"),
    }
    // rooms are matched by their id (the names were turned into ids once, at the start): a room that is renamed, or a new room with the same
    // name, is not served by accident
    if !rooms.contains(room) {
        return Verdict2::Skip("a room this station does not serve");
    }
    Verdict2::Wake {
        room: room.to_owned(),
        entry: entry.to_owned(),
    }
}

// ------------------------------------------------------------------ state

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StationState {
    /// The next inbox number to ask for; none on the very first start (then everything old is skipped, not woken).
    pub next_seq: Option<u64>,
    /// Unix times of the runs of the last day (for the limits).
    pub runs: Vec<u64>,
    /// Entries already woken for (ids only), so a page that is asked for again does not wake twice.
    pub done: Vec<String>,
    /// The working folders a station of this agent has used (paths only): `agent disconnect` names them.
    pub workdirs: Vec<String>,
    /// Folders that were not there and the station made itself (working folder, `rooms`, room folders, their `notes`): the only things in a
    /// working folder that `agent disconnect` may remove, and only while they are empty.
    pub made: Vec<String>,
    /// Mentions of the last day in rooms the agent may only read, as (entry id, when seen): counted for `station status`, never answered.
    pub unanswered: Vec<(String, u64)>,
    /// Entries whose run never got going and got its one further try (ids only).
    pub tried: Vec<String>,
    /// The limits the last station was started with, for `station status`.
    pub caps: Option<Caps>,
    /// The key of the account the last run counted against (a hash, see `station_account`), for `station status`.
    pub account: Option<String>,
}

/// The limits on the number of runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caps {
    pub per_hour: u32,
    pub per_day: u32,
    pub account_per_hour: u32,
}

impl Caps {
    pub fn of(c: &Config) -> Caps {
        Caps {
            per_hour: c.per_hour,
            per_day: c.per_day,
            account_per_hour: c.account_per_hour,
        }
    }
}

/// Why a mention has to wait for a run. It is never lost: the inbox position stays in front of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    AgentHour {
        limit: u32,
        secs: u64,
    },
    AgentDay {
        limit: u32,
        secs: u64,
    },
    AccountHour {
        limit: u32,
        secs: u64,
    },
    /// Another agent of this account has a run going on this computer.
    AccountBusy,
    /// The account's lock or list of runs cannot be written: without it no run.
    Ledger,
}

impl Hold {
    /// The same words as long as the reason is the same (no times in them): the station says a reason once.
    pub fn reason(self) -> String {
        match self {
            Hold::AgentHour { limit, .. } => format!("limit of {limit} wakes per hour reached"),
            Hold::AgentDay { limit, .. } => format!("limit of {limit} wakes per day reached"),
            Hold::AccountHour { limit, .. } => format!(
                "limit of {limit} wakes per hour of this Claude account reached (all agents on this computer)"
            ),
            Hold::AccountBusy => "another agent on this computer is running a wake".into(),
            Hold::Ledger => {
                "the list of runs of this Claude account cannot be written in the state folder"
                    .into()
            }
        }
    }
}

impl StationState {
    pub fn load(path: &Path) -> StationState {
        let Some(v) = fs::read_to_string(path)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        else {
            return StationState::default();
        };
        let list = |k: &str| -> Vec<Value> {
            v.get(k)
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        };
        StationState {
            next_seq: v.get("next_seq").and_then(Value::as_u64),
            runs: list("runs").iter().filter_map(Value::as_u64).collect(),
            done: list("done")
                .iter()
                .filter_map(Value::as_str)
                .filter(|s| plain_id(s))
                .map(str::to_owned)
                .collect(),
            workdirs: list("workdirs")
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
            made: list("made")
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
            unanswered: list("unanswered")
                .iter()
                .filter_map(|e| {
                    let id = e[0].as_str().filter(|s| plain_id(s))?;
                    Some((id.to_owned(), e[1].as_u64()?))
                })
                .collect(),
            tried: list("tried")
                .iter()
                .filter_map(Value::as_str)
                .filter(|s| plain_id(s))
                .map(str::to_owned)
                .collect(),
            caps: v.get("caps").and_then(|c| {
                let n = |k: &str| c.get(k).and_then(Value::as_u64)?.try_into().ok();
                Some(Caps {
                    per_hour: n("per_hour")?,
                    per_day: n("per_day")?,
                    account_per_hour: n("account_per_hour")?,
                })
            }),
            account: v
                .get("account")
                .and_then(Value::as_str)
                .filter(|s| plain_id(s))
                .map(str::to_owned),
        }
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        atomic_write(
            path,
            json!({
                "next_seq": self.next_seq,
                "runs": self.runs,
                "done": self.done,
                "workdirs": self.workdirs,
                "made": self.made,
                "unanswered": self.unanswered,
                "tried": self.tried,
                "caps": self.caps.map(|c| json!({ "per_hour": c.per_hour, "per_day": c.per_day, "account_per_hour": c.account_per_hour })),
                "account": self.account,
            })
            .to_string()
            .as_bytes(),
            0o600,
        )
    }

    fn remember(&mut self, entries: &[String]) {
        remember_in(&mut self.done, entries);
    }
}

fn remember_in(ids: &mut Vec<String>, entries: &[String]) {
    ids.extend(entries.iter().cloned());
    let n = ids.len();
    if n > DONE_KEEP {
        ids.drain(..n - DONE_KEEP);
    }
}

pub struct Paths {
    pub state: PathBuf,
    pub sessions: PathBuf,
    pub mcp: PathBuf,
    pub paused: PathBuf,
    pub runs_log: PathBuf,
    pub lock: PathBuf,
    /// The process id of the wake that is going (written by the spawner).
    pub child: PathBuf,
}

pub fn paths(dirs: &Dirs, agent: &str) -> Paths {
    Paths {
        state: dirs.state.join(format!("{agent}.station.json")),
        sessions: dirs.state.join(format!("{agent}.sessions.json")),
        mcp: dirs.state.join(format!("{agent}.mcp.json")),
        paused: dirs.state.join(format!("{agent}.station.paused")),
        runs_log: dirs.state.join(format!("{agent}.runs.log")),
        lock: dirs.state.join(format!("{agent}.station.lock")),
        child: dirs.state.join(format!("{agent}.station.child")),
    }
}

// ------------------------------------------------------------------ one station per agent

/// Second line of a lock whose station also keeps the file locked at the system. Such a lock goes away with the process however it ends
/// (Ctrl-C, a closed window, a kill, a power cut), and a process that later gets the same number does not count as the station.
const HELD_MARK: &str = "held";

const LOCK_FRESH: Duration = Duration::from_secs(90);
const LOCK_BEAT: Duration = Duration::from_secs(15);

/// Whether a process with this id exists (Linux and macOS; elsewhere the age of the lock file decides).
fn pid_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        if pid == 0 || pid > i32::MAX as u32 {
            return false;
        }
        // SAFETY: signal 0 only checks that the process exists and may be signalled.
        let r = unsafe { libc::kill(pid as i32, 0) };
        r == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

/// A wake of an earlier station that is still going (the station was killed hard and its run was left behind): a new wake must not start next
/// to it. Nothing is ended here; the person decides. A stale file of a run that is over is removed.
pub fn previous_wake_running(child_file: &Path) -> Option<u32> {
    let pid: u32 = fs::read_to_string(child_file).ok()?.trim().parse().ok()?;
    if pid_alive(pid) {
        Some(pid)
    } else {
        let _ = fs::remove_file(child_file);
        None
    }
}

/// Whether `name`, as the system calls a process, is this program.
fn is_our_name(name: &str) -> bool {
    let lower = name.trim().to_lowercase();
    let n = lower.strip_suffix(".exe").unwrap_or(&lower);
    let own = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_stem().map(|s| s.to_string_lossy().to_lowercase()));
    n == "stonewave"
        // Linux cuts the name to 15 letters
        || own.is_some_and(|o| o == n || (n.len() == 15 && o.starts_with(n)))
}

/// Whether process `pid` exists and is this program. `None`: the system could not be asked.
#[cfg(target_os = "linux")]
fn is_stonewave_process(pid: u32) -> Option<bool> {
    match fs::read_to_string(format!("/proc/{pid}/comm")) {
        Ok(name) => Some(is_our_name(&name)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && Path::new("/proc/self").exists() => {
            Some(false)
        }
        Err(_) => None,
    }
}

#[cfg(all(unix, not(target_os = "linux")))]
fn is_stonewave_process(pid: u32) -> Option<bool> {
    if !pid_alive(pid) {
        return Some(false);
    }
    let out = std::process::Command::new("/bin/ps")
        .args(["-p", &pid.to_string(), "-o", "comm="])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let name = Path::new(text.trim())
        .file_name()?
        .to_string_lossy()
        .into_owned();
    Some(is_our_name(&name))
}

#[cfg(windows)]
fn is_stonewave_process(pid: u32) -> Option<bool> {
    let program = crate::update::system_directory()?.join("tasklist.exe");
    let out = std::process::Command::new(program)
        .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| tasklist_is_ours(&String::from_utf8_lossy(&out.stdout)))
}

/// `"stonewave.exe","1234",...`; when there is no such process, a sentence in the language of Windows that starts with no quote.
#[cfg(any(windows, test))]
fn tasklist_is_ours(text: &str) -> bool {
    text.lines()
        .filter_map(|l| l.strip_prefix('"')?.split('"').next())
        .any(is_our_name)
}

/// Opens the lock file and locks it at the system. `Ok(None)`: someone holds it (a running station, or for an account's lock a run).
#[cfg(unix)]
fn open_locked(path: &Path, create: bool) -> std::io::Result<Option<fs::File>> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    loop {
        let f = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(create)
            .truncate(false)
            .mode(0o600)
            .open(path)?;
        // SAFETY: flock on a descriptor that is open for as long as `f` lives.
        if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            let e = std::io::Error::last_os_error();
            return if e.kind() == std::io::ErrorKind::WouldBlock {
                Ok(None)
            } else {
                Err(e)
            };
        }
        // a station that ended may have removed the file between the open and the lock: then this is not the lock any more
        if fs::metadata(path).is_ok_and(|m| f.metadata().is_ok_and(|n| m.ino() == n.ino())) {
            return Ok(Some(f));
        }
    }
}

/// Windows: while the station has the file open, nobody else can open it for writing or delete it.
#[cfg(windows)]
fn open_locked(path: &Path, create: bool) -> std::io::Result<Option<fs::File>> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ: u32 = 1;
    const ERROR_SHARING_VIOLATION: i32 = 32;
    match fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(create)
        .truncate(false)
        .share_mode(FILE_SHARE_READ)
        .open(path)
    {
        Ok(f) => Ok(Some(f)),
        Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION) => Ok(None),
        Err(e) => Err(e),
    }
}

/// A lock file that no station holds at the system: is one running all the same? A station of an earlier version keeps only its process id
/// in it; that process must still exist and be this program. Where that cannot be asked, a file touched in the last 90 seconds counts.
fn left_over_is_running(text: &str, file: &fs::File, probe: &dyn Fn(u32) -> Option<bool>) -> bool {
    let mut lines = text.lines();
    let first = lines.next().unwrap_or("").trim();
    if text.trim().is_empty() || lines.next() == Some(HELD_MARK) {
        return false;
    }
    let fresh = || {
        file.metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age < LOCK_FRESH)
    };
    match first.parse::<u32>() {
        Ok(p) if p == std::process::id() => false,
        Ok(p) => probe(p).unwrap_or_else(fresh),
        Err(_) => fresh(),
    }
}

/// Whether a station is running for this lock file.
pub fn station_running(lock: &Path) -> bool {
    match open_locked(lock, false) {
        Ok(None) => true,
        Ok(Some(mut f)) => {
            let mut text = String::new();
            let _ = f.read_to_string(&mut text);
            left_over_is_running(&text, &f, &is_stonewave_process)
        }
        Err(_) => false,
    }
}

/// A lock file that a running station holds and keeps fresh: a second station for the same agent would share the inbox position and wake twice.
pub struct Lock {
    path: PathBuf,
    file: Option<Arc<fs::File>>,
    stop: Arc<AtomicBool>,
    beat: Option<thread::JoinHandle<()>>,
}

impl Lock {
    /// Refused while another station of this agent runs; a lock that was left behind is taken over.
    pub fn acquire(path: &Path) -> Result<Lock, String> {
        Lock::acquire_with(path, &is_stonewave_process)
    }

    fn acquire_with(path: &Path, probe: &dyn Fn(u32) -> Option<bool>) -> Result<Lock, String> {
        let running = |who: &str| {
            format!(
                "another station for this agent is running (process {}); stop it first. If you are sure it is gone, delete {}",
                who.lines()
                    .next()
                    .unwrap_or("")
                    .chars()
                    .take(12)
                    .collect::<String>(),
                super::dirs::text(path)
            )
        };
        let cannot = |e: std::io::Error| format!("cannot write the lock file: {}", e.kind());
        let Some(mut f) = open_locked(path, true).map_err(cannot)? else {
            return Err(running(&fs::read_to_string(path).unwrap_or_default()));
        };
        let mut text = String::new();
        let _ = f.read_to_string(&mut text);
        if left_over_is_running(&text, &f, probe) {
            return Err(running(&text));
        }
        f.set_len(0)
            .and_then(|()| f.seek(SeekFrom::Start(0)))
            .and_then(|_| f.write_all(format!("{}\n{HELD_MARK}\n", std::process::id()).as_bytes()))
            .map_err(cannot)?;
        let file = Arc::new(f);
        let stop = Arc::new(AtomicBool::new(false));
        let (f2, s2) = (file.clone(), stop.clone());
        let beat = thread::spawn(move || {
            let mut waited = Duration::ZERO;
            while !s2.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(250));
                waited += Duration::from_millis(250);
                if waited >= LOCK_BEAT {
                    waited = Duration::ZERO;
                    let _ = f2.set_modified(SystemTime::now());
                }
            }
        });
        Ok(Lock {
            path: path.to_path_buf(),
            file: Some(file),
            stop,
            beat: Some(beat),
        })
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(b) = self.beat.take() {
            let _ = b.join();
        }
        // Windows deletes only a file that is closed; elsewhere it is removed while it is still held, so nobody takes it in between
        if cfg!(windows) {
            drop(self.file.take());
        }
        let _ = fs::remove_file(&self.path);
        drop(self.file.take());
    }
}

// ------------------------------------------------------------------ the working folder

fn same_place(a: &Path, b: &Path) -> bool {
    if cfg!(any(windows, target_os = "macos")) {
        a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
    } else {
        a == b
    }
}

pub(super) fn starts_with_place(path: &Path, prefix: &Path) -> bool {
    let (p, q): (Vec<_>, Vec<_>) = (path.components().collect(), prefix.components().collect());
    p.len() >= q.len()
        && p.iter()
            .zip(q.iter())
            .all(|(x, y)| same_place(Path::new(x.as_os_str()), Path::new(y.as_os_str())))
}

/// The real place of a path, or the path itself where it does not exist (yet).
pub(super) fn real(p: &Path) -> PathBuf {
    let mut rest: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = p.to_path_buf();
    loop {
        if let Ok(c) = fs::canonicalize(&cur) {
            return rest.iter().rev().fold(c, |a, r| a.join(r));
        }
        match (cur.file_name().map(ToOwned::to_owned), cur.parent()) {
            (Some(n), Some(par)) => {
                rest.push(n);
                cur = par.to_path_buf();
            }
            _ => return p.to_path_buf(),
        }
    }
}

/// The working folder is where the wake may read and write. It must not be a place the key or the engine's login live in or above, and it is
/// compared by its real place (links, `..` and capital letters do not get around it).
pub fn check_workdir(
    work: &Path,
    dirs: &Dirs,
    key_file: Option<&Path>,
) -> Result<Vec<String>, String> {
    check_workdir_place(work, dirs, key_file)?;
    check_workdir_content(work)
}

/// The checks of the place alone: nothing is created or changed, so `--dry-run` can say "refused" too.
pub fn check_workdir_place(
    work: &Path,
    dirs: &Dirs,
    key_file: Option<&Path>,
) -> Result<(), String> {
    if !work.is_absolute() {
        return Err("the working folder must be a full path".into());
    }
    if work.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("the working folder cannot contain `..`".into());
    }
    let canon = real(work);
    if canon.parent().is_none() || same_place(&canon, &real(&dirs.home)) {
        return Err("the working folder cannot be the root or your whole home folder".into());
    }
    let guarded_homes = [
        ".claude",
        ".ssh",
        ".grok",
        ".aws",
        ".gnupg",
        ".kube",
        ".docker",
        ".config",
        ".npm",
        ".cargo",
        "Library",
        "AppData",
        ".local/share/keyrings",
        ".local/share/gnome-keyring",
    ];
    let mut guarded: Vec<PathBuf> = vec![
        dirs.config.clone(),
        dirs.state.clone(),
        dirs.codex_home.clone(),
    ];
    guarded.extend(guarded_homes.iter().map(|n| dirs.home.join(n)));
    for g in guarded {
        let g = real(&g);
        // the folders under the user's own config and state folders that are NOT keys are fine only if they are the agent's room folders;
        // `.config` and `.local` are guarded as a whole unless the working folder is nowhere in them
        if starts_with_place(&canon, &g) || starts_with_place(&g, &canon) {
            return Err(format!(
                "the working folder cannot be or contain {} (it holds keys or logins)",
                super::dirs::text(&g)
            ));
        }
    }
    if let Some(k) = key_file
        && starts_with_place(&real(k), &canon)
    {
        return Err("the key file lies inside the working folder".into());
    }
    Ok(())
}

/// Makes the folder (private) and looks inside it: links that lead out are refused, instruction files are warned about.
fn check_workdir_content(work: &Path) -> Result<Vec<String>, String> {
    fs::create_dir_all(work)
        .map_err(|e| format!("cannot create the working folder: {}", e.kind()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(work, fs::Permissions::from_mode(0o700));
    }
    let canon = fs::canonicalize(work)
        .map_err(|e| format!("cannot read the working folder: {}", e.kind()))?;
    let mut warnings = Vec::new();
    let mut seen = 0usize;
    let mut stack = vec![(work.to_path_buf(), 0u8)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            seen += 1;
            if seen > 5000 {
                warnings.push("the working folder is large; only the first 5000 entries were checked for links".into());
                stack.clear();
                break;
            }
            let p = e.path();
            let Ok(meta) = fs::symlink_metadata(&p) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                let target = fs::canonicalize(&p).map_err(|_| {
                    format!(
                        "{} is a link that leads nowhere; remove it",
                        super::dirs::text(&p)
                    )
                })?;
                if !starts_with_place(&target, &canon) {
                    return Err(format!(
                        "{} is a link that leads out of the working folder; remove it",
                        super::dirs::text(&p)
                    ));
                }
            } else if meta.is_dir() && depth < 3 {
                stack.push((p, depth + 1));
            }
        }
    }
    for name in ["CLAUDE.md", "AGENTS.md", ".mcp.json", ".claude"] {
        if work.join(name).exists() {
            warnings.push(format!("{name} is in the working folder: the agent reads its instructions, so only use a folder you trust"));
        }
    }
    Ok(warnings)
}

/// What a folder may not carry for a wake to start in it: settings, hooks or MCP servers of their own, or a local instruction file that can hold them.
/// Looked for in the room's folder and in every folder above it up to the working folder.
const PLANTABLE: &[&str] = &[".claude", ".mcp.json", "CLAUDE.local.md"];

pub fn settings_found(room_dir: &Path, workdir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = Some(room_dir);
    while let Some(d) = cur {
        for n in PLANTABLE {
            if fs::symlink_metadata(d.join(n)).is_ok() {
                out.push(format!(
                    "{n} in {}",
                    d.file_name()
                        .map_or("?".into(), |f| f.to_string_lossy().into_owned())
                ));
            }
        }
        if d == workdir {
            break;
        }
        cur = d.parent();
    }
    out
}

/// A wake only gets to write inside its room folder: whatever of that kind appeared there is removed.
pub fn strip_planted(room_dir: &Path) -> Vec<String> {
    let mut removed = Vec::new();
    for n in PLANTABLE {
        let p = room_dir.join(n);
        let Ok(meta) = fs::symlink_metadata(&p) else {
            continue;
        };
        let done = if meta.is_dir() {
            fs::remove_dir_all(&p).is_ok()
        } else {
            fs::remove_file(&p).is_ok()
        };
        if done {
            removed.push((*n).to_owned());
        }
    }
    removed
}

// ------------------------------------------------------------------ the station

pub struct Deps<'a> {
    pub http: &'a dyn Http,
    pub spawn: &'a dyn Spawn,
    pub now: &'a dyn Fn() -> u64,
    /// The whole environment of this process (the run gets only the allowed part of it).
    pub env: &'a dyn Fn() -> Vec<(String, String)>,
    pub which: &'a dyn Fn(&str) -> Option<PathBuf>,
    /// Set by a signal: a run that is going is ended and the station stops.
    pub stop: &'a AtomicBool,
}

#[derive(Debug, Default, PartialEq)]
pub struct Report {
    /// Rooms woken, with how the wake ended.
    pub woke: Vec<(String, String)>,
    pub skipped: Vec<&'static str>,
    /// Something that holds the station back until later (limit, pause, Wave busy). Said once by the loop.
    pub waiting: Option<String>,
    /// When what holds it back is a limit or another agent's run: which, and for how long.
    pub hold: Option<Hold>,
    /// Something that needs a person (the key is refused, the engine is not logged in).
    pub fatal: Option<String>,
    /// The waiting is a problem on the way to Wave (not a pause or a limit): wait longer and longer.
    pub backoff: bool,
    /// Seconds Wave asked to wait.
    pub wait_secs: Option<u64>,
    /// Things to say once (the rooms that are served, settings a wake wrote that were removed).
    pub notes: Vec<String>,
}

impl Report {
    fn held(&mut self, h: Hold) {
        self.waiting = Some(h.reason());
        self.hold = Some(h);
    }
}

enum RoomsErr {
    Fatal(String),
    Wait(String, Option<u64>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Ok,
    Timeout,
    Failed,
    NotStarted,
    Login,
    TooOld,
    Stopped,
    FolderRefused,
    /// A limit was reached between two runs of one wake: the mention waits.
    Held(Hold),
}

impl Outcome {
    fn word(self) -> &'static str {
        match self {
            Outcome::Ok => "ok",
            Outcome::Timeout => "timeout",
            Outcome::Failed => "failed",
            Outcome::NotStarted => "not-started",
            Outcome::Login => "login",
            Outcome::TooOld => "too-old",
            Outcome::Stopped => "stopped",
            Outcome::FolderRefused => "folder-refused",
            Outcome::Held(_) => "held",
        }
    }
}

struct Ran {
    ended: Ended,
    verdict: Option<Verdict>,
    /// Claude Code did not know a flag (it is older than the station needs).
    usage_error: bool,
}

pub struct Station<'a> {
    pub cfg: Config,
    pub deps: Deps<'a>,
    pub dirs: Dirs,
    pub paths: Paths,
    key: Key,
    pub state: StationState,
    pub sessions: Sessions,
    /// The ids of the rooms that are served now: the rooms the agent may write in, narrowed by `only`.
    pub room_ids: BTreeSet<String>,
    /// The ids of all rooms the agent may write in, as last listed.
    writable: BTreeSet<String>,
    /// The ids of the rooms named with `--rooms` (the names are turned into ids once); none: no restriction.
    only: Option<BTreeSet<String>>,
    /// Names of the rooms seen, to say which room came or went.
    room_names: BTreeMap<String, String>,
    rooms_resolved: bool,
    /// When the rooms were last listed.
    rooms_listed: u64,
    /// The account of the runs as last read; none while it could not be read.
    pub account: Option<ClaudeAccount>,
    /// Held while a run is going: one run at a time on this computer (the state folder).
    account_lock: Option<fs::File>,
    notes: Vec<String>,
    rpc_id: u64,
}

impl<'a> Station<'a> {
    pub fn new(cfg: Config, deps: Deps<'a>, dirs: Dirs, paths: Paths, key: Key) -> Station<'a> {
        let mut state = StationState::load(&paths.state);
        let workdir = super::dirs::text(&cfg.workdir);
        if !state.workdirs.contains(&workdir) {
            state.workdirs.push(workdir);
        }
        state.caps = Some(Caps::of(&cfg));
        let sessions = Sessions::load(&paths.sessions);
        Station {
            cfg,
            deps,
            dirs,
            paths,
            key,
            state,
            sessions,
            room_ids: BTreeSet::new(),
            writable: BTreeSet::new(),
            only: None,
            room_names: BTreeMap::new(),
            rooms_resolved: false,
            rooms_listed: 0,
            account: None,
            account_lock: None,
            notes: Vec::new(),
            rpc_id: 0,
        }
    }

    fn call(&mut self, tool: &str, mut args: Value) -> Result<Value, WaveErr> {
        self.rpc_id += 1;
        args["session"] = json!(format!("station-{}", self.cfg.agent));
        rpc(
            self.deps.http,
            &self.cfg.mcp_url,
            &self.key,
            self.rpc_id,
            tool,
            args,
        )
    }

    fn save_state(&self) {
        let _ = self.state.save(&self.paths.state);
    }

    /// Notes a folder the station has just made.
    fn note_made(&mut self, dir: &Path) {
        let dir = super::dirs::text(dir);
        if !self.state.made.contains(&dir) {
            self.state.made.push(dir);
        }
    }

    /// Writes down right away what `prepare` made and the limits of this station, so they are known even if it ends before its first look at
    /// Wave. For the holder of the lock only.
    pub fn keep_made(&self) {
        self.save_state();
    }

    /// The first look at the rooms: the names of `--rooms` become ids, once. Without `--rooms` every room the agent may write in is served.
    fn resolve_rooms(&mut self) -> Result<(), RoomsErr> {
        let d = match self.call("rooms", writable_only()) {
            Ok(d) => d,
            Err(WaveErr::Key(m)) => return Err(RoomsErr::Fatal(m)),
            Err(WaveErr::Later(m, secs)) => return Err(RoomsErr::Wait(m, secs)),
            Err(WaveErr::Other(m)) => return Err(RoomsErr::Wait(m, None)),
        };
        let rooms = listed_rooms(&d).map_err(|m| RoomsErr::Wait(m, None))?;
        self.forget_lost_rooms(&rooms);
        if !self.cfg.rooms.is_empty() {
            let mut ids = BTreeSet::new();
            for want in &self.cfg.rooms {
                ids.insert(find_room(&rooms, want).map_err(RoomsErr::Fatal)?.id.clone());
            }
            self.only = Some(ids);
        }
        self.take_rooms(&rooms);
        if self.room_ids.is_empty() {
            self.notes.push(
                "the agent may not write in any room yet; it is woken as soon as it is added to one"
                    .into(),
            );
        }
        self.rooms_resolved = true;
        Ok(())
    }

    /// The sessions of rooms the agent may not write in any more are dropped for good: coming back to such a room starts a new session. Only
    /// with a list Wave has just sent; `--rooms` has no part in this.
    fn forget_lost_rooms(&mut self, rooms: &[RoomInfo]) {
        self.rooms_listed = (self.deps.now)();
        let writable = rooms.iter().map(|r| r.id.clone()).collect();
        let gone = self.sessions.drop_lost(&writable);
        if gone.is_empty() {
            return;
        }
        for id in gone {
            self.notes.push(format!(
                "dropped the session of room {}: the agent may not write there any more",
                id.chars().take(8).collect::<String>()
            ));
        }
        self.save_sessions();
    }

    fn save_sessions(&self) {
        let _ = self.sessions.save(&self.paths.sessions);
    }

    /// Sessions of an earlier version get their time now; rooms that did not wake the agent for a long time start fresh next time.
    fn tidy_sessions(&mut self) {
        let now = (self.deps.now)();
        let stamped = self.sessions.stamp(now);
        let gone = self.sessions.drop_unused(now);
        for id in &gone {
            self.notes.push(format!(
                "dropped the session of room {}: it did not wake the agent for 30 days; the next mention starts a new one",
                id.chars().take(8).collect::<String>()
            ));
        }
        if stamped || !gone.is_empty() {
            self.save_sessions();
        }
    }

    /// Sets the served rooms from what Wave lists now, and says which room came or went.
    fn take_rooms(&mut self, rooms: &[RoomInfo]) {
        self.writable = rooms.iter().map(|r| r.id.clone()).collect();
        let served: Vec<&RoomInfo> = rooms
            .iter()
            .filter(|r| self.only.as_ref().is_none_or(|o| o.contains(&r.id)))
            .collect();
        let now: BTreeSet<String> = served.iter().map(|r| r.id.clone()).collect();
        let short = |id: &str| id.chars().take(8).collect::<String>();
        for r in &served {
            self.room_names.insert(r.id.clone(), r.label());
            if !self.room_ids.contains(&r.id) {
                self.notes
                    .push(format!("serving room {} ({})", r.label(), short(&r.id)));
            }
        }
        for id in self.room_ids.difference(&now) {
            self.notes.push(format!(
                "no longer serving room {} ({}): the agent may not write there any more",
                self.room_names.get(id).map_or("?", String::as_str),
                short(id)
            ));
        }
        self.room_ids = now;
    }

    /// Asks Wave again which rooms the agent may write in: it may have been added to one, or removed from one, since the last look.
    fn refresh_rooms(&mut self) -> Result<(), WaveErr> {
        let d = self.call("rooms", writable_only())?;
        let rooms = listed_rooms(&d).map_err(WaveErr::Other)?;
        self.forget_lost_rooms(&rooms);
        self.take_rooms(&rooms);
        Ok(())
    }

    fn write_mcp_file(&self) -> std::io::Result<()> {
        if let Some(d) = self.paths.mcp.parent() {
            fs::create_dir_all(d)?;
        }
        atomic_write(
            &self.paths.mcp,
            claude::mcp_config(&self.cfg.mcp_url).as_bytes(),
            0o600,
        )
    }

    /// The folder of one room: a run sees only this one.
    pub fn room_dir(&self, room: &str) -> PathBuf {
        self.cfg.workdir.join("rooms").join(room)
    }

    /// The command of one wake, as it would be started.
    pub fn plan(&self, prompt: &str, resume: Option<&str>, cwd: &Path) -> Result<RunReq, String> {
        let program = self.program()?;
        // the run gets the key only with the address it belongs to in its settings
        let key = self
            .key
            .for_request(&self.cfg.mcp_url)
            .ok_or("this key is not for the address of this station; nothing was started")?;
        let env = clean_env((self.deps.env)(), &[(KEY_VAR.to_owned(), key.to_owned())]);
        Ok(RunReq {
            program,
            args: claude::build_args(prompt, &self.paths.mcp, &self.cfg.settings, resume),
            env,
            cwd: cwd.to_path_buf(),
            timeout: self.cfg.timeout,
            grace: self.cfg.grace,
            pid_file: Some(self.paths.child.clone()),
        })
    }

    fn program(&self) -> Result<PathBuf, String> {
        super::spawn::find_program(self.cfg.program.as_deref(), "claude", self.deps.which).ok_or_else(
            || {
                "Claude Code (`claude`) is not on the PATH; install it or give its path with --claude"
                    .to_owned()
            },
        )
    }

    /// Asks `claude auth status` which account the runs use now, with the environment of a wake without the agent's key. A status that cannot
    /// be read leaves what was read before. The key the station counts under (the hash, nothing else) is written down for `station status`.
    /// For the holder of the station's lock only.
    pub fn read_account(&mut self) {
        let Ok(program) = self.program() else { return };
        let cwd = if self.dirs.state.is_dir() {
            self.dirs.state.clone()
        } else {
            self.dirs.home.clone()
        };
        let env = clean_env((self.deps.env)(), &[]);
        if let Some(now) = account::read(self.deps.spawn, program, env, cwd, self.deps.stop) {
            if self.account.as_ref().is_some_and(|a| a.key() != now.key()) {
                self.notes.push(
                    "the Claude account of the runs changed; the limit of the account now counts for the new one"
                        .into(),
                );
            }
            self.account = Some(now);
        }
        let key = Some(self.account_key());
        if self.state.account != key {
            self.state.account = key;
            self.save_state();
        }
    }

    pub fn account_key(&self) -> String {
        self.account
            .as_ref()
            .map_or_else(|| account::UNKNOWN.to_owned(), ClaudeAccount::key)
    }

    /// The limit of the agent that does not let one more run start, the one that lasts longest.
    fn agent_hold(&self, now: u64) -> Option<Hold> {
        let hour = account::free_in(&self.state.runs, now, HOUR, self.cfg.per_hour);
        let day = account::free_in(&self.state.runs, now, DAY, self.cfg.per_day);
        match (hour, day) {
            (Some(h), d) if d.is_none_or(|d| h >= d) => Some(Hold::AgentHour {
                limit: self.cfg.per_hour,
                secs: h,
            }),
            (_, Some(d)) => Some(Hold::AgentDay {
                limit: self.cfg.per_day,
                secs: d,
            }),
            _ => None,
        }
    }

    fn account_hold(&self, now: u64) -> Option<Hold> {
        let runs = account::load_runs(&self.dirs.state, &self.account_key());
        account::free_in(&runs, now, HOUR, self.cfg.account_per_hour).map(|secs| {
            Hold::AccountHour {
                limit: self.cfg.account_per_hour,
                secs,
            }
        })
    }

    /// Whether `n` runs fit under every limit now. A limit below `n` never fits them.
    fn room_for(&self, now: u64, n: u32) -> bool {
        let fits = |runs: &[u64], window, cap| account::used(runs, now, window) + n <= cap;
        fits(&self.state.runs, HOUR, self.cfg.per_hour)
            && fits(&self.state.runs, DAY, self.cfg.per_day)
            && fits(
                &account::load_runs(&self.dirs.state, &self.account_key()),
                HOUR,
                self.cfg.account_per_hour,
            )
    }

    /// Takes this computer for one wake: no other agent's station runs meanwhile, and the limit of the account lets a run start. The account
    /// is asked for again right before, so the limit follows a change of the login.
    fn take_account(&mut self) -> Result<(), Hold> {
        let lock = match open_locked(&account::lock_path(&self.dirs.state), true) {
            Ok(Some(f)) => f,
            Ok(None) => return Err(Hold::AccountBusy),
            Err(_) => return Err(Hold::Ledger),
        };
        let asked = self.account.is_none();
        if asked {
            self.read_account();
        }
        if let Some(h) = self.account_hold((self.deps.now)()) {
            return Err(h);
        }
        if !asked {
            let before = self.account_key();
            self.read_account();
            if self.account_key() != before
                && let Some(h) = self.account_hold((self.deps.now)())
            {
                return Err(h);
            }
        }
        self.account_lock = Some(lock);
        Ok(())
    }

    fn log_run(&self, room: &str, ended: &str, v: Option<&Verdict>, secs: u64) {
        let line = format!(
            "{} room={} ended={} secs={} turns={} cost={}\n",
            (self.deps.now)(),
            room,
            ended,
            secs,
            v.and_then(|v| v.turns)
                .map_or("?".into(), |t| t.to_string()),
            v.and_then(|v| v.cost_usd)
                .map_or("?".into(), |c| format!("{c:.4}")),
        );
        if let Some(d) = self.paths.runs_log.parent() {
            let _ = fs::create_dir_all(d);
        }
        let old = fs::read_to_string(&self.paths.runs_log).unwrap_or_default();
        let kept: Vec<&str> = old
            .lines()
            .rev()
            .take(999)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let _ = atomic_write(
            &self.paths.runs_log,
            (kept.join("\n") + if kept.is_empty() { "" } else { "\n" } + &line).as_bytes(),
            0o600,
        );
    }

    /// One run against the room's session. Counts against the limits of the agent and of the account whether it works or not. The caller
    /// holds the account's lock and has looked at the limits.
    fn run_once(
        &mut self,
        room: &str,
        cwd: &Path,
        prompt: &str,
        resume: Option<&str>,
    ) -> Result<Ran, String> {
        let req = self.plan(prompt, resume, cwd)?;
        let now = (self.deps.now)();
        let key = self.account_key();
        account::add_run(&self.dirs.state, &key, now).map_err(|e| {
            format!(
                "cannot write the account's list of runs in the state folder: {}",
                e.kind()
            )
        })?;
        self.state.runs.retain(|t| account::counts(*t, now, DAY));
        self.state.runs.push(now);
        self.state.account = Some(key);
        self.save_state();
        if let Some(s) = self.sessions.rooms.get_mut(room) {
            s.used = Some(now);
            self.save_sessions();
        }
        let mut out = self.deps.spawn.run(&req, self.deps.stop);
        // Windows gives Ctrl-C to the run as well: it may end before the station has seen the stop. Such a run was stopped, it did not fail.
        if self.deps.stop.load(Ordering::SeqCst) && !matches!(out.ended, Ended::Exited(Some(0))) {
            out.ended = Ended::Stopped;
        }
        let verdict = claude::parse_verdict(&out.stdout, &out.stderr);
        let usage_error =
            verdict.is_none() && matches!(out.ended, Ended::Exited(Some(c)) if c != 0) && {
                let e = out.stderr.to_lowercase();
                e.contains("unknown option")
                    || e.contains("unknown argument")
                    || e.contains("unrecognized")
            };
        let how = match (&out.ended, &verdict) {
            (Ended::TimedOut, _) => "timeout".to_owned(),
            (Ended::Stopped, _) => "stopped".to_owned(),
            (Ended::CouldNotStart(k), _) => format!("not-started:{k}"),
            (Ended::Exited(c), Some(v)) if !v.is_error && *c == Some(0) => "ok".to_owned(),
            (Ended::Exited(c), _) => format!("failed:{}", c.map_or("?".into(), |c| c.to_string())),
        };
        self.log_run(room, &how, verdict.as_ref(), out.elapsed.as_secs());
        Ok(Ran {
            ended: out.ended,
            verdict,
            usage_error,
        })
    }

    /// The handover: the old session writes a short note, then the room starts a new session that reads it. `None` = not now (the limits have
    /// no room for this run and the wake after it, or the old session could not write the note): the session simply goes on and the next wake
    /// tries again.
    fn rotate(&mut self, room: &str, s: &RoomSession, dir: &Path) -> Option<RoomSession> {
        if !self.room_for((self.deps.now)(), 2) || self.deps.stop.load(Ordering::SeqCst) {
            return None;
        }
        let note = dir.join(NOTE);
        let _ = fs::remove_file(&note);
        let notes = dir.join("notes");
        if fs::symlink_metadata(&notes).is_err() && fs::create_dir_all(&notes).is_ok() {
            self.note_made(&notes);
        }
        let prompt = format!("{} The file: {NOTE}", claude::HANDOVER_PROMPT);
        let ran = self
            .run_once(room, dir, &prompt, s.session.as_deref())
            .ok()?;
        match (&ran.ended, &ran.verdict) {
            (Ended::Exited(Some(0)), Some(v)) if !v.is_error && note.exists() => {
                Some(RoomSession {
                    session: None,
                    wakes: 0,
                    started: (self.deps.now)(),
                    note: Some(NOTE.to_owned()),
                    used: Some((self.deps.now)()),
                })
            }
            _ => None,
        }
    }

    /// One wake of one room. Before it: a folder that carries settings, hooks or MCP servers of its own is refused. After it: anything of that kind the
    /// wake wrote is removed (it would be read on the next resume).
    fn wake_room(&mut self, room: &str, entries: &[String]) -> Result<Outcome, String> {
        let dir = self.room_dir(room);
        let found = settings_found(&dir, &self.cfg.workdir);
        if !found.is_empty() {
            self.notes.push(format!(
                "room {} is not woken: its folder (or one above it) has {}; remove it, a wake must not start with settings of its own",
                room.chars().take(8).collect::<String>(),
                found.join(", ")
            ));
            return Ok(Outcome::FolderRefused);
        }
        let outcome = self.wake_room_inner(room, entries);
        let removed = strip_planted(&dir);
        if !removed.is_empty() {
            self.notes.push(format!(
                "removed {} that a wake wrote into the folder of room {}",
                removed.join(", "),
                room.chars().take(8).collect::<String>()
            ));
        }
        outcome
    }

    fn wake_room_inner(&mut self, room: &str, entries: &[String]) -> Result<Outcome, String> {
        let key_file = match &self.cfg.key {
            KeySource::File(p) => Some(p.clone()),
            KeySource::Env(_) => None,
        };
        // a folder that is not acceptable (a link that leads out, say) stops THIS room, not the whole station
        let work = self.cfg.workdir.clone();
        let new_work = fs::symlink_metadata(&work).is_err();
        if check_workdir(&work, &self.dirs, key_file.as_deref()).is_err() {
            return Ok(Outcome::FolderRefused);
        }
        if new_work {
            self.note_made(&work);
        }
        let dir = self.room_dir(room);
        let around = work.join("rooms");
        let new: Vec<&Path> = [around.as_path(), dir.as_path()]
            .into_iter()
            .filter(|d| fs::symlink_metadata(d).is_err())
            .collect();
        fs::create_dir_all(&dir)
            .map_err(|e| format!("cannot create the room folder: {}", e.kind()))?;
        for d in new {
            self.note_made(d);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
        }
        let mut s = self.sessions.get(room);
        if s.session.is_some()
            && s.wakes >= self.cfg.session_max_wakes
            && let Some(ns) = self.rotate(room, &s, &dir)
        {
            s = ns;
            self.sessions.put(room, s.clone());
            self.save_sessions();
        }
        let note = s.note.clone().filter(|n| claude::plain_note(n));
        let prompt = claude::wake_prompt(room, entries, note.as_deref());
        let mut resume = s.session.clone();
        let mut fresh_fallback_used = false;
        loop {
            // the handover, a second try and the fresh run after a lost session count like any other run
            let now = (self.deps.now)();
            if let Some(h) = self.agent_hold(now).or_else(|| self.account_hold(now)) {
                return Ok(Outcome::Held(h));
            }
            let ran = self.run_once(room, &dir, &prompt, resume.as_deref())?;
            if ran.usage_error {
                return Ok(Outcome::TooOld);
            }
            match (&ran.ended, &ran.verdict) {
                (Ended::Stopped, _) => return Ok(Outcome::Stopped),
                (Ended::TimedOut, _) => return Ok(Outcome::Timeout),
                (Ended::CouldNotStart(_), _) => return Ok(Outcome::NotStarted),
                (_, Some(v)) if v.login_problem => return Ok(Outcome::Login),
                (_, Some(v)) if v.session_missing && resume.is_some() && !fresh_fallback_used => {
                    // the session is gone (cleaned up, other machine): a fresh run is the fallback, and its session replaces the lost one
                    fresh_fallback_used = true;
                    resume = None;
                    // forgotten right away, so a wake that has to wait does not ask for it again
                    let mut lost = self.sessions.get(room);
                    (lost.session, lost.wakes) = (None, 0);
                    self.sessions.put(room, lost);
                    self.save_sessions();
                    continue;
                }
                (Ended::Exited(Some(0)), Some(v)) if !v.is_error => {
                    let continued = resume.is_some();
                    self.sessions.put(
                        room,
                        RoomSession {
                            session: v.session_id.clone().or(resume.clone()),
                            wakes: if continued {
                                s.wakes.saturating_add(1)
                            } else {
                                1
                            },
                            started: if continued {
                                s.started
                            } else {
                                (self.deps.now)()
                            },
                            note: if continued { s.note.clone() } else { None },
                            used: Some((self.deps.now)()),
                        },
                    );
                    self.save_sessions();
                    return Ok(Outcome::Ok);
                }
                // a run that already did something (it may have posted) is not repeated; one that never got going is, once
                (Ended::Exited(Some(c)), v)
                    if *c != 0
                        && v.as_ref().and_then(|v| v.turns).unwrap_or(0) == 0
                        && !entries.iter().any(|e| self.state.tried.contains(e)) =>
                {
                    // written down: when the second try has to wait for a limit, it is still the second
                    remember_in(&mut self.state.tried, entries);
                    self.save_state();
                    continue;
                }
                _ => return Ok(Outcome::Failed),
            }
        }
    }

    fn post_failure(&mut self, room: &str, why: &str) {
        let body = format!(
            "Station note: I could not finish the run for the message(s) addressed to me here ({why}). Nothing was done. Mention me again to try again."
        );
        let _ = self.call("post", json!({ "room_id": room, "body": body }));
    }

    /// One look at the inbox and the wakes it calls for.
    pub fn cycle(&mut self) -> Report {
        let mut rep = self.cycle_inner();
        rep.notes.append(&mut self.notes);
        rep
    }

    fn cycle_inner(&mut self) -> Report {
        let mut rep = Report::default();
        self.tidy_sessions();
        if self.paths.paused.exists() {
            rep.waiting = Some("paused (`stonewave agent station resume` ends the pause)".into());
            return rep;
        }
        if !self.rooms_resolved {
            match self.resolve_rooms() {
                Ok(()) => rep.notes.append(&mut self.notes),
                Err(RoomsErr::Fatal(m)) => {
                    rep.fatal = Some(m);
                    return rep;
                }
                Err(RoomsErr::Wait(m, secs)) => {
                    rep.waiting = Some(m);
                    rep.backoff = true;
                    rep.wait_secs = secs;
                    return rep;
                }
            }
        }
        if !self.sessions.rooms.is_empty()
            && (self.deps.now)().saturating_sub(self.rooms_listed) >= ROOMS_AGAIN
        {
            // if Wave cannot be asked now, the next look tries again; the inbox below says what is wrong
            let _ = self.refresh_rooms();
            rep.notes.append(&mut self.notes);
        }
        if self.state.next_seq.is_none()
            && let Some(connected) = self.connected_at()
        {
            self.catch_up(connected, &mut rep);
            return rep;
        }
        let mut pages = 0;
        loop {
            let baseline = self.state.next_seq.is_none();
            let since = self.state.next_seq.unwrap_or(0);
            let Some((items, next)) = self.inbox_page(since, &mut rep) else {
                return rep;
            };
            let full = (items.len() as u64) >= PAGE;
            if baseline {
                // a first start that does not know when the agent was connected: what is old stays old; nothing is woken for it
                self.state.next_seq = Some(next);
                self.save_state();
                pages += 1;
                if !full || pages >= MAX_BASELINE_PAGES {
                    return rep;
                }
                continue;
            }
            let cursor = self.wake_for(&items, since, next, &mut rep);
            self.state.next_seq = Some(cursor);
            self.save_state();
            pages += 1;
            if rep.waiting.is_some() || rep.fatal.is_some() || !full || pages >= MAX_PAGES {
                return rep;
            }
        }
    }

    /// Notes in the report why Wave could not be used.
    fn wave_trouble(e: WaveErr, rep: &mut Report) {
        match e {
            WaveErr::Key(m) => rep.fatal = Some(m),
            WaveErr::Later(m, secs) => {
                rep.waiting = Some(m);
                rep.backoff = true;
                rep.wait_secs = secs;
            }
            WaveErr::Other(m) => {
                rep.waiting = Some(m);
                rep.backoff = true;
            }
        }
    }

    /// One page of the inbox after `since`, with the number to go on from. `None`: said in the report.
    fn inbox_page(&mut self, since: u64, rep: &mut Report) -> Option<(Vec<Value>, u64)> {
        match self.call("inbox", json!({ "since_seq": since, "limit": PAGE })) {
            Ok(d) => {
                let items = d["items"].as_array().cloned().unwrap_or_default();
                let next = d["next_seq"].as_u64().unwrap_or(since).max(since);
                Some((items, next))
            }
            Err(e) => {
                Self::wave_trouble(e, rep);
                None
            }
        }
    }

    /// A person's mention in a room the agent may only read wakes nobody, since no answer could be posted there. It is counted for
    /// `station status` (once per entry). True when `it` is such a mention.
    fn note_read_only(&mut self, it: &Value) -> bool {
        let its_room: BTreeSet<String> = it["room_id"]
            .as_str()
            .map(str::to_owned)
            .into_iter()
            .collect();
        let Verdict2::Wake { room, entry } = classify(it, &its_room) else {
            return false;
        };
        if self.writable.contains(&room) {
            return false;
        }
        let now = (self.deps.now)();
        let done = self.state.done.contains(&entry);
        let seen = &mut self.state.unanswered;
        seen.retain(|(_, t)| now.saturating_sub(*t) < 86_400);
        if !done && !seen.iter().any(|(id, _)| *id == entry) {
            seen.push((entry, now));
            if seen.len() > DONE_KEEP {
                seen.remove(0);
            }
        }
        true
    }

    /// Wakes the rooms these entries call for, one wake per room, and says where to go on from: `next`, or a place before the first entry
    /// that is still to be answered.
    fn wake_for(&mut self, items: &[Value], since: u64, next: u64, rep: &mut Report) -> u64 {
        // a person wrote something not yet answered: see which rooms the agent may write in right now
        let someone_waits = items.iter().any(|it| {
            let room: BTreeSet<String> = it["room_id"].as_str().map(str::to_owned).into_iter().collect();
            matches!(classify(it, &room), Verdict2::Wake { entry, .. } if !self.state.done.contains(&entry))
        });
        if someone_waits {
            let asked = self.refresh_rooms();
            rep.notes.append(&mut self.notes);
            if let Err(e) = asked {
                Self::wave_trouble(e, rep);
                return since;
            }
        }
        // who is woken, room by room in the order of the first entry
        let mut order: Vec<String> = Vec::new();
        let mut by_room: BTreeMap<String, (Vec<String>, u64)> = BTreeMap::new();
        for it in items {
            match classify(it, &self.room_ids) {
                Verdict2::Skip(why) => rep.skipped.push(if self.note_read_only(it) {
                    "a room the agent may not write in"
                } else {
                    why
                }),
                Verdict2::Wake { room, entry } => {
                    if self.state.done.contains(&entry) {
                        continue;
                    }
                    // without a number the page is asked for again as a whole
                    let seq = it["seq"].as_u64().unwrap_or(since + 1);
                    let e = by_room.entry(room.clone()).or_insert_with(|| {
                        order.push(room.clone());
                        (Vec::new(), seq)
                    });
                    e.0.push(entry);
                }
            }
        }
        let mut cursor = next;
        for room in order {
            // in front of the first entry of this room and of every room that is still to come
            let held = by_room
                .values()
                .map(|(_, seq)| *seq)
                .min()
                .unwrap_or_default()
                .saturating_sub(1)
                .max(since);
            let (entries, _) = by_room.remove(&room).unwrap_or_default();
            if self.deps.stop.load(Ordering::SeqCst) {
                rep.waiting = Some("stopping".into());
                cursor = held;
                break;
            }
            if let Some(h) = self.agent_hold((self.deps.now)()) {
                rep.held(h);
                cursor = held;
                break;
            }
            if let Err(h) = self.take_account() {
                rep.held(h);
                cursor = held;
                break;
            }
            let woken = self.wake_room(&room, &entries);
            self.account_lock = None;
            match woken {
                Ok(Outcome::Held(h)) => {
                    rep.held(h);
                    cursor = held;
                    break;
                }
                Ok(Outcome::Login) => {
                    rep.fatal = Some("Claude Code is not logged in for this user (or its login ran out); log in once with `claude auth login`".into());
                    cursor = held;
                    break;
                }
                Ok(Outcome::TooOld) => {
                    rep.fatal = Some(format!(
                        "this Claude Code does not know a flag the station needs; the station needs Claude Code {}.{}.{} or newer",
                        claude::MIN_VERSION.0,
                        claude::MIN_VERSION.1,
                        claude::MIN_VERSION.2
                    ));
                    cursor = held;
                    break;
                }
                Ok(Outcome::Stopped) => {
                    rep.waiting = Some("stopping".into());
                    cursor = held;
                    break;
                }
                Ok(o) => {
                    if matches!(
                        o,
                        Outcome::Timeout
                            | Outcome::Failed
                            | Outcome::NotStarted
                            | Outcome::FolderRefused
                    ) {
                        let why = match o {
                            Outcome::Timeout => "time limit",
                            Outcome::NotStarted => "the engine could not be started",
                            Outcome::FolderRefused => {
                                "the working folder is not acceptable: ask whoever set the station up"
                            }
                            _ => "the engine ended with an error",
                        };
                        self.post_failure(&room, why);
                    }
                    self.state.remember(&entries);
                    rep.woke.push((room.clone(), o.word().to_owned()));
                }
                Err(m) => {
                    rep.fatal = Some(m);
                    cursor = held;
                    break;
                }
            }
        }
        cursor
    }

    /// When `agent connect` connected this agent on this computer (none for an agent that only has its key in the environment).
    fn connected_at(&self) -> Option<i64> {
        let st = State::load(&self.dirs.state_file(&self.cfg.agent)).ok()?;
        super::timefmt::parse_iso(&st.created)
    }

    /// The very first start: what was written to the agent since it was connected, and not marked as handled, is answered now; the newest
    /// [`CATCH_UP_MAX`] of it, in one wake per room. What is older than the connection stays unanswered. If Wave cannot be asked, nothing is
    /// noted and the next look does this again.
    fn catch_up(&mut self, connected: i64, rep: &mut Report) {
        // Wave's own bookmark for this agent: what stands before it has been marked as handled
        let start = match self.call("new_since", json!({})) {
            Ok(d) => d["since_seq"]
                .as_u64()
                .or_else(|| d["since_seq"].as_str().and_then(|s| s.parse().ok()))
                .unwrap_or(0),
            Err(WaveErr::Other(_)) => 0,
            Err(e) => return Self::wave_trouble(e, rep),
        };
        let mut open: VecDeque<Value> = VecDeque::new();
        let (mut since, mut pages) = (start, 0);
        let (mut more, mut undated) = (0usize, 0usize);
        loop {
            let Some((items, next)) = self.inbox_page(since, rep) else {
                return;
            };
            let full = (items.len() as u64) >= PAGE;
            for it in items {
                let at = it[WRITTEN_AT].as_str().and_then(super::timefmt::parse_iso);
                if !matches!(classify(&it, &self.room_ids), Verdict2::Wake { .. }) {
                    if at.is_some_and(|t| t >= connected) {
                        self.note_read_only(&it);
                    }
                    continue;
                }
                match at {
                    Some(t) if t >= connected => {
                        open.push_back(it);
                        if open.len() > CATCH_UP_MAX {
                            open.pop_front();
                            more += 1;
                        }
                    }
                    Some(_) => {}
                    None => undated += 1,
                }
            }
            pages += 1;
            let done = !full || next == since || pages >= CATCH_UP_PAGES;
            since = next;
            if done {
                break;
            }
        }
        if !open.is_empty() {
            rep.notes.push(format!(
                "first start: answering {} mention(s) written since this agent was connected",
                open.len()
            ));
        }
        if more > 0 {
            rep.notes.push(format!(
                "first start: {more} older mention(s) are not answered (at most {CATCH_UP_MAX} are); mention the agent again"
            ));
        }
        if undated > 0 {
            rep.notes.push(format!(
                "first start: {undated} mention(s) do not say when they were written and are not answered; mention the agent again"
            ));
        }
        let open: Vec<Value> = open.into();
        // a mention that has to wait is asked for again from right before it, never from further back: what is older stays unanswered
        let floor = open
            .first()
            .and_then(|it| it["seq"].as_u64())
            .map_or(start, |seq| seq.saturating_sub(1).max(start));
        let cursor = self.wake_for(&open, floor, since, rep);
        self.state.next_seq = Some(cursor);
        self.save_state();
    }

    /// Whether a wake can be planned at all (Claude Code is found, the settings are valid): what `--dry-run` shows before it says anything else.
    pub fn can_plan(&self) -> bool {
        self.plan("x", None, &self.room_dir("ROOM-ID")).is_ok()
    }

    /// What `--dry-run` shows: the exact command of a wake and everything around it, without starting anything or asking Wave.
    pub fn dry_run_text(&self) -> String {
        let mut o = String::new();
        let fake_room = "ROOM-ID";
        let prompt = claude::wake_prompt(fake_room, &["ENTRY-ID".to_owned()], None);
        o.push_str(&format!(
            "agent        {}\nWave (MCP)   {}\n",
            self.cfg.agent, self.cfg.mcp_url
        ));
        o.push_str(&format!(
            "key          {}\n",
            match &self.cfg.key {
                KeySource::File(p) => format!(
                    "file {} (read when the station starts, never written anywhere else)",
                    super::dirs::text(p)
                ),
                KeySource::Env(n) =>
                    format!("environment variable {n} of this process (never written to a disk)"),
            }
        ));
        o.push_str(&format!(
            "work folder  {} (one folder per room inside)\n",
            super::dirs::text(&self.cfg.workdir)
        ));
        o.push_str(&format!(
            "rooms        {}\n",
            if self.cfg.rooms.is_empty() {
                "every room the agent may write in, also ones it is added to later".to_owned()
            } else {
                self.cfg.rooms.join(", ")
            }
        ));
        o.push_str(
            "wakes by     people of the company only (never agents, never text from outside)\n",
        );
        o.push_str(&format!(
            "limits       {} min per wake, {} turns, {} per wake, {} wakes per hour, {} per day, one at a time; a room's session ends after {} wakes\n             per Claude account, all agents on this computer: {} wakes per hour; one wake at a time on this computer\n",
            self.cfg.timeout.as_secs() / 60,
            self.cfg.settings.max_turns,
            self.cfg
                .settings
                .budget_usd
                .map_or("no cost cap".to_owned(), |b| format!(
                    "{b:.2} USD (an estimate)"
                )),
            self.cfg.per_hour,
            self.cfg.per_day,
            self.cfg.session_max_wakes,
            self.cfg.account_per_hour
        ));
        match self.plan(
            &prompt,
            Some("SESSION-ID-OF-THIS-ROOM"),
            &self.room_dir(fake_room),
        ) {
            Ok(r) => {
                o.push_str(&format!(
                    "\nthe command of a wake that continues the room's session:\n  {}\n",
                    shell_words(&r.program, &r.args)
                ));
                let names: Vec<&str> = r.env.iter().map(|(k, _)| k.as_str()).collect();
                o.push_str(&format!(
                    "environment it gets (names only, nothing else of yours): {}\n",
                    names.join(", ")
                ));
                o.push_str(&format!("runs in: {}\n", super::dirs::text(&r.cwd)));
            }
            Err(e) => o.push_str(&format!("\ncannot plan a wake: {e}\n")),
        }
        o.push_str("\nno command tools (--restricted, only file tools, Bash and web denied), one MCP server (wave), nothing is started by --dry-run\n");
        o
    }
}

/// A command for people to read (not to paste into a shell): each argument quoted when it has spaces.
fn shell_words(program: &Path, args: &[String]) -> String {
    let q = |s: &str| {
        if s.is_empty() || s.contains([' ', '"', '\'', '$']) {
            format!("\"{}\"", s.replace('"', "\\\""))
        } else {
            s.to_owned()
        }
    };
    std::iter::once(q(&super::dirs::text(program)))
        .chain(args.iter().map(|a| q(a)))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Sets the paths and the MCP file up and checks the folder. Called before the first cycle.
pub fn prepare(st: &mut Station<'_>) -> Result<Vec<String>, String> {
    fs::create_dir_all(&st.dirs.state).map_err(|e| {
        format!(
            "cannot create {}: {}",
            super::dirs::text(&st.dirs.state),
            e.kind()
        )
    })?;
    let key_file = match &st.cfg.key {
        KeySource::File(p) => Some(p.as_path()),
        KeySource::Env(_) => None,
    };
    let new_work = fs::symlink_metadata(&st.cfg.workdir).is_err();
    let warnings = check_workdir(&st.cfg.workdir, &st.dirs, key_file)?;
    if new_work {
        let work = st.cfg.workdir.clone();
        st.note_made(&work);
    }
    st.write_mcp_file()
        .map_err(|e| format!("cannot write the MCP file: {}", e.kind()))?;
    Ok(warnings)
}

#[cfg(test)]
mod tests;
