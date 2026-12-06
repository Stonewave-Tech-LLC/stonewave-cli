//! Agent mode as a script sees it: the real binary and the real `curl`, a made-up Wave on this machine that speaks the MCP endpoint, and a
//! temporary home folder. The key in every test is a test key (`wak_...` made up here); nothing ever leaves this machine.

mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

use serde_json::{Value, json};

const KEY: &str = "wak_00000000-0000-4000-8000-0000000000aa_testKeyOnlyTestKeyOnly";
const PERSON_TOKEN: &str = "person-sign-in-token-must-never-be-used-0123456789";

struct Home(PathBuf);

impl Home {
    fn new() -> Home {
        static N: AtomicU32 = AtomicU32::new(0);
        let p = std::env::temp_dir().join(format!(
            "swagentmode-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&p).unwrap();
        Home(p)
    }

    fn config(&self) -> PathBuf {
        if cfg!(windows) {
            self.0.join("local").join("wave")
        } else {
            self.0.join(".config").join("wave")
        }
    }

    /// The program with this folder as its home, no key in its environment, and the keychain switched off (the tests never touch the real one).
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
            .env_remove("NO_COLOR")
            .env_remove("WAVE_AGENT_KEY");
        c
    }

    fn put_key(&self, agent: &str) {
        std::fs::create_dir_all(self.config()).unwrap();
        std::fs::write(
            self.config().join(format!("{agent}.key")),
            format!("{KEY}\n"),
        )
        .unwrap();
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn have_curl() -> bool {
    Command::new("curl")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// (request line, authorization, body) of what the made-up Wave was asked.
type Logged = Vec<(String, String, String)>;

/// A made-up Wave: answers `count` requests of the MCP endpoint, the tool by its name, and records them.
fn wave(
    count: usize,
    owner: Option<&'static str>,
    status: u16,
) -> (String, std::thread::JoinHandle<Logged>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = format!("http://{}", l.local_addr().unwrap());
    let h = std::thread::spawn(move || {
        let mut log = vec![];
        for _ in 0..count {
            let (s, _) = l.accept().unwrap();
            let mut rd = BufReader::new(s.try_clone().unwrap());
            let mut line = String::new();
            rd.read_line(&mut line).unwrap();
            let (mut auth, mut len) = (String::new(), 0usize);
            loop {
                let mut h = String::new();
                rd.read_line(&mut h).unwrap();
                if h.trim().is_empty() {
                    break;
                }
                let low = h.to_ascii_lowercase();
                if let Some(v) = low.strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap();
                }
                if low.starts_with("authorization:") {
                    auth = h.split_once(':').unwrap().1.trim().to_owned();
                }
            }
            let mut b = vec![0; len];
            rd.read_exact(&mut b).unwrap();
            let body = String::from_utf8(b).unwrap();
            log.push((line.trim().to_owned(), auth, body.clone()));
            let tool = serde_json::from_str::<Value>(&body)
                .ok()
                .and_then(|v| v["params"]["name"].as_str().map(str::to_owned))
                .unwrap_or_default();
            let payload = match tool.as_str() {
                "whoami" => {
                    let mut agent = json!({
                        "id": "00000000-0000-4000-8000-0000000000aa", "key": "agent-demo", "name": "Example Agent",
                        "engine": "external", "unit_id": "u-ops", "status": "active", "purpose": null,
                    });
                    agent["owner_member_id"] = owner.map_or(Value::Null, |o| json!(o));
                    json!({ "kind": "agent",
                        "company": { "id": "c-1", "slug": "acme", "name": "Acme GmbH", "modules": [] },
                        "agent": agent })
                }
                "agents" => json!({ "items": [
                    { "id": "a-1", "name": "Helper Agent", "label": "Helper Agent", "engine": "managed", "status": "active",
                      "purpose": null, "owner": null, "team": { "unit_id": "u-ops", "name": "Ops" },
                      "reachable": true, "last_seen_at": null,
                      "shared_rooms": [ { "id": "r-1", "name": "Ops", "kind": "team" } ] } ] }),
                _ => json!({}),
            };
            let reply = if status == 200 {
                json!({ "jsonrpc": "2.0", "id": 1, "result": { "content": [
                    { "type": "text", "text": payload.to_string() } ] } })
                .to_string()
            } else {
                r#"{"error":{"code":"invalid_token"}}"#.to_owned()
            };
            let mut s = s;
            write!(
                s,
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
                reply.len()
            )
            .unwrap();
        }
        log
    });
    (addr, h)
}

fn json_of(o: &Output) -> Value {
    let out = stdout(o);
    assert!(
        out.ends_with('\n') && !out[..out.len() - 1].contains('\n'),
        "{out:?}"
    );
    assert!(!out.contains('\u{1b}'));
    serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out:?}"))
}

#[test]
fn whoami_with_the_key_in_the_environment_goes_over_mcp_with_that_key_only() {
    if !have_curl() {
        return;
    }
    let home = Home::new();
    let (addr, server) = wave(1, None, 200);
    let mut c = home.command();
    c.env("STONEWAVE_WAVE_URL", common::loopback(&addr))
        .env("WAVE_AGENT_KEY", KEY)
        .args(["whoami", "--json"]);
    let out = c.output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let v = json_of(&out);
    assert_eq!(v["schema"], "stonewave.whoami/2");
    assert_eq!(v["as"], "agent");
    assert_eq!(v["agent"]["name"], "Example Agent");
    assert_eq!(v["company"]["slug"], "acme");
    assert!(!stdout(&out).contains("wak_") && !stderr(&out).contains("wak_"));
    let log = server.join().unwrap();
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].0, "POST /mcp HTTP/1.1");
    assert_eq!(log[0].1, format!("Bearer {KEY}"));
    assert!(!log[0].2.contains(PERSON_TOKEN) && !log[0].1.contains(PERSON_TOKEN));
}

#[test]
fn fleet_with_a_named_agent_reads_its_key_file_and_calls_whoami_then_agents() {
    if !have_curl() {
        return;
    }
    let home = Home::new();
    home.put_key("bot");
    let (addr, server) = wave(2, None, 200);
    let mut c = home.command();
    c.env("STONEWAVE_WAVE_URL", common::loopback(&addr))
        .args(["fleet", "--agent", "bot", "--json"]);
    let out = c.output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let v = json_of(&out);
    assert_eq!(v["schema"], "stonewave.fleet/2");
    assert_eq!(v["agents"][0]["name"], "Helper Agent");
    assert_eq!(v["approvals"]["available"], false);
    let log = server.join().unwrap();
    let tools: Vec<String> = log
        .iter()
        .map(|l| {
            serde_json::from_str::<Value>(&l.2).unwrap()["params"]["name"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_eq!(tools, ["whoami", "agents"]);
    assert!(
        log.iter()
            .all(|l| l.0 == "POST /mcp HTTP/1.1" && l.1 == format!("Bearer {KEY}"))
    );
}

#[test]
fn inside_agent_run_the_program_is_in_agent_mode_on_its_own() {
    if !have_curl() {
        return;
    }
    let home = Home::new();
    home.put_key("bot");
    let (addr, server) = wave(1, None, 200);
    // `agent run` puts the key into the child's environment; the child is this same program, asked who it is
    let mut c = home.command();
    c.env("STONEWAVE_WAVE_URL", common::loopback(&addr)).args([
        "agent",
        "run",
        "--agent",
        "bot",
        "--",
        common::binary_path(),
        "whoami",
        "--json",
    ]);
    let out = c.output().unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{} {}",
        stdout(&out),
        stderr(&out)
    );
    let v = json_of(&out);
    assert_eq!(
        v["schema"], "stonewave.whoami/2",
        "the child runs in agent mode"
    );
    let log = server.join().unwrap();
    assert_eq!(log[0].1, format!("Bearer {KEY}"));
}

#[test]
fn people_only_commands_are_refused_before_anything_happens() {
    let home = Home::new();
    home.put_key("bot");
    let key_file = home.config().join("bot.key");
    for argv in [
        &["login"][..],
        &["logout"],
        &["connect"],
        &["revoke"],
        &["setup"],
        &["update"],
        &["agent", "connect", "--yes"],
        &["agent", "rotate", "--agent", "bot"],
        &["agent", "disconnect", "--yes", "--agent", "bot"],
        &["agent", "run", "--agent", "bot", "--", "echo", "hi"],
        &["agent", "station", "pause"],
    ] {
        // both ways in: the key in the environment, and --agent
        for explicit in [false, true] {
            let mut c = home.command();
            if explicit {
                c.arg("--agent").arg("bot");
            } else {
                c.env("WAVE_AGENT_KEY", KEY);
            }
            c.args(argv);
            let out = c.output().unwrap();
            assert_eq!(
                out.status.code(),
                Some(4),
                "{argv:?} {explicit}: {}",
                stderr(&out)
            );
            assert!(stdout(&out).is_empty());
            assert!(
                stderr(&out).contains("Das darf nur ein Mensch."),
                "{argv:?}: {}",
                stderr(&out)
            );
            assert!(!stderr(&out).contains("wak_"));
        }
    }
    // nothing was removed or written: the key file is still there, and so is only that
    assert_eq!(std::fs::read_to_string(&key_file).unwrap().trim(), KEY);
    assert_eq!(std::fs::read_dir(home.config()).unwrap().count(), 1);

    // as one JSON object, and in English
    let mut c = home.command();
    c.env("WAVE_AGENT_KEY", KEY)
        .args(["--lang", "en", "logout", "--json"]);
    let out = c.output().unwrap();
    assert_eq!(out.status.code(), Some(4));
    let v = json_of(&out);
    assert_eq!(v["schema"], "stonewave.error/1");
    assert_eq!(v["reason"], "human_only");
    assert_eq!(v["action"], "account.logout");
    let mut c = home.command();
    c.env("WAVE_AGENT_KEY", KEY)
        .args(["--lang", "en", "logout"]);
    let out = c.output().unwrap();
    assert!(
        stderr(&out).contains("Only a person may do this."),
        "{}",
        stderr(&out)
    );
}

#[test]
fn what_an_agent_may_do_alone_still_works_in_agent_mode() {
    let home = Home::new();
    for argv in [
        &["actions", "--json"][..],
        &["--plain"],
        &["agent", "status", "--json"],
    ] {
        let mut c = home.command();
        c.env("WAVE_AGENT_KEY", KEY).args(argv);
        let out = c.output().unwrap();
        assert_eq!(out.status.code(), Some(0), "{argv:?}: {}", stderr(&out));
    }
}

#[test]
fn a_personal_agent_is_refused_with_one_sentence() {
    if !have_curl() {
        return;
    }
    let home = Home::new();
    let (addr, server) = wave(1, Some("m-0001"), 200);
    let mut c = home.command();
    c.env("STONEWAVE_WAVE_URL", common::loopback(&addr))
        .env("WAVE_AGENT_KEY", KEY)
        .args(["--lang", "en", "fleet"]);
    let out = c.output().unwrap();
    assert_eq!(out.status.code(), Some(4));
    assert!(stdout(&out).is_empty());
    assert!(
        stderr(&out).contains(
            "Personal agents can use the CLI once Wave limits them to their owner's rights."
        ),
        "{}",
        stderr(&out)
    );
    assert_eq!(server.join().unwrap().len(), 1, "only whoami was asked");
}

#[test]
fn company_show_is_not_available_for_agents_yet() {
    let home = Home::new();
    let mut c = home.command();
    c.env("WAVE_AGENT_KEY", KEY)
        .args(["company", "show", "--json"]);
    let out = c.output().unwrap();
    assert_eq!(out.status.code(), Some(4));
    let v = json_of(&out);
    assert_eq!(v["schema"], "stonewave.company/1");
    assert_eq!(v["applicable"], false);
    assert_eq!(v["reason"], "not_available_for_agents");
}

#[test]
fn a_key_wave_does_not_accept_is_one_sentence_and_exit_1() {
    if !have_curl() {
        return;
    }
    let home = Home::new();
    let (addr, server) = wave(1, None, 401);
    let mut c = home.command();
    c.env("STONEWAVE_WAVE_URL", common::loopback(&addr))
        .env("WAVE_AGENT_KEY", KEY)
        .args(["--lang", "en", "whoami"]);
    let out = c.output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(stdout(&out).is_empty());
    assert!(
        stderr(&out).contains("does not accept the agent's key"),
        "{}",
        stderr(&out)
    );
    assert!(!stderr(&out).contains("wak_") && !stderr(&out).contains("login"));
    server.join().unwrap();
}

#[test]
fn without_a_key_agent_mode_never_offers_a_sign_in() {
    let home = Home::new();
    let mut c = home.command();
    c.args(["--agent", "nobody", "whoami", "--json"]);
    let out = c.output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(stdout(&out).is_empty());
    let e = stderr(&out);
    assert!(
        e.contains("Schlüsseldatei") && !e.contains("login") && !e.contains("anmelden"),
        "{e}"
    );
}
