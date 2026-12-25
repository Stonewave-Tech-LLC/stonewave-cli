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

    /// What `agent connect` leaves behind: the key file and the record of where the agent was connected.
    fn connect(&self, agent: &str, wave: &str) {
        self.put_key(agent);
        let id = KEY.split('_').nth(1).unwrap();
        let record = serde_json::json!({
            "version": 1, "agent": agent, "agent_name": "Example Agent", "agent_id": id,
            "team": "ops", "team_name": "Ops", "company": "acme", "engine": "other",
            "urls": {"wave": wave, "mcp": format!("{wave}/mcp"), "account": "http://127.0.0.1:9"},
            "created": "2026-01-01T00:00:00Z", "key_expires_at": "2099-01-01T00:00:00Z",
            "made": {"key_file": "unused"},
        });
        std::fs::write(
            self.config().join(format!("{agent}.json")),
            record.to_string(),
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

/// What the made-up Wave says beyond `whoami` and `agents`; a tool left out is one Wave does not offer ("unknown tool").
#[derive(Clone, Default)]
struct Offers {
    company: Option<Value>,
    units: Option<Value>,
    approvals: Option<Value>,
    /// `company` answers a tool error with this code.
    company_error: Option<&'static str>,
}

fn wave(
    count: usize,
    owner: Option<&'static str>,
    status: u16,
) -> (String, std::thread::JoinHandle<Logged>) {
    wave_offering(count, owner, status, Offers::default())
}

/// A made-up Wave: answers `count` requests of the MCP endpoint, the tool by its name, and records them.
fn wave_offering(
    count: usize,
    owner: Option<&'static str>,
    status: u16,
    offers: Offers,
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
            let unknown = json!({ "jsonrpc": "2.0", "id": 1, "error": { "code": -32602, "message": format!("unknown tool {tool}") } }).to_string();
            let offered = match tool.as_str() {
                "company" => offers.company.is_some() || offers.company_error.is_some(),
                "units" => offers.units.is_some(),
                "approvals" => offers.approvals.is_some(),
                _ => true,
            };
            let payload = match tool.as_str() {
                "company" if offers.company_error.is_some() => {
                    json!({ "error": { "code": offers.company_error.unwrap() } })
                }
                "company" => offers.company.clone().unwrap_or(json!({})),
                "units" => offers.units.clone().unwrap_or(json!({})),
                "approvals" => offers.approvals.clone().unwrap_or(json!({})),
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
            let reply = if status == 200 && !offered {
                unknown
            } else if status == 200 {
                let is_error = tool == "company" && offers.company_error.is_some();
                json!({ "jsonrpc": "2.0", "id": 1, "result": { "isError": is_error, "content": [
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
    let (addr, server) = wave(3, None, 200);
    home.connect("bot", &common::loopback(&addr));
    let mut c = home.command();
    c.env("STONEWAVE_WAVE_URL", common::loopback(&addr))
        .args(["fleet", "--agent", "bot", "--json"]);
    let out = c.output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let v = json_of(&out);
    assert_eq!(v["schema"], "stonewave.fleet/2");
    assert_eq!(v["agents"][0]["name"], "Helper Agent");
    assert_eq!(
        v["approvals"]["available"], false,
        "Wave offers no approvals tool"
    );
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
    assert_eq!(tools, ["whoami", "agents", "approvals"]);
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
    let (addr, server) = wave(1, None, 200);
    home.connect("bot", &common::loopback(&addr));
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
        &["account"],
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

    // the account page is people only too: one JSON object on stdout, exit 4, no request
    let mut c = home.command();
    c.env("WAVE_AGENT_KEY", KEY)
        .args(["--lang", "en", "account", "--json"]);
    let out = c.output().unwrap();
    assert_eq!(out.status.code(), Some(4), "{}", stderr(&out));
    let v = json_of(&out);
    assert_eq!(v["schema"], "stonewave.error/1");
    assert_eq!(v["reason"], "human_only");
    assert_eq!(v["action"], "account.show");
    assert!(stderr(&out).is_empty() && !stdout(&out).contains("wak_"));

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

/// `station status` is open to agents and asks `claude` about the account: a program named on the line would be started for them.
#[test]
fn station_status_does_not_take_a_program_to_start() {
    let home = Home::new();
    home.connect("demo", common::UNREACHABLE);
    for key in [Some(KEY), None] {
        let run = |extra: &[&str]| {
            let mut c = home.command();
            if let Some(k) = key {
                c.env("WAVE_AGENT_KEY", k);
            }
            c.args(["--lang", "en", "agent", "station", "status"])
                .args(extra);
            c.output().unwrap()
        };
        let plain = run(&[]);
        assert_eq!(plain.status.code(), Some(0), "{}", stderr(&plain));
        for extra in [
            &["--claude", "some-program"][..],
            &["--claude=some-program"],
        ] {
            let out = run(extra);
            assert_eq!(out.status.code(), Some(2), "{extra:?}: {}", stderr(&out));
            assert!(
                stderr(&out).contains("these options belong to `run`, not to `status`"),
                "{extra:?}: {}",
                stderr(&out)
            );
            assert!(stdout(&out).is_empty(), "{extra:?}: {}", stdout(&out));
        }
    }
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

fn tools_of(log: &Logged) -> Vec<String> {
    log.iter()
        .map(|l| {
            serde_json::from_str::<Value>(&l.2).unwrap()["params"]["name"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect()
}

fn company_offers(with_extras: bool) -> Offers {
    let mut co = json!({ "id": "c-1", "slug": "example", "name": "Example Co",
        "modules": [ { "module": "chat", "version": "1.0.0" }, { "module": "board", "version": "2.1.0" } ] });
    if with_extras {
        co["member_count"] = json!(7);
        co["units"] = json!([ { "id": "u-ops", "name": "Ops", "parent_id": null } ]);
    }
    Offers {
        company: Some(co),
        units: Some(json!({ "items": [
            { "id": "u-ops", "name": "Ops", "parent_id": null },
            { "id": "u-dev", "name": "Dev", "parent_id": "u-ops" } ] })),
        ..Offers::default()
    }
}

#[test]
fn company_show_with_member_count_and_units_in_the_company_answer() {
    if !have_curl() {
        return;
    }
    let home = Home::new();
    let (addr, server) = wave_offering(2, None, 200, company_offers(true));
    let mut c = home.command();
    c.env("STONEWAVE_WAVE_URL", common::loopback(&addr))
        .env("WAVE_AGENT_KEY", KEY)
        .args(["company", "show", "--json"]);
    let out = c.output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let v = json_of(&out);
    assert_eq!(v["schema"], "stonewave.company/2");
    assert_eq!(v["as"], "agent");
    assert_eq!(v["modules"], json!(["chat", "board"]));
    assert_eq!(v["member_count"], 7);
    assert_eq!(v["missing"], json!([]));
    assert!(!stdout(&out).contains("wak_") && !stderr(&out).contains("wak_"));
    let log = server.join().unwrap();
    assert_eq!(tools_of(&log), ["whoami", "company"]);
    assert!(
        log.iter()
            .all(|l| l.0 == "POST /mcp HTTP/1.1" && l.1 == format!("Bearer {KEY}"))
    );
}

#[test]
fn company_show_without_them_asks_units_and_says_members_are_missing() {
    if !have_curl() {
        return;
    }
    let home = Home::new();
    let (addr, server) = wave_offering(3, None, 200, company_offers(false));
    let mut c = home.command();
    c.env("STONEWAVE_WAVE_URL", common::loopback(&addr))
        .env("WAVE_AGENT_KEY", KEY)
        .args(["company", "show", "--json"]);
    let out = c.output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let v = json_of(&out);
    assert_eq!(v["member_count"], Value::Null);
    assert_eq!(v["missing"], json!(["member_count"]));
    assert_eq!(v["units"][1]["parent_id"], "u-ops");
    assert_eq!(
        tools_of(&server.join().unwrap()),
        ["whoami", "company", "units"]
    );

    // the words, in English and (by default) in German
    for (lang, want) in [
        (Some("en"), "Members: not available for agents yet"),
        (None, "Mitglieder: noch nicht für Agenten verfügbar"),
    ] {
        let (addr, server) = wave_offering(3, None, 200, company_offers(false));
        let mut c = home.command();
        c.env("STONEWAVE_WAVE_URL", common::loopback(&addr))
            .env("WAVE_AGENT_KEY", KEY);
        if let Some(l) = lang {
            c.args(["--lang", l]);
        }
        c.args(["company", "show"]);
        let out = c.output().unwrap();
        assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
        assert!(stdout(&out).contains(want), "{}", stdout(&out));
        assert!(stdout(&out).contains("Example Co") && !stdout(&out).contains("null"));
        server.join().unwrap();
    }
}

#[test]
fn company_show_that_wave_refuses_is_exit_4() {
    if !have_curl() {
        return;
    }
    let home = Home::new();
    let offers = Offers {
        company_error: Some("forbidden"),
        ..Offers::default()
    };
    let (addr, server) = wave_offering(2, None, 200, offers);
    let mut c = home.command();
    c.env("STONEWAVE_WAVE_URL", common::loopback(&addr))
        .env("WAVE_AGENT_KEY", KEY)
        .args(["company", "show", "--json"]);
    let out = c.output().unwrap();
    assert_eq!(out.status.code(), Some(4), "{}", stderr(&out));
    let v = json_of(&out);
    assert_eq!(v["schema"], "stonewave.error/1");
    assert_eq!(v["applicable"], false);
    assert_eq!(tools_of(&server.join().unwrap()), ["whoami", "company"]);
}

#[test]
fn fleet_shows_open_approvals_with_a_link_or_without() {
    if !have_curl() {
        return;
    }
    let home = Home::new();
    for (url, want) in [
        (
            json!("https://example.com/a/ap-1"),
            "https://example.com/a/ap-1",
        ),
        (Value::Null, "open in Wave"),
    ] {
        let offers = Offers {
            approvals: Some(json!({ "open": 1, "items": [
                { "id": "ap-1", "title": "Publish the Example Co newsletter", "status": "open",
                  "action": "publish", "created_at": "2026-12-05T10:00:00Z", "url": url } ] })),
            ..Offers::default()
        };
        let (addr, server) = wave_offering(3, None, 200, offers.clone());
        let mut c = home.command();
        c.env("STONEWAVE_WAVE_URL", common::loopback(&addr))
            .env("WAVE_AGENT_KEY", KEY)
            .args(["fleet", "--json"]);
        let out = c.output().unwrap();
        assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
        let v = json_of(&out);
        assert_eq!(v["approvals"]["available"], true);
        assert_eq!(v["approvals"]["open"], 1);
        assert_eq!(v["approvals"]["items"][0]["url"], url);
        server.join().unwrap();

        let (addr, server) = wave_offering(3, None, 200, offers);
        let mut c = home.command();
        c.env("STONEWAVE_WAVE_URL", common::loopback(&addr))
            .env("WAVE_AGENT_KEY", KEY)
            .args(["--lang", "en", "fleet"]);
        let out = c.output().unwrap();
        assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
        let t = stdout(&out);
        assert!(
            t.contains(&format!(
                "Publish the Example Co newsletter · open · {want}"
            )),
            "{t}"
        );
        assert!(!t.contains("null"), "{t}");
        server.join().unwrap();
    }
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
