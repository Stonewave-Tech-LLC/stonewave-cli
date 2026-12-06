//! `stonewave actions` as an agent or a person sees it: the real binary, nothing contacted, nothing changed.
//! The table itself (labels, the human-only rule, the platforms against the real gates) is tested in `src/actions.rs`.

mod common;

use std::process::Output;

fn run(args: &[&str]) -> Output {
    common::stonewave()
        .args(args)
        .env_remove("NO_COLOR")
        .stdin(std::process::Stdio::null())
        .output()
        .expect("the binary runs")
}

fn json_of(args: &[&str]) -> serde_json::Value {
    let o = run(args);
    assert_eq!(o.status.code(), Some(0), "{args:?}");
    assert!(
        o.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    let text = String::from_utf8(o.stdout).expect("utf-8");
    assert_eq!(text.lines().count(), 1, "one line: {text:?}");
    assert!(!text.contains('\u{1b}'), "no escape codes: {text:?}");
    serde_json::from_str(text.trim()).expect("one JSON object")
}

fn os_name() -> &'static str {
    if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    }
}

fn action<'a>(v: &'a serde_json::Value, id: &str) -> &'a serde_json::Value {
    v["actions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == id)
        .unwrap_or_else(|| panic!("no action {id}"))
}

#[test]
fn the_json_is_one_object_with_every_action_and_the_schema() {
    let v = json_of(&["actions", "--json"]);
    assert_eq!(v["schema"], "stonewave.actions/1");
    assert_eq!(v["os"], os_name());
    assert!(v["stonewave"].is_string());
    let list = v["actions"].as_array().unwrap();
    assert!(list.len() >= 30, "{} actions", list.len());
    for a in list {
        let mut keys: Vec<&str> = a.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "agent_self",
                "area",
                "available_here",
                "command",
                "human_only",
                "human_only_group",
                "id",
                "json",
                "label_de",
                "label_en",
                "needs",
                "platforms",
                "reason",
                "risky",
                "state"
            ],
            "{a}"
        );
        // a false `available_here` always says why
        assert_eq!(
            a["available_here"].as_bool().unwrap(),
            a["reason"].is_null()
        );
    }
    assert_eq!(v["human_only_groups"].as_array().unwrap().len(), 6);
}

#[test]
fn the_json_is_the_same_in_german_and_english() {
    let de = run(&["actions", "--json"]);
    let en = run(&["actions", "--json", "--lang", "en"]);
    assert_eq!(de.stdout, en.stdout);
}

#[test]
fn what_is_available_here_follows_this_system() {
    let v = json_of(&["actions", "--json"]);
    // `status` runs on a server and on a PC, never on a Mac
    assert_eq!(
        action(&v, "this_computer.status")["available_here"],
        os_name() != "macos"
    );
    assert_eq!(
        action(&v, "this_computer.connect_pc")["available_here"],
        os_name() == "windows"
    );
    assert_eq!(
        action(&v, "this_computer.connect_server")["available_here"],
        os_name() == "linux"
    );
    // an announced area is never available, and says so
    let e = action(&v, "elara.ask");
    assert_eq!(e["available_here"], false);
    assert_eq!(e["reason"], "coming");
    assert_eq!(e["state"], "coming");
    assert!(e["command"].is_null());
    // `not_for_this_system` where a Mac has no server commands
    if os_name() == "macos" {
        assert_eq!(
            action(&v, "this_computer.status")["reason"],
            "not_for_this_system"
        );
    }
}

#[test]
fn sign_in_logout_and_agent_connect_are_for_people_and_the_read_commands_are_free() {
    let v = json_of(&["actions", "--json"]);
    for id in ["account.login", "account.logout", "agents.connect"] {
        assert_eq!(action(&v, id)["human_only"], true, "{id}");
        assert!(action(&v, id)["human_only_group"].is_string(), "{id}");
    }
    for id in ["this_computer.doctor", "overview.actions", "agents.status"] {
        assert_eq!(action(&v, id)["human_only"], false, "{id}");
        assert!(action(&v, id)["human_only_group"].is_null(), "{id}");
    }
    // the three reads an agent answers with its own key are not shown as people-only
    for id in ["account.whoami", "account.company", "agents.fleet"] {
        assert_eq!(action(&v, id)["agent_self"], true, "{id}");
        assert_eq!(action(&v, id)["human_only"], false, "{id}");
        assert!(action(&v, id)["human_only_group"].is_null(), "{id}");
    }
    assert_eq!(action(&v, "account.logout")["agent_self"], false);
    assert_eq!(action(&v, "account.logout")["risky"], true);
    assert_eq!(
        action(&v, "this_computer.status")["json"],
        "stonewave.status/1"
    );
}

#[test]
fn the_area_option_keeps_one_area_and_a_wrong_one_is_exit_2() {
    let v = json_of(&["actions", "--json", "--area", "agents"]);
    assert_eq!(v["area"], "agents");
    let list = v["actions"].as_array().unwrap();
    assert!(!list.is_empty());
    assert!(list.iter().all(|a| a["area"] == "agents"));
    let o = run(&["actions", "--area", "nope"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&o.stderr).contains("--area"));
    assert_eq!(run(&["actions", "--bogus"]).status.code(), Some(2));
}

#[test]
fn the_text_is_german_by_default_and_english_on_request_and_shows_what_is_here() {
    let de = run(&["actions"]);
    assert_eq!(de.status.code(), Some(0));
    let de = String::from_utf8(de.stdout).unwrap();
    assert!(de.contains("Was auf diesem Computer geht"), "{de}");
    assert!(de.contains("stonewave agent connect"), "{de}");
    assert!(de.contains("nur Mensch"), "{de}");
    assert!(
        !de.contains("Elara"),
        "an announced area is not offered: {de}"
    );
    assert!(!de.contains('\u{1b}'));
    let en = run(&["actions", "--lang", "en"]);
    let en = String::from_utf8(en.stdout).unwrap();
    assert!(en.contains("What works on this computer"), "{en}");
    assert!(en.contains("people only"), "{en}");
    // a Mac has no server commands in the list
    assert_eq!(
        en.contains("stonewave status --json"),
        os_name() != "macos",
        "{en}"
    );
}

#[test]
fn help_points_to_the_list_and_actions_has_its_own_help() {
    for (args, word) in [
        (&["--help"][..], "stonewave actions"),
        (&["--help", "--lang", "en"][..], "stonewave actions"),
    ] {
        let o = run(args);
        assert_eq!(o.status.code(), Some(0));
        let t = String::from_utf8(o.stdout).unwrap();
        assert!(t.contains(word), "{t}");
        assert!(t.contains("--no-input"), "{t}");
    }
    let o = run(&["actions", "--help"]);
    assert_eq!(o.status.code(), Some(0));
    assert!(
        String::from_utf8(o.stdout)
            .unwrap()
            .contains("Aufruf: stonewave actions")
    );
}
