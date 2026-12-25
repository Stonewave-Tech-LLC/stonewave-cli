//! The Claude account the runs of a station use, and the limits that all agents of one account on this computer share: at most one run at a
//! time and so many per hour.
//!
//! Which account it is comes from `claude auth status`, asked with the same program and the same environment as a wake. The email address and the
//! name of the organisation are only for the person's own screen: they are never written into a file and never sent to Wave. What is written
//! down is a short hash ([`ClaudeAccount::key`]), in the names of two files in the state folder:
//!
//! - `_account-<key>.ledger`: the times of the runs of the last hour, nothing else.
//! - `_account-<key>.lock`: locked at the system while a run is going, so it is free again however the station ends.
//!
//! An agent's short name starts with a letter or a digit, so these names can never be taken for an agent's files.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::key::{atomic_write, scrub};
use super::spawn::{Ended, RunReq, Spawn};
use crate::lang::Lang;

/// The key of every run whose account cannot be told: they all share one limit.
pub const UNKNOWN: &str = "unknown";

pub const HOUR: u64 = 3600;
pub const DAY: u64 = 86_400;

const STATUS_TIMEOUT: Duration = Duration::from_secs(30);

/// What `claude auth status` said.
#[derive(Clone, PartialEq, Eq)]
pub struct ClaudeAccount {
    pub logged_in: bool,
    method: Option<String>,
    subscription: Option<String>,
    email: Option<String>,
    org_id: Option<String>,
    org_name: Option<String>,
}

/// Never the email address or the organisation.
impl fmt::Debug for ClaudeAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClaudeAccount")
            .field("logged_in", &self.logged_in)
            .field("key", &self.key())
            .finish()
    }
}

impl ClaudeAccount {
    /// The JSON of `claude auth status`. `None` when it is not that.
    pub fn parse(stdout: &str) -> Option<ClaudeAccount> {
        let v: Value = serde_json::from_str(stdout.trim()).ok().or_else(|| {
            // a warning line around the object
            let (from, to) = (stdout.find('{')?, stdout.rfind('}')?);
            serde_json::from_str(stdout.get(from..=to)?).ok()
        })?;
        let logged_in = v.get("loggedIn")?.as_bool()?;
        let text = |k: &str| {
            v.get(k)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        Some(ClaudeAccount {
            logged_in,
            method: text("authMethod"),
            subscription: text("subscriptionType"),
            email: text("email"),
            org_id: text("orgId"),
            org_name: text("orgName"),
        })
    }

    /// A short, stable hash of organisation and email address; [`UNKNOWN`] when nobody is logged in or neither is said.
    pub fn key(&self) -> String {
        if !self.logged_in || (self.org_id.is_none() && self.email.is_none()) {
            return UNKNOWN.to_owned();
        }
        let sum = Sha256::digest(format!(
            "stonewave-station-account\n{}\n{}",
            self.org_id.as_deref().unwrap_or(""),
            self.email.as_deref().unwrap_or("").to_lowercase()
        ));
        sum.iter().take(8).map(|b| format!("{b:02x}")).collect()
    }
}

/// Asks `claude auth status`. `None` when it cannot be asked or the answer is not understood.
pub fn read(
    spawn: &dyn Spawn,
    program: PathBuf,
    env: Vec<(String, String)>,
    cwd: PathBuf,
    stop: &AtomicBool,
) -> Option<ClaudeAccount> {
    let out = spawn.run(
        &RunReq {
            program,
            args: vec!["auth".into(), "status".into()],
            env,
            cwd,
            timeout: STATUS_TIMEOUT,
            grace: Duration::from_secs(2),
            pid_file: None,
        },
        stop,
    );
    // not logged in is said with exit code 1, so the code is not looked at
    match out.ended {
        Ended::Exited(_) => ClaudeAccount::parse(&out.stdout),
        _ => None,
    }
}

/// The line that says which account the runs use. With `name` false the email address and the organisation are left out (for output that may
/// end in a log file).
pub fn runs_on(account: Option<&ClaudeAccount>, name: bool, lang: Lang) -> String {
    let head = lang.pick("läuft über", "runs on");
    let Some(a) = account else {
        return format!(
            "{head}: {}",
            lang.pick(
                "unbekannt (`claude auth status` ließ sich nicht lesen; alle solchen Agenten auf diesem Rechner teilen sich eine Grenze)",
                "unknown (`claude auth status` could not be read; all such agents on this computer share one limit)"
            )
        );
    };
    if !a.logged_in {
        return format!(
            "{head}: {}",
            lang.pick(
                "nichts, Claude Code ist nicht angemeldet (`claude auth login`)",
                "nothing, Claude Code is not logged in (`claude auth login`)"
            )
        );
    }
    let clean = |s: &str| scrub(&crate::connect::tame(s, 80));
    let who = if name {
        a.email
            .as_deref()
            .or(a.org_name.as_deref())
            .map_or_else(|| lang.pick("unbekannt", "unknown").to_owned(), clean)
    } else {
        lang.pick(
            "(Name: `stonewave agent station status`)",
            "(name: `stonewave agent station status`)",
        )
        .to_owned()
    };
    let subscription = a.subscription.is_some() || a.method.as_deref() == Some("claude.ai");
    let what = if subscription {
        lang.pick("Claude-Abo", "Claude subscription").to_owned()
    } else {
        let how = a.method.as_deref().map_or_else(|| "?".to_owned(), clean);
        lang.pick(
            format!("Claude-Code-Anmeldung ({how})"),
            format!("Claude Code login ({how})"),
        )
    };
    format!("{head}: {what} {who}")
}

// ------------------------------------------------------------------ the limits

/// Runs of `runs` that are younger than `window` seconds.
pub fn used(runs: &[u64], now: u64, window: u64) -> u32 {
    runs.iter()
        .filter(|t| now.saturating_sub(**t) < window)
        .count() as u32
}

/// In how many seconds one more run fits under `cap` runs per `window`; `None`: it fits now.
pub fn free_in(runs: &[u64], now: u64, window: u64, cap: u32) -> Option<u64> {
    let mut young: Vec<u64> = runs
        .iter()
        .copied()
        .filter(|t| now.saturating_sub(*t) < window)
        .collect();
    let cap = cap.max(1) as usize;
    if young.len() < cap {
        return None;
    }
    young.sort_unstable();
    let first_to_leave = young[young.len() - cap];
    Some(first_to_leave.saturating_add(window).saturating_sub(now))
}

/// "about 12 min", "about 3 h 5 min": rounded up to whole minutes.
pub fn about(secs: u64, lang: Lang) -> String {
    let min = secs.div_ceil(60).max(1);
    let text = if min < 90 {
        format!("{min} min")
    } else if min.is_multiple_of(60) {
        format!("{} h", min / 60)
    } else {
        format!("{} h {} min", min / 60, min % 60)
    };
    lang.pick(format!("etwa {text}"), format!("about {text}"))
}

pub fn ledger_path(state: &Path, key: &str) -> PathBuf {
    state.join(format!("_account-{key}.ledger"))
}

pub fn lock_path(state: &Path, key: &str) -> PathBuf {
    state.join(format!("_account-{key}.lock"))
}

/// The run times of an account. A missing or unreadable file holds none.
pub fn load_runs(state: &Path, key: &str) -> Vec<u64> {
    fs::read_to_string(ledger_path(state, key))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.get("runs").and_then(Value::as_array).cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(Value::as_u64)
        .collect()
}

/// Adds a run at `now` and drops what is older than an hour. Only for the holder of the account's lock.
pub fn add_run(state: &Path, key: &str, now: u64) -> std::io::Result<()> {
    let mut runs = load_runs(state, key);
    runs.retain(|t| now.saturating_sub(*t) < HOUR);
    runs.push(now);
    atomic_write(
        &ledger_path(state, key),
        json!({ "runs": runs }).to_string().as_bytes(),
        0o600,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATUS: &str = r#"{
  "loggedIn": true,
  "authMethod": "claude.ai",
  "email": "pat@example.com",
  "orgId": "00000000-0000-4000-8000-000000000009",
  "orgName": "Example Co",
  "subscriptionType": "max",
  "configDirectory": "/home/demo/.claude"
}"#;

    #[test]
    fn the_account_is_read_and_its_key_says_nothing_about_it() {
        let a = ClaudeAccount::parse(STATUS).unwrap();
        let key = a.key();
        assert_eq!(key.len(), 16);
        assert!(key.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(key, ClaudeAccount::parse(STATUS).unwrap().key(), "stable");
        let other = STATUS.replace("pat@example.com", "kim@example.com");
        assert_ne!(key, ClaudeAccount::parse(&other).unwrap().key());
        assert_eq!(
            key,
            ClaudeAccount::parse(&STATUS.replace("pat@", "Pat@"))
                .unwrap()
                .key()
        );
        assert!(!format!("{a:?}").contains("pat@"), "{a:?}");
        assert!(ClaudeAccount::parse(&format!("a warning\n{STATUS}\n")).is_some());
        assert!(ClaudeAccount::parse("not json").is_none());
        assert!(ClaudeAccount::parse("{}").is_none());
        let out = ClaudeAccount::parse(r#"{"loggedIn":false,"authMethod":"none"}"#).unwrap();
        assert_eq!(out.key(), UNKNOWN);
        let by_key = ClaudeAccount::parse(r#"{"loggedIn":true,"authMethod":"api_key"}"#).unwrap();
        assert_eq!(by_key.key(), UNKNOWN);
    }

    #[test]
    fn what_it_says_about_the_account() {
        let a = ClaudeAccount::parse(STATUS).unwrap();
        assert_eq!(
            runs_on(Some(&a), true, Lang::En),
            "runs on: Claude subscription pat@example.com"
        );
        assert_eq!(
            runs_on(Some(&a), true, Lang::De),
            "läuft über: Claude-Abo pat@example.com"
        );
        let hidden = runs_on(Some(&a), false, Lang::En);
        assert!(
            !hidden.contains("pat@") && !hidden.contains("Example Co"),
            "{hidden}"
        );
        let org = ClaudeAccount::parse(&STATUS.replace("pat@example.com", "")).unwrap();
        assert_eq!(
            runs_on(Some(&org), true, Lang::En),
            "runs on: Claude subscription Example Co"
        );
        let bare =
            ClaudeAccount::parse(r#"{"loggedIn":true,"authMethod":"claude.ai","email":null}"#)
                .unwrap();
        assert_eq!(
            runs_on(Some(&bare), true, Lang::En),
            "runs on: Claude subscription unknown"
        );
        let by_key = ClaudeAccount::parse(r#"{"loggedIn":true,"authMethod":"api_key"}"#).unwrap();
        assert_eq!(
            runs_on(Some(&by_key), true, Lang::En),
            "runs on: Claude Code login (api_key) unknown"
        );
        assert!(runs_on(None, true, Lang::En).starts_with("runs on: unknown"));
        let evil = ClaudeAccount::parse(r#"{"loggedIn":true,"email":"a\u001b[2Jb"}"#).unwrap();
        assert!(!runs_on(Some(&evil), true, Lang::En).contains('\u{1b}'));
    }

    #[test]
    fn a_cap_says_when_the_next_run_fits() {
        let runs = [100, 200, 300];
        assert_eq!(used(&runs, 3_650, HOUR), 3);
        assert_eq!(free_in(&runs, 400, HOUR, 4), None);
        assert_eq!(free_in(&runs, 400, HOUR, 3), Some(100 + HOUR - 400));
        assert_eq!(
            free_in(&runs, 400, HOUR, 1),
            Some(300 + HOUR - 400),
            "all but none have to leave"
        );
        assert_eq!(free_in(&runs, 100 + HOUR, HOUR, 3), None);
        assert_eq!(about(1, Lang::En), "about 1 min");
        assert_eq!(about(61, Lang::De), "etwa 2 min");
        assert_eq!(about(3 * HOUR + 5 * 60, Lang::En), "about 3 h 5 min");
        assert_eq!(about(2 * HOUR, Lang::En), "about 2 h");
    }

    #[test]
    fn the_files_of_an_account_can_never_be_an_agents() {
        for path in [
            ledger_path(Path::new("/s"), UNKNOWN),
            lock_path(Path::new("/s"), "0123456789abcdef"),
        ] {
            let name = path.file_name().unwrap().to_str().unwrap();
            assert!(name.starts_with("_account-"), "{name}");
            // whatever a scan takes as the agent's name from a file name, it is never one
            assert!(!crate::connect::is_agent_slug(
                name.split('.').next().unwrap()
            ));
        }
    }
}
