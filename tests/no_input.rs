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

/// `update` and `logout` never ask on the command line, so `--no-input` changes nothing for them: no `--yes`, no exit 2.
#[test]
fn update_and_logout_are_not_changed_by_the_flag() {
    // `update`: the update folder of the tests does not exist, so it stops at "could not read the manifest" (exit 3) before it replaces anything
    for args in [
        &["update", "--no-input"][..],
        &["update", "--check", "--no-input"],
    ] {
        let o = run(args);
        assert_eq!(o.status.code(), Some(3), "{args:?}: {}", stderr(&o));
        assert!(!stderr(&o).contains("--yes"), "{}", stderr(&o));
    }
    assert_eq!(
        run(&["update", "--no-input"]).stdout,
        run(&["update"]).stdout
    );
    // `logout` would touch the real keychain, so it is not run: the help is, and `--yes` is not an option of it (as before)
    let o = run(&["logout", "--no-input", "--help"]);
    assert_eq!(o.status.code(), Some(0));
    assert!(!String::from_utf8_lossy(&o.stdout).contains("--yes"));
    for args in [
        &["logout", "--yes"][..],
        &["update", "--yes"],
        &["whoami", "--yes"],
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

/// Without a stored sign-in `whoami`, `company show` and `fleet` end with exit 1 and one sentence, and never start a sign-in. (There is no
/// terminal in a test, so the decision itself is a unit test in `src/agent/signin.rs`; this checks the command line is accepted and ends.)
#[test]
fn reads_that_need_a_sign_in_end_with_one_sentence_and_no_prompt() {
    for args in [
        &["whoami", "--no-input"][..],
        &["company", "show", "--no-input"],
        &["fleet", "--no-input"],
    ] {
        let o = run(args);
        assert_eq!(o.status.code(), Some(1), "{args:?}: {}", stderr(&o));
        assert_eq!(stderr(&o).lines().count(), 1, "{}", stderr(&o));
        assert!(o.stdout.is_empty());
    }
}
