//! `stonewave agent ...` as a person or a script sees it: the real binary, a temporary home folder given to the child process
//! through its own environment (the test process' environment is never changed, the real home folder is never touched).

mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

const KEY: &str = "wak_0a1b2c3d-0000-4000-8000-000000000001_cliTestKeyCliTestKey";

struct Home(PathBuf);

impl Home {
    fn new() -> Home {
        static N: AtomicU32 = AtomicU32::new(0);
        let p = std::env::temp_dir().join(format!(
            "swagent-cli-{}-{}",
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

    fn command(&self) -> Command {
        let mut c = common::stonewave();
        c.env("HOME", &self.0)
            .env("USERPROFILE", &self.0)
            .env("APPDATA", self.0.join("roaming"))
            .env("LOCALAPPDATA", self.0.join("local"))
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

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

#[test]
fn help_lists_the_commands_and_the_files() {
    let h = Home::new();
    let out = h.command().args(["agent", "--help"]).output().unwrap();
    assert!(out.status.success());
    let t = text(&out);
    for w in [
        "connect",
        "status",
        "rotate",
        "disconnect",
        "run",
        "--keep-remote",
        "<agent>.key",
    ] {
        assert!(t.contains(w), "{w}");
    }
    // the main help points here
    let out = h.command().arg("--help").output().unwrap();
    assert!(text(&out).contains("stonewave agent --help"));
}

#[test]
fn bad_words_and_options_are_exit_2() {
    let h = Home::new();
    for args in [
        vec!["agent", "deploy"],
        vec!["agent", "status", "--yes"],
        vec!["agent", "connect", "--engine", "cursor"],
        vec!["agent", "run"],
    ] {
        let out = h.command().args(&args).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}: {}", text(&out));
    }
}

#[test]
fn status_json_with_nothing_connected_is_one_object_and_exit_0() {
    let h = Home::new();
    let out = h
        .command()
        .args(["agent", "status", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
    let t = String::from_utf8(out.stdout).unwrap();
    assert_eq!(t.lines().count(), 1, "{t}");
    assert!(!t.contains('\u{1b}'));
    let v: serde_json::Value = serde_json::from_str(t.trim()).unwrap();
    assert_eq!(v["schema"], "stonewave.agent-status/1");
    assert_eq!(v["connected"], false);
    assert!(
        v["reason"]
            .as_str()
            .unwrap()
            .contains("no agent is connected")
    );
    assert!(!h.config().exists(), "reading changes nothing");
}

#[test]
fn run_puts_the_key_into_the_child_only_and_passes_the_exit_code_on() {
    let h = Home::new();
    h.connect("agent-demo", "https://wave.test");
    let (shell, flag) = if cfg!(windows) {
        ("cmd", "/c")
    } else {
        ("sh", "-c")
    };
    let echo = if cfg!(windows) {
        "echo %WAVE_AGENT_KEY%"
    } else {
        "printf '%s' \"$WAVE_AGENT_KEY\""
    };
    let out = common::wave_not_said(&mut h.command())
        .args(["agent", "run", "--", shell, flag, echo])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
    assert!(
        String::from_utf8_lossy(&out.stdout).contains(KEY),
        "the child sees the key"
    );
    // the exit code of the child is the exit code of the command
    let code = common::wave_not_said(&mut h.command())
        .args([
            "agent",
            "run",
            "--agent",
            "agent-demo",
            "--",
            shell,
            flag,
            "exit 7",
        ])
        .output()
        .unwrap();
    assert_eq!(code.status.code(), Some(7), "{}", text(&code));
    // the key is not in the environment of anything else: a second agent file makes --agent necessary
    h.put_key("agent-other");
    let out = common::wave_not_said(&mut h.command())
        .args(["agent", "run", "--", shell, flag, echo])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out).contains("--agent"), "{}", text(&out));
    assert!(!text(&out).contains(KEY), "an error never shows the key");
}

#[test]
fn run_without_a_key_or_with_a_missing_program_says_so_and_never_prints_a_key() {
    let h = Home::new();
    let out = h
        .command()
        .args(["agent", "run", "--", "whatever"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    // German unless English is asked for
    assert!(
        text(&out).contains("kein Agent verbunden"),
        "{}",
        text(&out)
    );
    let out = h
        .command()
        .args(["--lang", "en", "agent", "run", "--", "whatever"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out).contains("no agent is connected"));
    h.put_key("agent-demo");
    let out = h
        .command()
        .args(["agent", "run", "--", "definitely-not-a-program-xyz"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out).contains("nicht gefunden"), "{}", text(&out));
    let out = h
        .command()
        .args([
            "agent",
            "--lang",
            "en",
            "run",
            "--",
            "definitely-not-a-program-xyz",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out).contains("not found"), "{}", text(&out));
    assert!(!text(&out).contains("cliTestKey"));
}

#[test]
fn connect_with_a_missing_engine_program_stops_before_any_network_and_writes_nothing() {
    let h = Home::new();
    let empty: &Path = &h.0;
    let out = h
        .command()
        .env("PATH", empty)
        .args([
            "agent",
            "connect",
            "--engine",
            "grok",
            "--account",
            &common::loopback("http://127.0.0.1:1"),
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    // German unless `--lang en` asks for English: the whole run, not only the sign-in
    let t = text(&out);
    assert!(
        t.contains("`grok` wurde in deinem PATH nicht gefunden"),
        "{t}"
    );
    assert!(t.contains("Es wurde nichts geändert."), "{t}");
    assert!(!t.contains("Nothing was changed"), "{t}");
    assert!(!h.config().exists());

    let out = h
        .command()
        .env("PATH", empty)
        .args([
            "--lang",
            "en",
            "agent",
            "connect",
            "--engine",
            "grok",
            "--account",
            &common::loopback("http://127.0.0.1:1"),
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    let t = text(&out);
    assert!(t.contains("`grok` was not found"), "{t}");
    assert!(t.contains("Nothing was changed"), "{t}");
    assert!(!t.contains("nicht gefunden"), "{t}");
    assert!(!h.config().exists());
}

/// What a program reads from `--json`: one line on stdout, one JSON object, nothing else there. Neither call talks to anything.
#[test]
fn connect_json_prints_exactly_one_object_and_nothing_else() {
    let h = Home::new();
    let foreign = "https://elsewhere.invalid/c/AbCdEfGhIjKlMnOpQrStUv";
    let account = common::loopback("http://127.0.0.1:9");
    for (args, says) in [
        (
            vec!["agent", "connect", "--finish", "--json"],
            "No sign-in is waiting",
        ),
        (
            vec![
                "agent",
                "connect",
                "--link",
                foreign,
                "--account",
                &common::loopback(&account),
                "--json",
            ],
            "not a link from Wave",
        ),
    ] {
        let out = h
            .command()
            .args(&args)
            .arg("--allow-root")
            .output()
            .unwrap();
        let stdout = String::from_utf8(out.stdout.clone()).unwrap();
        assert_eq!(out.status.code(), Some(1), "{args:?}: {}", text(&out));
        assert_eq!(stdout.lines().count(), 1, "{args:?}: {stdout}");
        let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(v["state"], "error", "{stdout}");
        assert!(v["message"].as_str().unwrap().contains(says), "{stdout}");
        assert!(out.stderr.is_empty(), "{args:?}: {}", text(&out));
    }
}
