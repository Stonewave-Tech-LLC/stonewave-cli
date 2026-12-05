//! No test may reach a live Stonewave host. Every test starts the real program through `tests/common/mod.rs`, which points the account,
//! the relay, Wave and the update at nothing (`http://127.0.0.1:9`). This test fails when a test file goes around that helper: it starts
//! the program by itself, or switches one of the addresses back on, or names an address that is not on this machine.
//!
//! Why: on a Windows PC `connect` signs in and enrols for real. A test that ran it by accident once started a real sign-in.

use std::path::{Path, PathBuf};

mod common;

fn test_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            test_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

/// What is wrong in `text` (the source of a test file), one sentence per finding. The helper itself and this file are not looked at.
fn findings(text: &str) -> Vec<String> {
    // the words are put together here so that this file does not contain them
    let exe = ["CARGO_BIN", "_EXE"].concat();
    let urls = ["ACCOUNT", "RELAY", "WAVE"].map(|n| format!("STONEWAVE_{n}_URL"));
    let mut found = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    for (i, line) in lines.iter().enumerate() {
        let code = line.split("//").next().unwrap_or("");
        if code.contains(&exe) {
            found.push(format!(
                "line {}: starts the program without the helper",
                i + 1
            ));
        }
        for needle in [
            "target/debug",
            r"target\debug",
            "current_exe",
            "Command::new(\"stonewave",
        ] {
            if code.contains(needle) {
                found.push(format!(
                    "line {}: finds the program by itself ({needle})",
                    i + 1
                ));
            }
        }
        for u in &urls {
            if code.contains(&format!("env_remove(\"{u}\")")) {
                found.push(format!(
                    "line {}: switches {u} back to the live address",
                    i + 1
                ));
            } else if code.contains(u.as_str()) && !code.contains("loopback(") {
                found.push(format!(
                    "line {}: sets {u} without `common::loopback`",
                    i + 1
                ));
            }
        }
        if code.contains("env_remove(\"STONEWAVE_UPDATE_TEST_DIR\")") {
            found.push(format!(
                "line {}: switches the update back to the web",
                i + 1
            ));
        }
        // an address given on the command line must pass `loopback` too, on the same line or the next
        if ["\"--account\"", "\"--relay\"", "\"--wave\""]
            .iter()
            .any(|f| code.contains(f))
        {
            let next = lines.get(i + 1).copied().unwrap_or("");
            if !code.contains("loopback(") && !next.contains("loopback(") {
                found.push(format!(
                    "line {}: an address on the command line without `common::loopback`",
                    i + 1
                ));
            }
        }
    }
    found
}

#[test]
fn no_test_goes_around_the_helper() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut files = Vec::new();
    test_files(&dir, &mut files);
    assert!(files.len() > 5, "the test files were not found in {dir:?}");
    let mut bad = Vec::new();
    for f in files {
        let rel = f
            .strip_prefix(&dir)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        if rel == "common/mod.rs" || rel == "no_live_hosts.rs" {
            continue;
        }
        for finding in findings(&std::fs::read_to_string(&f).unwrap()) {
            bad.push(format!("tests/{rel}: {finding}"));
        }
    }
    assert!(
        bad.is_empty(),
        "a test must start the program with `common::stonewave()` (tests/common/mod.rs), which keeps it away from live hosts:\n{}",
        bad.join("\n")
    );
}

#[test]
fn the_check_sees_a_bypass() {
    let exe = ["CARGO_BIN", "_EXE_stonewave"].concat();
    assert!(!findings(&format!("Command::new(env!(\"{exe}\"))")).is_empty());
    assert!(!findings("c.env_remove(\"STONEWAVE_ACCOUNT_URL\");").is_empty());
    assert!(!findings("c.env(\"STONEWAVE_RELAY_URL\", \"https://x\");").is_empty());
    assert!(!findings("let a = [\"--account\", \"https://x\"];").is_empty());
    assert!(findings("c.env(\"STONEWAVE_RELAY_URL\", common::loopback(&u));").is_empty());
    assert!(findings("common::stonewave().arg(\"--version\")").is_empty());
}

#[test]
fn the_helper_refuses_an_address_that_is_not_on_this_machine() {
    for ok in [
        "http://127.0.0.1:4000",
        "http://localhost:80/x",
        "http://[::1]:9",
        "127.0.0.1:5",
    ] {
        assert_eq!(common::loopback(ok), ok);
    }
    for bad in [
        "https://account.stonewavetech.com",
        "http://127.0.0.1.evil.example",
        "http://evil.example/127.0.0.1",
        "http://localhost@evil.example",
    ] {
        let r = std::panic::catch_unwind(|| common::loopback(bad));
        assert!(r.is_err(), "{bad} was let through");
    }
}

#[test]
fn the_helper_points_every_address_at_nothing() {
    let c = common::stonewave();
    let envs: std::collections::HashMap<String, String> = c
        .get_envs()
        .filter_map(|(k, v)| {
            Some((
                k.to_string_lossy().into_owned(),
                v?.to_string_lossy().into_owned(),
            ))
        })
        .collect();
    for k in [
        "STONEWAVE_ACCOUNT_URL",
        "STONEWAVE_RELAY_URL",
        "STONEWAVE_WAVE_URL",
    ] {
        assert_eq!(
            envs.get(k).map(String::as_str),
            Some(common::UNREACHABLE),
            "{k}"
        );
    }
    assert!(envs.contains_key("STONEWAVE_UPDATE_TEST_DIR"));
}
