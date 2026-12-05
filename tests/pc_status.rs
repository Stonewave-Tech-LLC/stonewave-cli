//! `stonewave status` on a Windows PC, with the real binary: the screen and the JSON for a PC that is not connected, online, cut off by Wave,
//! stopped, and not heard from. The files of the PC are made up in a profile folder of the test (`LOCALAPPDATA`), so every PC gets the same
//! answers; what Windows says about the task `Stonewave-PC` is read for real (only read, `schtasks /Query`), so the tests accept every state
//! of the task and check the rest. The states themselves are tested with made-up task states in `src/pc_status.rs`.
#![cfg(windows)]

mod common;

use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::{SystemTime, UNIX_EPOCH};

const REF: &str = "11111111-1111-4111-8111-111111111111.22222222-2222-4222-8222-222222222222";

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// A profile folder of this test, removed again at the end. Only what the test made is removed.
struct Local(PathBuf);

impl Local {
    fn new(name: &str) -> Local {
        let dir =
            std::env::temp_dir().join(format!("stonewave-pc-status-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Local(dir)
    }

    fn server(&self) -> PathBuf {
        self.0.join("stonewave").join("server")
    }

    fn put(&self, file: &str, text: &str) {
        std::fs::create_dir_all(self.server()).unwrap();
        std::fs::write(self.server().join(file), text).unwrap();
    }

    /// `server.json`, and a secret next to it that must never be shown.
    fn enrolled(&self) {
        self.put(
            "server.json",
            &format!(
                r#"{{"server_ref":"{REF}","relay":"https://relay.example.test","company":"acme","name":"office-pc"}}"#
            ),
        );
        self.put("server.key", "SECRET-SEED-DO-NOT-SHOW");
    }

    fn tunnel(&self, state: &str, detail: &str, age: u64) {
        self.put(
            "tunnel.json",
            &format!(
                r#"{{"state":"{state}","detail":"{detail}","ts":{}}}"#,
                now() - age
            ),
        );
    }

    fn report(&self, age: u64) {
        let ts = now() - age;
        self.put(
            "health.json",
            &format!(
                r#"{{"ts":{ts},"health":{{"ts":{ts},"version":"0.5.0","checks":[{{"id":"reboot_required","level":"warn","detail":"a restart is needed to finish updates"}},{{"id":"os","level":"ok","detail":"Windows 11 · build 26300"}}],"metrics":{{"disk_free_mb":122880,"disk_total_mb":512000,"mem_available_mb":9000,"mem_total_mb":32000,"uptime_s":93600}},"units":{{}}}}}}"#
            ),
        );
    }
}

impl Drop for Local {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn run(local: &Path, args: &[&str]) -> Output {
    common::stonewave()
        .args(args)
        .env("LOCALAPPDATA", local)
        .env("NO_COLOR", "1")
        .env("TERM", "dumb")
        .stdin(std::process::Stdio::null())
        .output()
        .expect("the binary runs")
}

fn text(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn json(local: &Path, extra: &[&str]) -> (Option<i32>, serde_json::Value, String) {
    let mut args = vec!["status", "--json"];
    args.extend(extra);
    let o = run(local, &args);
    let t = text(&o);
    assert_eq!(t.lines().count(), 1, "one line: {t:?}");
    assert!(!t.contains('\u{1b}'), "no escape codes: {t:?}");
    (
        o.status.code(),
        serde_json::from_str(t.trim()).expect("one JSON object"),
        t,
    )
}

#[test]
fn a_pc_that_is_not_connected_says_so_and_how_to_connect() {
    let l = Local::new("none");
    let o = run(&l.0, &["status"]);
    assert_eq!(o.status.code(), Some(0));
    let de = text(&o);
    assert!(de.contains("noch nicht verbunden"), "{de}");
    assert!(de.contains("`stonewave connect`"), "{de}");
    assert!(
        !de.contains("Das ist ein Windows-PC"),
        "no calm sentence: {de}"
    );
    assert!(!de.contains("sudo") && !de.contains("/var/lib"), "{de}");
    for args in [
        &["status", "--lang", "en"][..],
        &["--lang", "en", "status"],
        &["server", "status", "--lang", "en"],
    ] {
        let en = text(&run(&l.0, args));
        assert!(en.contains("not connected yet"), "{args:?}: {en}");
        assert!(!en.contains("noch nicht verbunden"), "{args:?}: {en}");
    }
    let (code, v, _) = json(&l.0, &[]);
    assert_eq!(code, Some(0));
    assert_eq!(v["applicable"], true);
    assert_eq!(v["os"], "windows");
    assert_eq!(v["set_up"], false);
    assert_eq!(v["connected"], false);
    assert!(v["server"].is_null() && v["health"].is_null() && v["task"].is_null());
    // nothing was said about a thing a PC does not have as if it were fine
    assert_eq!(v["agent_ssh"]["collected"], false);
}

#[test]
fn an_online_pc_shows_everything_in_german_and_english_and_no_secret() {
    let l = Local::new("online");
    l.enrolled();
    l.tunnel("connected", "", 3 * 3600);
    l.report(20);
    let de = text(&run(&l.0, &["status"]));
    for want in [
        "office-pc · acme",
        "verbunden  seit 3 Std.",
        "Hintergrundaufgabe",
        "Letzter Bericht",
        "Festplatte 120 von 500 GB frei",
        "Speicher 9000 von 32000 MB frei",
        "Neustart: ein Neustart ist nötig, um Updates abzuschließen",
    ] {
        assert!(de.contains(want), "{want}: {de}");
    }
    for bad in [
        "SECRET",
        "restart",
        "reboot_required",
        "relay.example",
        "sudo",
    ] {
        assert!(!de.contains(bad), "{bad}: {de}");
    }
    let en = text(&run(&l.0, &["status", "--lang", "en"]));
    for want in [
        "connected  for 3 h",
        "Background task",
        "Last report",
        "disk 120 of 500 GB free",
        "reboot_required: a restart is needed to finish updates",
    ] {
        assert!(en.contains(want), "{want}: {en}");
    }
    assert!(
        !en.contains("SECRET") && !en.contains("Hintergrund"),
        "{en}"
    );

    let (code, v, raw) = json(&l.0, &[]);
    assert_eq!(code, Some(0));
    assert!(
        !raw.contains("SECRET") && !raw.contains("relay.example"),
        "{raw}"
    );
    assert_eq!(v["set_up"], true);
    assert_eq!(v["connected"], true);
    assert_eq!(v["server"]["name"], "office-pc");
    assert_eq!(v["line"]["state"], "connected");
    assert_eq!(v["health"]["metrics"]["disk_free_mb"], 122_880);
    assert!(v["health"]["metrics"]["load1"].is_null());
    // the task is read from Windows: any of its states, never invented
    assert!(
        matches!(
            v["task"]["state"].as_str(),
            Some("running" | "not_running" | "missing" | "unknown")
        ),
        "{raw}"
    );
    assert_eq!(v["task"]["name"], "Stonewave-PC");
    // the same JSON in both languages, up to the times
    let strip = |mut v: serde_json::Value| {
        fn go(v: &mut serde_json::Value) {
            match v {
                serde_json::Value::Object(m) => {
                    for k in ["ts", "age_s"] {
                        m.remove(k);
                    }
                    m.values_mut().for_each(go);
                }
                serde_json::Value::Array(a) => a.iter_mut().for_each(go),
                _ => {}
            }
        }
        go(&mut v);
        v
    };
    let (_, en_json, _) = json(&l.0, &["--lang", "en"]);
    assert_eq!(strip(v.clone()), strip(en_json));
    let o = run(&l.0, &["--lang", "en", "status", "--json"]);
    let front: serde_json::Value = serde_json::from_str(text(&o).trim()).unwrap();
    assert_eq!(strip(v), strip(front));
}

#[test]
fn a_pc_that_wave_cut_off_says_so() {
    let l = Local::new("cut");
    l.enrolled();
    l.tunnel("revoked", "Wave cut this server off", 100);
    l.put("revoked", "Wave cut this PC off at 1 (unix time).\n");
    let de = text(&run(&l.0, &["status"]));
    assert!(de.contains("von Wave getrennt"), "{de}");
    assert!(
        de.contains("`stonewave connect` verbindet den PC wieder"),
        "{de}"
    );
    let (code, v, _) = json(&l.0, &[]);
    assert_eq!(code, Some(0));
    assert_eq!(v["access_revoked"], true);
    assert_eq!(v["connected"], false);
}

#[test]
fn a_stopped_line_and_a_connecting_line_say_why_in_german() {
    let l = Local::new("stopped");
    l.enrolled();
    l.tunnel(
        "stopped",
        "the relay address in server.json is not usable",
        30,
    );
    let de = text(&run(&l.0, &["status"]));
    assert!(de.contains("angehalten"), "{de}");
    assert!(
        de.contains("die auf diesem PC gespeicherte Adresse von Wave ist nicht nutzbar"),
        "{de}"
    );
    assert!(!de.contains("relay address"), "{de}");
    // a line that is trying again
    l.tunnel("reconnecting", "timed out", 10);
    l.report(10);
    let de = text(&run(&l.0, &["status"]));
    assert!(de.contains("verbindet  keine Verbindung zu Wave"), "{de}");
    let (_, v, _) = json(&l.0, &[]);
    assert_eq!(v["connected"], false);
    assert_eq!(v["line"]["state"], "reconnecting");
}

#[test]
fn a_pc_that_was_not_heard_from_for_hours_is_not_called_connected() {
    let l = Local::new("silent");
    l.enrolled();
    l.tunnel("connected", "", 30 * 3600);
    l.report(5 * 3600);
    let de = text(&run(&l.0, &["status"]));
    assert!(de.contains("keine Meldung"), "{de}");
    assert!(!de.contains("verbunden  seit"), "{de}");
    let (_, v, _) = json(&l.0, &[]);
    assert_eq!(v["connected"], false);
}

#[test]
fn the_other_commands_are_still_gated_and_the_demo_still_runs() {
    let l = Local::new("gate");
    for args in [
        &["doctor", "--health"][..],
        &["setup", "--dry-run"],
        &["revoke", "--dry-run"],
        &["server", "updates"],
        &["server", "logs"],
    ] {
        assert_eq!(run(&l.0, args).status.code(), Some(4), "{args:?}");
    }
    assert_eq!(
        run(&l.0, &["status", "--demo", "--no-anim", "--seed", "1"])
            .status
            .code(),
        Some(0)
    );
}
