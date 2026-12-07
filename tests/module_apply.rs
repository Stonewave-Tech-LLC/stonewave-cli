//! `stonewave module apply` and `module remove` as the real binary answers them when they must refuse: a plan hash that is not the plan's,
//! a missing hash. Nothing here reaches the system: both refusals come before the first look at the machine. (The steps themselves are
//! tested against a made-up server in `src/apply.rs`.)

mod common;

use std::process::Output;

const ZEROS: &str = "0000000000000000000000000000000000000000000000000000000000000000";

fn run(args: &[&str]) -> Output {
    common::stonewave()
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .expect("the binary runs")
}

fn json_of(o: &Output) -> serde_json::Value {
    let text = String::from_utf8(o.stdout.clone()).expect("utf-8");
    assert_eq!(text.lines().count(), 1, "one line: {text:?}");
    assert!(!text.contains('\u{1b}'));
    serde_json::from_str(text.trim()).expect("one JSON object")
}

#[test]
fn a_wrong_plan_hash_is_refused_with_exit_3_and_nothing_is_done() {
    let o = run(&[
        "module",
        "apply",
        "web",
        "--param",
        "domain=example.com",
        "--plan-hash",
        ZEROS,
        "--json",
    ]);
    if cfg!(target_os = "linux") {
        assert_eq!(o.status.code(), Some(3));
        let v = json_of(&o);
        assert_eq!(v["schema"], "stonewave.module_apply/1");
        assert_eq!(v["result"], "refused");
        assert_eq!(v["reason"], "plan_hash_mismatch");
        assert_eq!(v["steps"].as_array().unwrap().len(), 0);
        assert!(v["plan_hash"].as_str().unwrap().len() == 64);
        assert_ne!(v["plan_hash"], ZEROS);
    } else {
        // not a Linux server: the same exit code as every server command
        assert_eq!(o.status.code(), Some(4));
        assert_eq!(json_of(&o)["applicable"], false);
    }
}

#[test]
fn a_missing_plan_hash_and_a_missing_parameter_are_a_wrong_command_line() {
    let o = run(&[
        "module",
        "apply",
        "web",
        "--param",
        "domain=example.com",
        "--json",
    ]);
    if cfg!(target_os = "linux") {
        assert_eq!(o.status.code(), Some(2));
        assert_eq!(json_of(&o)["reason"], "plan_hash_missing");
        // the domain is required to make a plan
        let o = run(&["module", "apply", "web", "--plan-hash", ZEROS, "--json"]);
        assert_eq!(o.status.code(), Some(2));
        assert!(o.stdout.is_empty());
        // another module name is unknown
        let o = run(&["module", "apply", "nope", "--plan-hash", ZEROS]);
        assert_eq!(o.status.code(), Some(2));
    } else {
        assert_eq!(o.status.code(), Some(4));
    }
}

#[test]
fn remove_with_a_wrong_hash_is_refused_and_has_no_parameters() {
    let o = run(&["module", "remove", "web", "--plan-hash", ZEROS, "--json"]);
    if cfg!(target_os = "linux") {
        assert_eq!(o.status.code(), Some(3));
        let v = json_of(&o);
        assert_eq!(v["schema"], "stonewave.module_remove/1");
        assert_eq!(v["reason"], "plan_hash_mismatch");
        assert_eq!(v["remove_plan_hash"].as_str().unwrap().len(), 64);
    } else {
        assert_eq!(o.status.code(), Some(4));
    }
    // remove has no parameters, on any system
    let o = run(&[
        "module",
        "remove",
        "web",
        "--param",
        "domain=example.com",
        "--plan-hash",
        ZEROS,
    ]);
    assert_eq!(o.status.code(), Some(2));
}
