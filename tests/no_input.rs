//! `--no-input` and `STONEWAVE_NO_INPUT=1`: the real binary never asks and never opens the menu. What would ask stops with exit code 2 and one
//! sentence that names the flag that is missing, before anything is changed. Every program here is started through `tests/common`, so none
//! can reach a live host (and these stop before they would try).

mod common;

use std::process::{Command, Output};

fn run(args: &[&str]) -> Output {
    let mut c: Command = common::stonewave();
    c.args(args)
        .env_remove("NO_COLOR")
        .env_remove(STONEWAVE_NO_INPUT)
        .stdin(std::process::Stdio::null());
    c.output().expect("the binary runs")
}

const STONEWAVE_NO_INPUT: &str = "STONEWAVE_NO_INPUT";

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// Exit 2, one line on stderr that names the flag, nothing on stdout.
fn assert_asks_for_yes(o: &Output, command: &str) {
    assert_eq!(o.status.code(), Some(2), "{command}: {}", stderr(o));
    let e = stderr(o);
    assert_eq!(e.lines().count(), 1, "{command}: one sentence: {e:?}");
    assert!(e.contains("--yes"), "{command}: names the flag: {e}");
    assert!(e.contains(command), "{command}: names the command: {e}");
    assert!(o.stdout.is_empty(), "{command}: nothing on stdout");
}

#[test]
fn update_needs_yes_but_update_check_still_works() {
    let o = run(&["update", "--no-input"]);
    assert_asks_for_yes(&o, "update");
    // English on request
    let o = run(&["update", "--no-input", "--lang", "en"]);
    assert_asks_for_yes(&o, "update");
    assert!(stderr(&o).contains("never asks"));
    // looking is not asking: `--check` runs as before (the update folder of the tests does not exist: exit 3, "could not check")
    let o = run(&["update", "--check", "--no-input"]);
    assert_eq!(o.status.code(), Some(3), "{}", stderr(&o));
}

#[test]
fn logout_needs_yes_and_stops_before_it_touches_anything() {
    let o = run(&["logout", "--no-input"]);
    assert_asks_for_yes(&o, "logout");
    // the same through the environment, and with the flag after the command or before it
    let mut c = common::stonewave();
    c.args(["logout"])
        .env(STONEWAVE_NO_INPUT, "1")
        .stdin(std::process::Stdio::null());
    assert_asks_for_yes(&c.output().unwrap(), "logout");
    assert_asks_for_yes(&run(&["--no-input", "logout"]), "logout");
}

#[test]
fn yes_is_only_for_logout_among_the_sign_in_commands() {
    for args in [
        &["whoami", "--yes"][..],
        &["login", "--yes"],
        &["fleet", "--yes"],
    ] {
        assert_eq!(run(args).status.code(), Some(2), "{args:?}");
    }
}

#[test]
fn connect_needs_yes() {
    let o = run(&["connect", "--no-input"]);
    if cfg!(target_os = "macos") {
        // a Mac is gated for connect first: exit 4, as without the flag
        assert_eq!(o.status.code(), Some(4));
    } else {
        assert_asks_for_yes(&o, "connect");
    }
}

#[test]
fn setup_and_revoke_need_yes_unless_they_only_look() {
    if !cfg!(target_os = "linux") {
        // setup is for a Linux server only: exit 4 first, whatever else is given
        assert_eq!(run(&["setup", "--no-input"]).status.code(), Some(4));
    } else {
        assert_asks_for_yes(&run(&["setup", "--no-input"]), "setup");
    }
    if !cfg!(target_os = "macos") {
        assert_asks_for_yes(&run(&["revoke", "--no-input"]), "revoke");
    }
}

#[test]
fn agent_connect_and_disconnect_need_yes() {
    assert_asks_for_yes(
        &run(&["agent", "disconnect", "--no-input"]),
        "agent disconnect",
    );
    assert_asks_for_yes(&run(&["agent", "connect", "--no-input"]), "agent connect");
}

#[test]
fn the_menu_never_opens_the_start_page_is_plain_text() {
    for extra in [&[][..], &["agents"]] {
        let mut args = vec!["--no-input"];
        args.extend_from_slice(extra);
        let o = run(&args);
        assert_eq!(o.status.code(), Some(0), "{args:?}: {}", stderr(&o));
        let t = String::from_utf8_lossy(&o.stdout);
        assert!(!t.contains('\u{1b}'), "no escape codes: {t:?}");
        assert!(!t.trim().is_empty(), "{args:?}");
    }
    // the environment does the same
    let mut c = common::stonewave();
    c.env(STONEWAVE_NO_INPUT, "1")
        .stdin(std::process::Stdio::null());
    let o = c.output().unwrap();
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    // the same page as `--plain`
    assert_eq!(o.stdout, run(&["--plain"]).stdout);
}

#[test]
fn the_flag_does_not_change_commands_that_never_ask() {
    let plain = run(&["actions", "--json"]);
    let flagged = run(&["actions", "--json", "--no-input"]);
    assert_eq!(plain.status.code(), flagged.status.code());
    assert_eq!(plain.stdout, flagged.stdout);
}
