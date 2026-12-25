//! An agent's key goes to the address recorded when the agent was connected, whatever else the command line or the environment says.
//! The real program, a made-up Wave on this computer at the recorded address, and a second listener beside it that must never be
//! handed a key.

mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const KEY: &str = "wak_0a1b2c3d-0000-4000-8000-000000000001_addressTestKeyOnly";
const AGENT_ID: &str = "0a1b2c3d-0000-4000-8000-000000000001";

/// `--wave` with an address on this computer.
fn wave_flag(url: &str) -> [String; 2] {
    ["--wave".into(), common::loopback(url)]
}

/// A listener on this computer that keeps everything it is sent and gives every request the same answer.
struct Listener {
    url: String,
    seen: Arc<Mutex<Vec<String>>>,
}

impl Listener {
    fn answering(response: String) -> Listener {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(s) = s else { continue };
                let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
                let mut rd = BufReader::new(s.try_clone().unwrap());
                let (mut all, mut len) = (String::new(), 0usize);
                loop {
                    let mut line = String::new();
                    if rd.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                        break;
                    }
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap_or(0);
                    }
                    all.push_str(&line);
                }
                let mut body = vec![0; len];
                let _ = rd.read_exact(&mut body);
                all.push_str(&String::from_utf8_lossy(&body));
                log.lock().unwrap().push(all);
                let mut s = s;
                let _ = s.write_all(response.as_bytes());
            }
        });
        Listener { url, seen }
    }

    fn new() -> Listener {
        Listener::answering(
            "HTTP/1.1 401 Unauthorized\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}".into(),
        )
    }

    fn seen(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }

    fn got_the_key(&self) -> bool {
        self.seen().iter().any(|r| r.contains(KEY))
    }

    /// Nothing that could be a key or a token arrived. (`doctor` looks whether an address answers: a bare connection, no secrets.)
    fn assert_handed_nothing(&self) {
        for r in self.seen() {
            let low = r.to_ascii_lowercase();
            assert!(!r.contains(KEY) && !low.contains("authorization:"), "{r}");
        }
    }
}

/// A computer of its own with one connected agent, `bot`.
struct Home(PathBuf);

impl Home {
    fn connected_to(wave: &str) -> Home {
        static N: AtomicU32 = AtomicU32::new(0);
        let home = Home(std::env::temp_dir().join(format!(
            "swkeyaddr-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        )));
        std::fs::create_dir_all(home.config()).unwrap();
        std::fs::write(home.config().join("bot.key"), format!("{KEY}\n")).unwrap();
        let record = serde_json::json!({
            "version": 1, "agent": "bot", "agent_name": "Example Agent", "agent_id": AGENT_ID,
            "team": "ops", "team_name": "Ops", "company": "acme", "engine": "other",
            "urls": {"wave": wave, "mcp": format!("{wave}/mcp"), "account": common::UNREACHABLE},
            "created": "2026-01-01T00:00:00Z", "key_expires_at": "2099-01-01T00:00:00Z",
            "made": {"key_file": "unused"},
        });
        std::fs::write(home.record(), record.to_string()).unwrap();
        home
    }

    fn config(&self) -> PathBuf {
        if cfg!(windows) {
            self.0.join("local").join("wave")
        } else {
            self.0.join(".config").join("wave")
        }
    }

    fn record(&self) -> PathBuf {
        self.config().join("bot.json")
    }

    /// The program with this folder as its home, no keychain, no key and no proxy in its environment, and no address of Wave said.
    fn command(&self) -> Command {
        let mut c = common::stonewave();
        c.env("HOME", &self.0)
            .env("USERPROFILE", &self.0)
            .env("APPDATA", self.0.join("roaming"))
            .env("LOCALAPPDATA", self.0.join("local"))
            .env("STONEWAVE_KEYCHAIN", "off")
            .env("STONEWAVE_NO_ANIM", "1")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("XDG_STATE_HOME")
            .env_remove("CODEX_HOME")
            .env_remove("WAVE_AGENT_KEY")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for name in [
            "http_proxy",
            "https_proxy",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "all_proxy",
            "NO_PROXY",
            "no_proxy",
        ] {
            c.env_remove(name);
        }
        common::wave_not_said(&mut c);
        c
    }

    /// Every command that talks to Wave with an agent's key, or could: as a person and in agent mode, by name, by variable and with
    /// the key already in the environment. `extra` goes on every command line, `env` into every environment.
    fn run_everything(&self, extra: &[String], env: &[(&str, &str)]) {
        let work = self.0.join("work").to_string_lossy().into_owned();
        let station = |key: &[&str], last: &str| {
            let mut v = vec![
                "agent",
                "station",
                "run",
                "--agent",
                "bot",
                "--workdir",
                &work,
                "--rooms",
                "x",
            ];
            v.extend_from_slice(&["--claude", common::binary_path(), last]);
            v.extend_from_slice(key);
            v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>()
        };
        let words = |s: &str| s.split(' ').map(str::to_owned).collect::<Vec<_>>();
        let mut lines: Vec<(Vec<String>, bool)> = [
            "whoami --agent bot",
            "fleet --agent bot --json",
            "company show --agent bot",
            "whoami --key-env BOT_KEY",
            "fleet --key-env BOT_KEY",
            "agent status --agent bot",
            "agent status --agent bot --json",
            "agent status --json",
            "agent inbox --agent bot",
            "agent call --agent bot",
            "doctor",
            "doctor --json",
            "agent rotate --agent bot",
            "agent disconnect --agent bot --yes",
        ]
        .iter()
        .map(|l| (words(l), false))
        .collect();
        lines.push((station(&[], "--once"), false));
        lines.push((station(&[], "--dry-run"), false));
        lines.push((station(&["--key-env", "BOT_KEY"], "--once"), false));
        // here the key is in the environment already, as inside `agent run`
        for l in [
            "whoami",
            "fleet",
            "company show",
            "agent status --agent bot",
            "agent inbox --agent bot",
        ] {
            lines.push((words(l), true));
        }
        for (line, ambient) in lines {
            let mut c = self.command();
            c.args(&line).args(extra).env("BOT_KEY", KEY);
            if ambient {
                c.env("WAVE_AGENT_KEY", KEY);
            }
            for (k, v) in env {
                c.env(k, v);
            }
            finish(c, &line);
        }
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Runs `c` to its end; a command that waits on is stopped (only this child).
fn finish(mut c: Command, line: &[String]) -> (Option<i32>, String) {
    let mut child = c.spawn().unwrap();
    let until = Instant::now() + Duration::from_secs(60);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() > until {
            let _ = child.kill();
            panic!("{line:?} did not end");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let out = child.wait_with_output().unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!text.contains(KEY), "{line:?}: {text}");
    (out.status.code(), text)
}

fn have_curl() -> bool {
    Command::new("curl")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[test]
fn another_address_on_the_command_line_or_in_the_environment_is_handed_nothing() {
    if !have_curl() {
        return;
    }
    let (wave, other) = (Listener::new(), Listener::new());
    let home = Home::connected_to(&wave.url);
    let flag = wave_flag(&other.url);
    home.run_everything(&flag, &[]);
    home.run_everything(
        &[],
        &[("STONEWAVE_WAVE_URL", &common::loopback(&other.url))],
    );
    // the flag naming the recorded address does not make up for a variable that names another one
    let recorded = wave_flag(&wave.url);
    home.run_everything(
        &recorded,
        &[("STONEWAVE_WAVE_URL", &common::loopback(&other.url))],
    );
    other.assert_handed_nothing();
    assert!(home.record().exists(), "nothing was disconnected");

    // and the sentence says why
    let mut c = home.command();
    c.args(["agent", "status", "--agent", "bot", "--lang", "en"])
        .args(wave_flag(&other.url));
    let (code, text) = finish(c, &[]);
    assert_eq!(code, Some(0), "{text}");
    assert!(text.contains("nothing was sent"), "{text}");
    other.assert_handed_nothing();
}

#[test]
fn the_recorded_address_is_reached_and_a_proxy_in_the_environment_is_not_handed_the_key() {
    if !have_curl() {
        return;
    }
    let (wave, proxy) = (Listener::new(), Listener::new());
    let home = Home::connected_to(&wave.url);
    let names = [
        "http_proxy",
        "https_proxy",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "all_proxy",
    ];
    let env: Vec<(&str, &str)> = names.iter().map(|n| (*n, proxy.url.as_str())).collect();
    home.run_everything(&[], &env);
    assert!(wave.got_the_key(), "{:?}", wave.seen());
    proxy.assert_handed_nothing();

    // an https address may go through a proxy, which then only carries the closed connection
    let home = Home::connected_to("https://wave.test");
    home.run_everything(&[], &env);
    proxy.assert_handed_nothing();
}

#[test]
fn a_redirect_takes_the_key_nowhere_else() {
    if !have_curl() {
        return;
    }
    let other = Listener::new();
    let wave = Listener::answering(format!(
        "HTTP/1.1 307 Temporary Redirect\r\nLocation: {}/mcp\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        other.url
    ));
    let home = Home::connected_to(&wave.url);
    home.run_everything(&[], &[]);
    assert!(wave.got_the_key());
    other.assert_handed_nothing();
}

#[test]
fn a_connection_without_a_recorded_address_sends_nothing() {
    if !have_curl() {
        return;
    }
    let other = Listener::new();
    let home = Home::connected_to(&other.url);
    let record = std::fs::read_to_string(home.record()).unwrap();
    let mut v: serde_json::Value = serde_json::from_str(&record).unwrap();
    v["urls"] = serde_json::json!({"account": common::UNREACHABLE});
    std::fs::write(home.record(), v.to_string()).unwrap();
    let flag = wave_flag(&other.url);
    home.run_everything(&flag, &[]);
    home.run_everything(
        &[],
        &[("STONEWAVE_WAVE_URL", &common::loopback(&other.url))],
    );
    std::fs::remove_file(home.record()).unwrap();
    // without any record the key file is still a stored key, also when it comes in a variable
    home.run_everything(&flag, &[]);
    other.assert_handed_nothing();
}
