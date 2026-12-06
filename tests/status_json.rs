//! `stonewave status --json` as an agent sees it: the real binary, one JSON object on stdout.

mod common;

#[test]
fn one_json_object_no_colour_exit_zero() {
    // a Windows PC has a report of its own, see `pc_status.rs`; any other system that is not Linux says "not here" (exit 4), see
    // `not_a_server.rs`
    if !cfg!(target_os = "linux") {
        let mut c = common::stonewave();
        c.args(["status", "--json"]);
        if cfg!(windows) {
            // a profile folder with nothing in it: this PC is not connected, whatever the PC the test runs on
            c.env(
                "LOCALAPPDATA",
                std::env::temp_dir().join("stonewave-test-no-pc-here"),
            );
        }
        let out = c.output().expect("the binary runs");
        assert_eq!(
            out.status.code(),
            if cfg!(windows) { Some(0) } else { Some(4) }
        );
        // the PC's report and the "not here" object of a Mac both carry the schema of `status --json`
        let v: serde_json::Value = serde_json::from_slice(&out.stdout).expect("one JSON object");
        assert_eq!(v["schema"], "stonewave.status/1");
        return;
    }
    let out = common::stonewave()
        .args(["status", "--json"])
        .env_remove("NO_COLOR")
        .output()
        .expect("the binary runs");
    // A report could be made, so the exit code is 0 whatever the state of the machine is.
    assert!(out.status.success(), "exit {:?}", out.status.code());
    let text = String::from_utf8(out.stdout).expect("utf-8");
    assert!(
        !text.contains('\u{1b}'),
        "no colour or cursor codes: {text:?}"
    );
    assert_eq!(text.lines().count(), 1, "one line: {text:?}");
    let v: serde_json::Value = serde_json::from_str(text.trim()).expect("one JSON object");
    assert!(v.is_object());
    assert_eq!(v["schema"], "stonewave.status/1");
    for key in [
        "stonewave",
        "ts",
        "readable",
        "set_up",
        "connected",
        "daemon",
        "agent_ssh",
        "health",
    ] {
        assert!(v.get(key).is_some(), "missing {key}: {text}");
    }
}

#[test]
fn json_is_refused_where_it_means_nothing() {
    let out = common::stonewave()
        .args(["connect", "--json"])
        .output()
        .expect("the binary runs");
    assert_eq!(out.status.code(), Some(2));
}
