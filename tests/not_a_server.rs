//! A Windows PC or a Mac is not a Linux server: `status`, `doctor --health` and every other `server …` command say so in one calm line (exit
//! code 4) and check nothing. The one exception is plain `doctor` (and `server check`) on a Windows PC and on a Mac, which have checks of
//! their own (see `checkup.rs`). The real binary is run; what it should say depends on the system the test runs on, so every runner checks its own case
//! (the three cases themselves are covered by the unit tests of `platform.rs` and `main.rs`, whatever the runner is).

mod common;

use std::process::Output;

fn run(args: &[&str]) -> Output {
    let mut c = common::stonewave();
    let _computer = common::alone(&mut c);
    c.args(args)
        .env("NO_COLOR", "1")
        .output()
        .expect("the binary runs")
}

/// The sentence this system must get, or `None` on Linux.
fn sentence() -> Option<&'static str> {
    if cfg!(target_os = "linux") {
        None
    } else if cfg!(windows) {
        Some(
            "Das ist ein Windows-PC. Server-Befehle sind für Linux-Server; hier verbindest du Agenten (`stonewave agents`).",
        )
    } else if cfg!(target_os = "macos") {
        Some(
            "Das ist ein Mac. Server-Befehle sind für Linux-Server; hier verbindest du Agenten (`stonewave agents`).",
        )
    } else {
        Some(
            "Das ist kein Linux-Server. Server-Befehle sind für Linux-Server; hier verbindest du Agenten (`stonewave agents`).",
        )
    }
}

fn os_name() -> &'static str {
    if cfg!(windows) {
        "windows"
    } else {
        std::env::consts::OS
    }
}

/// Every command that is gated on a PC or a Mac, except the ones that are not gated on Windows (see [`commands`]).
const GATED: [&[&str]; 4] = [
    &["doctor", "--health"],
    &["setup", "--dry-run"],
    &["server", "health"],
    &["server", "setup", "--dry-run"],
];

/// `server logs` and `server updates` read the PC's own files and ask Windows about a restart there; everywhere else they are gated.
const LOGS_AND_UPDATES: [&[&str]; 3] = [
    &["server", "updates"],
    &["server", "logs"],
    &["server", "logs", "nginx", "--since", "2h", "--errors"],
];

/// The commands that say exit 4 on this system: all of [`GATED`], and `connect` except on Windows, where it signs in and enrols the PC. (`connect` is never run for real here: it
/// would talk to the live account. On Windows the gate is covered by the unit tests of `main.rs`.)
fn commands() -> Vec<&'static [&'static str]> {
    let mut v: Vec<&[&str]> = GATED.to_vec();
    // `revoke` disconnects the PC on Windows (`pc_revoke.rs`); a device of a server is a Linux thing and is gated there
    if cfg!(windows) {
        v.push(&["revoke", "--dry-run", "--device", "x"]);
    } else {
        v.extend([
            &["revoke", "--dry-run"][..],
            &["server", "revoke", "--dry-run"],
        ]);
    }
    if !cfg!(windows) {
        v.extend(LOGS_AND_UPDATES);
        v.extend([
            &["status"][..],
            &["server", "status"],
            &["connect"],
            &["connect", "--sign-in-only"],
        ]);
    }
    // plain `doctor` runs on a Windows PC and on a Mac
    if !cfg!(windows) && !cfg!(target_os = "macos") {
        v.extend([&["doctor"][..], &["server", "check"]]);
    }
    v
}

#[test]
fn every_server_command_says_not_here_with_exit_4() {
    let Some(want) = sentence() else { return };
    for args in commands() {
        let o = run(args);
        assert_eq!(o.status.code(), Some(4), "{args:?}");
        assert_eq!(
            String::from_utf8(o.stdout).unwrap(),
            format!("{want}\n"),
            "{args:?}"
        );
        assert!(o.stderr.is_empty(), "{args:?}: nothing on stderr");
    }
}

#[test]
fn the_line_is_calm_no_red_no_list_no_sudo() {
    let Some(_) = sentence() else { return };
    for args in commands() {
        let o = run(args);
        let t = String::from_utf8(o.stdout).unwrap();
        assert_eq!(t.lines().count(), 1, "{t}");
        for bad in ["sudo", "os-release", "\u{1b}", "✗", "nicht"] {
            assert!(!t.contains(bad), "{bad}: {t}");
        }
    }
}

#[test]
fn json_says_not_applicable_and_keeps_the_usual_schema() {
    let Some(want) = sentence() else { return };
    let mut cases: Vec<(&[&str], Option<&str>)> = vec![
        (
            &["doctor", "--health", "--json"][..],
            Some("stonewave.health/1"),
        ),
        (
            &["server", "health", "--json"][..],
            Some("stonewave.health/1"),
        ),
    ];
    if !cfg!(windows) {
        cases.push((
            &["server", "updates", "--json"][..],
            Some("stonewave.updates/1"),
        ));
        cases.push((&["server", "logs", "--json"][..], Some("stonewave.logs/1")));
        if !cfg!(target_os = "macos") {
            cases.push((&["doctor", "--json"][..], Some("stonewave.doctor/1")));
            cases.push((
                &["server", "check", "--json"][..],
                Some("stonewave.doctor/1"),
            ));
        }
        cases.push((&["status", "--json"][..], Some("stonewave.status/1")));
        cases.push((
            &["server", "status", "--json"][..],
            Some("stonewave.status/1"),
        ));
    }
    for (args, schema) in cases {
        let o = run(args);
        assert_eq!(o.status.code(), Some(4), "{args:?}");
        let out = String::from_utf8(o.stdout).unwrap();
        assert_eq!(out.lines().count(), 1, "{args:?}: {out}");
        let v: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
        assert_eq!(v["applicable"], false, "{args:?}");
        assert_eq!(v["reason"], "not_linux");
        assert_eq!(v["os"], os_name());
        assert_eq!(v["message"], want);
        match schema {
            Some(s) => assert_eq!(v["schema"], s, "{args:?}"),
            None => assert!(v.get("schema").is_none(), "{args:?}"),
        }
    }
}

#[test]
fn a_wrong_command_line_is_still_exit_2_not_exit_4() {
    for args in [
        &["server", "logs", "--since", "8d"][..],
        &["server", "updates", "--errors"],
        &["server", "bogus"],
        &["status", "--health"],
        &["setup", "--json"],
        &["connect", "--dry-run"],
        &["connect", "--bogus"],
    ] {
        assert_eq!(run(args).status.code(), Some(2), "{args:?}");
    }
}

#[test]
fn a_bare_stonewave_without_a_terminal_is_the_start_page_on_a_pc() {
    // it used to fall through to `connect` (a server command); on a PC the person who pipes it wants the plain start page, exit 0
    if cfg!(target_os = "linux") {
        return;
    }
    let out = run(&[]);
    assert_eq!(out.status.code(), Some(0));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("Was möchtest du tun?"),
        "the start page: {text}"
    );
}

#[test]
fn the_demos_and_the_agent_area_are_for_every_machine() {
    // `status --demo` plays made-up screens; `agents --plain` is the area this program is for on a PC
    assert_eq!(
        run(&["status", "--demo", "--no-anim", "--seed", "1"])
            .status
            .code(),
        Some(0)
    );
    assert_eq!(run(&["agents", "--plain"]).status.code(), Some(0));
}

#[test]
fn on_linux_the_json_is_applicable() {
    if !cfg!(target_os = "linux") {
        return;
    }
    for args in [
        &["status", "--json"][..],
        &["doctor", "--json"],
        &["doctor", "--health", "--json"],
        &["server", "updates", "--json"],
        &["server", "logs", "--json"],
    ] {
        let o = run(args);
        let v: serde_json::Value =
            serde_json::from_str(String::from_utf8(o.stdout).unwrap().trim()).unwrap();
        assert_eq!(v["applicable"], true, "{args:?}");
        assert_ne!(o.status.code(), Some(4), "{args:?}");
    }
}

#[test]
fn the_help_and_the_exit_code_four_are_documented() {
    // German is the default, `--lang en` gives English: both say it, and both say that `status --demo` is not under the rule
    let t = String::from_utf8(run(&["--help"]).stdout).unwrap();
    assert!(t.contains("4 nicht für diese Maschine"), "{t}");
    assert!(t.contains("not_linux"), "{t}");
    assert!(
        t.contains("`connect --demo` und `status --demo` sind davon nicht betroffen"),
        "{t}"
    );
    for args in [["--lang", "en", "--help"], ["--help", "--lang", "en"]] {
        let t = String::from_utf8(run(&args).stdout).unwrap();
        assert!(t.contains("4 not for this machine"), "{t}");
        assert!(t.contains("not_linux"), "{t}");
        assert!(
            t.contains("`connect --demo` and `status --demo` are not affected"),
            "{t}"
        );
    }
    let readme =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/README.md")).unwrap();
    assert!(readme.contains("exit code 4"), "README names exit code 4");
}

/// `status --demo` plays made-up screens and runs on any machine: it is never exit 4.
#[test]
fn status_demo_is_not_a_server_command() {
    let o = run(&["status", "--demo", "--no-anim", "--seed", "1"]);
    assert_ne!(o.status.code(), Some(4));
    assert!(o.status.success());
}

/// The calm line in the language asked for: German by default, English with `--lang en`, before or after the command. The exit code is 4
/// either way, and the JSON is the same.
#[test]
fn the_calm_line_follows_lang_and_the_json_does_not() {
    let Some(de) = sentence() else { return };
    let en = if cfg!(windows) {
        "This is a Windows PC. Server commands are for Linux servers; here you connect agents (`stonewave agents`)."
    } else if cfg!(target_os = "macos") {
        "This is a Mac. Server commands are for Linux servers; here you connect agents (`stonewave agents`)."
    } else {
        "This is not a Linux server. Server commands are for Linux servers; here you connect agents (`stonewave agents`)."
    };
    for args in commands() {
        let cmd = |extra: &[&str], front: bool| -> Output {
            let mut a: Vec<&str> = Vec::new();
            if front {
                a.extend(extra);
            }
            a.extend(args.iter());
            if !front {
                a.extend(extra);
            }
            run(&a)
        };
        for (extra, front, want) in [
            (&["--lang", "de"][..], false, de),
            (&["--lang", "en"][..], false, en),
            (&["--lang", "en"][..], true, en),
            (&["--lang=en"][..], false, en),
        ] {
            let o = cmd(extra, front);
            assert_eq!(o.status.code(), Some(4), "{args:?} {extra:?}");
            assert_eq!(
                String::from_utf8(o.stdout).unwrap(),
                format!(
                    "{want}
"
                ),
                "{args:?} {extra:?}"
            );
        }
    }
    // the JSON says the same in both languages
    let mut json_cases: Vec<&[&str]> = vec![&["doctor", "--health", "--json"][..]];
    if !cfg!(windows) {
        json_cases.push(&["server", "updates", "--json"][..]);
    }
    for args in json_cases {
        let plain = run(args);
        let mut with = args.to_vec();
        with.extend(["--lang", "en"]);
        let en_json = run(&with);
        assert_eq!(plain.stdout, en_json.stdout, "{args:?}");
    }
}

/// Windows is the one system where plain `doctor` is not gated: it runs its own checks (and `connect` runs, which is not started here: it would
/// talk to the live account). Everything else of the server commands still says
/// exit 4 there.
#[test]
fn on_windows_plain_doctor_runs_and_the_rest_is_still_gated() {
    if !cfg!(windows) {
        return;
    }
    for args in [&["doctor", "--json"][..], &["server", "check", "--json"]] {
        let o = run(args);
        assert_ne!(o.status.code(), Some(4), "{args:?}");
        let v: serde_json::Value =
            serde_json::from_str(String::from_utf8(o.stdout).unwrap().trim()).unwrap();
        assert_eq!(v["applicable"], true, "{args:?}");
        assert_eq!(v["os"], "windows", "{args:?}");
        assert!(v.get("reason").is_none(), "{args:?}");
    }
    let text = String::from_utf8(run(&["doctor"]).stdout).unwrap();
    assert!(text.contains("Dieser Rechner · Windows-PC"), "{text}");
    assert!(!text.contains("Das ist ein Windows-PC"), "{text}");
    for args in [&["doctor", "--health"][..], &["server", "health"]] {
        assert_eq!(run(args).status.code(), Some(4), "{args:?}");
    }
}

/// What stays gated on a Windows PC after `server logs` and `server updates` run there: `doctor --health`, `setup`, `agent-shell` and
/// `revoke --device`, with the calm sentence and exit 4. (`server logs` and `server updates` are in `server_logs_updates.rs`.)
#[test]
fn on_windows_logs_and_updates_are_not_gated_and_the_four_others_still_are() {
    if !cfg!(windows) {
        return;
    }
    let local = std::env::temp_dir().join("stonewave-test-no-pc-here");
    let gated_run = |args: &[&str]| {
        common::stonewave()
            .args(args)
            .env("NO_COLOR", "1")
            .env("LOCALAPPDATA", &local)
            .output()
            .expect("the binary runs")
    };
    for args in LOGS_AND_UPDATES {
        let o = gated_run(args);
        assert_ne!(o.status.code(), Some(4), "{args:?}");
        let t = String::from_utf8_lossy(&o.stdout).into_owned();
        assert!(!t.contains("Das ist ein Windows-PC."), "{args:?}: {t}");
    }
    for args in [
        &["doctor", "--health"][..],
        &["doctor", "--health", "--json"],
        &["setup", "--dry-run"],
        &["agent-shell"],
        &["revoke", "--dry-run", "--device", "x"],
    ] {
        let o = gated_run(args);
        assert_eq!(o.status.code(), Some(4), "{args:?}");
        assert!(
            String::from_utf8_lossy(&o.stdout).contains("Das ist ein Windows-PC."),
            "{args:?}"
        );
    }
}

/// On a Mac plain `doctor` runs its own checks; everything else of the server commands still says exit 4.
#[test]
fn on_a_mac_plain_doctor_runs_and_the_rest_is_still_gated() {
    if !cfg!(target_os = "macos") {
        return;
    }
    for args in [&["doctor", "--json"][..], &["server", "check", "--json"]] {
        let o = run(args);
        assert_ne!(o.status.code(), Some(4), "{args:?}");
        let v: serde_json::Value =
            serde_json::from_str(String::from_utf8(o.stdout).unwrap().trim()).unwrap();
        assert_eq!(v["applicable"], true, "{args:?}");
        assert_eq!(v["os"], "macos", "{args:?}");
    }
    for args in [&["doctor", "--health"][..], &["server", "health"]] {
        assert_eq!(run(args).status.code(), Some(4), "{args:?}");
    }
}

/// On a Windows PC `connect` runs. The helper points the account at a port where nothing listens, so the sign-in cannot start: exit 1, nothing
/// written, and no live host is ever asked.
#[test]
fn on_windows_connect_runs_and_with_no_account_to_talk_to_it_stops_calmly() {
    if !cfg!(windows) {
        return;
    }
    let local = std::env::temp_dir().join(format!("sw-connect-nothing-{}", std::process::id()));
    std::fs::create_dir_all(&local).unwrap();
    for args in [&["connect", "--yes"][..], &["connect", "--sign-in-only"]] {
        let o = common::stonewave()
            .args(args)
            .arg("--no-anim")
            .env("LOCALAPPDATA", &local)
            .env("NO_COLOR", "1")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        assert_eq!(o.status.code(), Some(1), "{args:?}");
        let text = String::from_utf8_lossy(&o.stdout).into_owned();
        assert!(
            text.contains("Das Anmelden ließ sich nicht starten"),
            "{text}"
        );
        assert!(!text.contains("stonewavetech"), "{text}");
    }
    assert!(!local.join("stonewave").exists(), "nothing was written");
    let _ = std::fs::remove_dir_all(&local);
}
