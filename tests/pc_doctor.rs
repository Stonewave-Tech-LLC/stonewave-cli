//! `stonewave doctor` on a Windows PC, with the real binary: one JSON object, the fields of the Linux doctor plus `"os": "windows"`, and the
//! ids of the PC checks. (Whether the network answers, and how much space the disk has, depends on the machine: only the shape is checked,
//! and a failed check may make the exit code 1.) The checks themselves are tested with made-up PCs in `src/pc_doctor.rs`.
#![cfg(windows)]

mod common;

use std::process::Output;

fn run(args: &[&str]) -> Output {
    common::stonewave()
        .args(args)
        .env("NO_COLOR", "1")
        .stdin(std::process::Stdio::null())
        .output()
        .expect("the binary runs")
}

const IDS: [&str; 7] = [
    "os",
    "arch",
    "curl",
    "outbound",
    "disk",
    "connected",
    "task",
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
    for c in checks {
        let mut k: Vec<&str> = c.as_object().unwrap().keys().map(String::as_str).collect();
        k.sort_unstable();
        assert_eq!(k, ["detail", "id", "level"], "{c}");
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
                "System",
                "CPU",
                "curl",
                "Verbindung zu Stonewave",
                "Festplatte",
                "Verbunden",
                "Aufgabe",
            ],
        ),
        (
            &["doctor", "--lang", "en"][..],
            "This computer · Windows PC",
            [
                "System",
                "CPU",
                "curl",
                "Outbound",
                "Disk",
                "Connected",
                "Task",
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
        for linux in ["Root", "systemd", "OpenSSH", "Firewall", "sudo"] {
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
