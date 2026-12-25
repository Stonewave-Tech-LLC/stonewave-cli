//! `stonewave doctor` on a Windows PC, with the real binary: one JSON object, the fields of the Linux doctor plus `"os": "windows"`, the
//! keys and ids it always had, and the four groups. The program runs on a made-up computer (`common::alone`). Whether the network answers,
//! and how much space the disk has, depends on the machine: only the shape is checked, and a failed check may make the exit code 1. The
//! report itself is tested with made-up computers in `src/checkup_tests.rs`.
#![cfg(windows)]

mod common;

use std::process::Output;

fn run(args: &[&str]) -> Output {
    let mut c = common::stonewave();
    let _computer = common::alone(&mut c);
    c.args(args)
        .env("NO_COLOR", "1")
        .stdin(std::process::Stdio::null())
        .output()
        .expect("the binary runs")
}

/// The ids a PC has had from the start. They stay.
const OLD_IDS: [&str; 7] = [
    "os",
    "arch",
    "curl",
    "outbound",
    "disk",
    "connected",
    "task",
];

/// Everything a PC without any agent shows, in the order of the four groups.
const IDS: [&str; 17] = [
    "os",
    "arch",
    "curl",
    "disk",
    "reboot_required",
    "clock",
    "outbound",
    "account",
    "wave",
    "connected",
    "task",
    "agent_claude_code",
    "agent_codex",
    "agent_grok",
    "wave_agents",
    "cli_version",
    "cli_path",
];

#[test]
fn doctor_json_has_the_shape_of_the_linux_doctor_plus_os() {
    let o = run(&["doctor", "--json"]);
    // 0 when no check failed, 1 when one did (no network, no curl.exe); never 4 ("not here") and never 2
    assert!(matches!(o.status.code(), Some(0 | 1)), "{:?}", o.status);
    assert!(
        o.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    let text = String::from_utf8(o.stdout).unwrap();
    assert_eq!(text.lines().count(), 1, "{text}");
    assert!(!text.contains('\u{1b}'), "no escape codes: {text}");
    let v: serde_json::Value = serde_json::from_str(text.trim()).expect("one JSON object");
    let obj = v.as_object().unwrap();
    let mut keys: Vec<&str> = obj.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        ["applicable", "checks", "host", "os", "passed", "schema"]
    );
    assert_eq!(v["schema"], "stonewave.doctor/1");
    assert_eq!(v["applicable"], true);
    assert_eq!(v["os"], "windows");
    assert!(v["host"].as_str().is_some_and(|h| !h.is_empty()));
    let checks = v["checks"].as_array().unwrap();
    let ids: Vec<&str> = checks.iter().map(|c| c["id"].as_str().unwrap()).collect();
    assert_eq!(ids, IDS);
    for id in OLD_IDS {
        assert!(ids.contains(&id), "{id} is gone");
    }
    for c in checks {
        for k in ["id", "level", "detail", "group"] {
            assert!(c[k].is_string(), "{k}: {c}");
        }
        // every yellow or red row says what is wrong and what helps
        let bad = c["level"] == "warn" || c["level"] == "fail";
        assert_eq!(c["problem"].is_string(), bad, "{c}");
        assert_eq!(c["help"].is_string(), bad, "{c}");
        assert!(
            ["ok", "warn", "fail", "info"].contains(&c["level"].as_str().unwrap()),
            "{c}"
        );
        assert!(!c["detail"].as_str().unwrap().is_empty(), "{c}");
    }
    // the exit code says what `passed` says
    let failed = checks.iter().any(|c| c["level"] == "fail");
    assert_eq!(v["passed"], !failed);
    assert_eq!(o.status.code(), Some(i32::from(failed)));
    // this is a Windows PC with curl.exe, so these two are known
    let level = |id: &str| checks.iter().find(|c| c["id"] == id).unwrap()["level"].clone();
    assert_eq!(level("os"), "ok", "{text}");
    assert_eq!(level("curl"), "ok", "{text}");
    assert_eq!(level("connected").as_str(), Some("info"));
    // nothing of whoever runs the test is looked at: no program, no sign-in
    let agents: Vec<&serde_json::Value> =
        checks.iter().filter(|c| c["group"] == "agents").collect();
    assert_eq!(agents.len(), 4, "{text}");
    for c in &agents {
        assert_eq!(c["level"], "info", "{c}");
    }
    // no secrets, and no home folder
    for bad in ["token", "secret", "password", "AppData", "Users\\"] {
        assert!(
            !text.to_lowercase().contains(&bad.to_lowercase()),
            "{bad}: {text}"
        );
    }
}

#[test]
fn doctor_text_lists_the_pc_checks_in_both_languages() {
    for (args, title, labels) in [
        (
            &["doctor"][..],
            "Dieser Rechner · Windows-PC",
            [
                "Rechner",
                "System",
                "CPU",
                "curl",
                "Festplatte",
                "Neustart",
                "Uhr",
                "Verbindung",
                "Verbindung zu Stonewave",
                "Konto",
                "Wave",
                "Verbunden",
                "Aufgabe",
                "Agenten",
                "Claude Code",
                "Codex",
                "Stonewave CLI",
                "Version",
                "PATH",
            ],
        ),
        (
            &["doctor", "--lang", "en"][..],
            "This computer · Windows PC",
            [
                "This machine",
                "System",
                "CPU",
                "curl",
                "Disk",
                "Restart",
                "Clock",
                "Connection",
                "Outbound",
                "Account",
                "Wave",
                "Connected",
                "Task",
                "Agents",
                "Claude Code",
                "Codex",
                "Stonewave CLI",
                "Version",
                "PATH",
            ],
        ),
    ] {
        let o = run(args);
        assert!(matches!(o.status.code(), Some(0 | 1)), "{args:?}");
        let t = String::from_utf8(o.stdout).unwrap();
        assert!(t.contains(title), "{t}");
        let mut at = 0;
        for l in labels {
            let i = t[at..]
                .find(l)
                .unwrap_or_else(|| panic!("{l} in order: {t}"));
            at += i + l.len();
        }
        // (a row is its label followed by two spaces or more; a help sentence may well speak of a firewall)
        for linux in ["Root", "systemd", "OpenSSH", "Firewall  ", "sudo"] {
            assert!(!t.contains(linux), "{linux}: {t}");
        }
        assert!(!t.contains('\u{1b}'), "NO_COLOR: no escape codes");
    }
}

#[test]
fn the_other_server_commands_still_say_exit_4() {
    for args in [
        &["doctor", "--health"][..],
        &["doctor", "--health", "--json"],
        &["setup", "--dry-run"],
        &["agent-shell"],
        &["revoke", "--dry-run", "--device", "x"],
    ] {
        assert_eq!(run(args).status.code(), Some(4), "{args:?}");
    }
}
