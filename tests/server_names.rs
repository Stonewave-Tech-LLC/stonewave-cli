//! `stonewave server check|health|status|setup|revoke` are other names for `doctor`, `doctor --health`, `status`, `setup`, `revoke`: the
//! same options, the same output, the same exit codes. The real binary is run both ways.

mod common;

use std::process::Output;

fn run(args: &[&str]) -> Output {
    common::stonewave()
        .args(args)
        .env("NO_COLOR", "1")
        .output()
        .expect("the binary runs")
}

fn json_without_time(o: &Output) -> serde_json::Value {
    let text = String::from_utf8(o.stdout.clone()).expect("utf-8");
    let mut v: serde_json::Value = serde_json::from_str(text.trim()).expect("one JSON object");
    let obj = v.as_object_mut().expect("an object");
    obj.remove("ts");
    if let Some(l) = obj.get_mut("line").and_then(|l| l.as_object_mut()) {
        l.remove("age_s");
    }
    v
}

#[test]
fn server_status_json_prints_what_status_json_prints() {
    // not on Linux: both say "not here" (exit 4) in the same words
    if !cfg!(target_os = "linux") {
        // a Windows PC reports its own state (exit 0, `pc_status.rs`); the profile folder here has nothing in it
        let nothing = std::env::temp_dir().join("stonewave-test-no-pc-here");
        let go = |args: &[&str]| {
            common::stonewave()
                .args(args)
                .env("NO_COLOR", "1")
                .env("LOCALAPPDATA", &nothing)
                .output()
                .expect("the binary runs")
        };
        let (old, new) = (
            go(&["status", "--json"]),
            go(&["server", "status", "--json"]),
        );
        let want = if cfg!(windows) { Some(0) } else { Some(4) };
        assert_eq!(old.status.code(), want);
        assert_eq!(new.status.code(), want);
        assert_eq!(json_without_time(&old), json_without_time(&new));
        return;
    }
    let old = run(&["status", "--json"]);
    let new = run(&["server", "status", "--json"]);
    assert_eq!(old.status.code(), new.status.code());
    assert!(new.status.success());
    assert_eq!(json_without_time(&old), json_without_time(&new));
    let keys: Vec<&str> = json_without_time(&new)
        .as_object()
        .unwrap()
        .keys()
        .map(|k| &*Box::leak(k.clone().into_boxed_str()))
        .collect();
    for k in [
        "stonewave",
        "readable",
        "set_up",
        "connected",
        "daemon",
        "agent_ssh",
        "health",
    ] {
        assert!(keys.contains(&k), "{k} in {keys:?}");
    }
}

#[test]
fn the_same_options_are_accepted_and_refused_like_the_old_commands() {
    // an option the old command refuses is refused the same way (exit 2)
    for (old, new) in [
        (vec!["revoke", "--json"], vec!["server", "revoke", "--json"]),
        (vec!["setup", "--json"], vec!["server", "setup", "--json"]),
        (
            vec!["status", "--health"],
            vec!["server", "status", "--health"],
        ),
        (vec!["doctor", "--demo"], vec!["server", "check", "--demo"]),
    ] {
        let o = run(&old);
        let n = run(&new);
        assert_eq!(o.status.code(), Some(2), "{old:?}");
        assert_eq!(n.status.code(), o.status.code(), "{new:?}");
        assert_eq!(o.stderr, n.stderr, "{new:?}");
    }
    // `health` is `doctor --health`
    let o = run(&["doctor", "--health", "--json", "--demo"]);
    let n = run(&["server", "health", "--json", "--demo"]);
    assert_eq!(o.status.code(), n.status.code());
    assert_eq!(o.stderr, n.stderr);
}

#[test]
fn a_missing_or_unknown_name_is_a_wrong_command_line() {
    for args in [
        vec!["server"],
        vec!["server", "bogus"],
        vec!["server", "--json"],
    ] {
        let o = run(&args);
        assert_eq!(o.status.code(), Some(2), "{args:?}");
        assert!(
            String::from_utf8_lossy(&o.stderr)
                .contains("check, health, updates, logs, services, status, setup, revoke")
        );
    }
}

#[test]
fn the_help_names_the_server_commands_and_server_help_is_the_help() {
    let help = run(&["--help"]);
    let text = String::from_utf8_lossy(&help.stdout).into_owned();
    assert!(text.contains("server"), "{text}");
    for sub in [
        "check", "health", "updates", "logs", "services", "status", "setup", "revoke",
    ] {
        let o = run(&["server", sub, "--help"]);
        assert!(o.status.success(), "{sub}");
        assert_eq!(o.stdout, help.stdout, "{sub}");
    }
}
