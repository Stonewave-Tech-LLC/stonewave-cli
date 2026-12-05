//! The health report of a Windows PC: what the daemon of a PC sends to Wave once a minute (`{"t":"health","v":<this>}`), and keeps in `health.json`.
//!
//! It has the shape of the report of a Linux server (`health.rs`), because Wave rebuilds every frame field by field (relay/protocol.ts,
//! `parseUp`/`health`) and keeps only what it knows:
//!
//! * `metrics`: only `disk_free_mb`, `disk_total_mb`, `mem_available_mb`, `mem_total_mb`, `load1`, `uptime_s`, `updates` survive. A PC has no
//!   load average and no list of pending updates, so those two are left out, never faked. A value that cannot be read is left out too.
//! * `units` keeps only `stonewave-sshd` and `sshd`; a PC has neither, so it is empty. That the background task runs is a check (`task`).
//! * `checks`: at most 20, each `id` matches `^[a-z_]{1,24}$`, each `detail` is at most 200 characters.
//! * `version` matches `^[0-9A-Za-z.+-]{1,24}$`.
//!
//! The values come from a few Windows functions (`pc_doctor::sys`): memory (`GlobalMemoryStatusEx`), uptime (`GetTickCount64`), the disk
//! (`GetDiskFreeSpaceExW`) and the two registry keys of a pending restart. No file name, process list or log line is ever in it.

use serde_json::{Map, Value, json};

use crate::doctor::{self, Def, Level, Probe};
use crate::pc_doctor::{HEALTH_EXTRA, PC_CHECKS};

/// The most characters of a check's detail that Wave keeps.
pub const MAX_DETAIL: usize = 200;
/// The most checks in one frame.
pub const MAX_CHECKS: usize = 20;

fn level(l: Level) -> &'static str {
    match l {
        Level::Ok => "ok",
        Level::Warn => "warn",
        Level::Fail => "fail",
        Level::Info => "info",
    }
}

/// At most [`MAX_DETAIL`] characters (never cuts inside a character).
fn clip(s: &str) -> String {
    s.chars().take(MAX_DETAIL).collect()
}

/// The checks of the report: the checks of `stonewave doctor` on a PC (which include `task`) and `reboot_required`.
fn defs() -> Vec<Def> {
    PC_CHECKS
        .iter()
        .chain(HEALTH_EXTRA.iter())
        .copied()
        .collect()
}

/// The report as a JSON value. What cannot be read is left out, never guessed.
pub fn report(p: &dyn Probe, ts: u64) -> Value {
    let checks: Vec<Value> = doctor::run_defs(p, &defs())
        .into_iter()
        .take(MAX_CHECKS)
        .map(|c| json!({ "id": c.id, "level": level(c.level), "detail": clip(&c.detail) }))
        .collect();
    let drive = p.env("LOCALAPPDATA");
    let mut metrics = Map::new();
    let mut put = |k: &str, v: Option<u64>| {
        if let Some(v) = v {
            metrics.insert(k.to_owned(), v.into());
        }
    };
    put("disk_free_mb", drive.as_deref().and_then(|d| p.free_mb(d)));
    put(
        "disk_total_mb",
        drive.as_deref().and_then(|d| p.total_mb(d)),
    );
    let mem = p.memory_mb();
    put("mem_available_mb", mem.map(|m| m.0));
    put("mem_total_mb", mem.map(|m| m.1));
    put("uptime_s", p.uptime_s());
    json!({
        "ts": ts,
        "version": crate::VERSION,
        "checks": checks,
        "metrics": metrics,
        "units": {},
    })
}

/// The report of this PC as JSON text (the `v` of a health frame).
pub fn report_text(ts: u64) -> String {
    report(&doctor::SYSTEM, ts).to_string()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::pc_doctor::WinVersion;
    use crate::relay::Up;

    /// A made-up PC that is enrolled, has its task and is online.
    struct Pc {
        task_exists: bool,
        reboot: Option<bool>,
    }

    impl Probe for Pc {
        fn read(&self, path: &str) -> Option<String> {
            if path.ends_with("server.json") {
                return Some(
                    r#"{"server_ref":"11111111-1111-4111-8111-111111111111.22222222-2222-4222-8222-222222222222","relay":"https://relay.example.test","company":"c","name":"office-pc"}"#
                        .to_owned(),
                );
            }
            if path.ends_with("health.json") {
                return Some(r#"{"ts":1000,"health":{}}"#.to_owned());
            }
            None
        }
        fn exists(&self, path: &str) -> bool {
            path.ends_with("server.json")
        }
        fn run(&self, _: &str, _: &[&str]) -> Option<String> {
            None
        }
        fn run_checked(&self, cmd: &str, _: &[&str]) -> Option<doctor::Ran> {
            assert_eq!(cmd, "schtasks");
            Some(doctor::Ran {
                code: Some(i32::from(!self.task_exists)),
                stdout: String::new(),
                stderr: String::new(),
            })
        }
        fn connect(&self, _: &str, _: u16) -> Result<Duration, String> {
            Ok(Duration::from_millis(12))
        }
        fn env(&self, name: &str) -> Option<String> {
            (name == "LOCALAPPDATA").then(|| "C:\\Users\\ada\\AppData\\Local".to_owned())
        }
        fn windows_version(&self) -> Option<WinVersion> {
            Some(WinVersion {
                major: 10,
                minor: 0,
                build: 26300,
            })
        }
        fn cpu_arch(&self) -> String {
            "x86_64".to_owned()
        }
        fn system_file_exists(&self, _: &str) -> Option<bool> {
            Some(true)
        }
        fn free_mb(&self, _: &str) -> Option<u64> {
            Some(120_000)
        }
        fn total_mb(&self, _: &str) -> Option<u64> {
            Some(500_000)
        }
        fn memory_mb(&self) -> Option<(u64, u64)> {
            Some((9_000, 32_000))
        }
        fn uptime_s(&self) -> Option<u64> {
            Some(86_400)
        }
        fn reboot_pending(&self) -> Option<bool> {
            self.reboot
        }
        fn now_secs(&self) -> u64 {
            1030
        }
    }

    fn pc() -> Pc {
        Pc {
            task_exists: true,
            reboot: Some(false),
        }
    }

    // ---- the rules of Wave, written down as a test.
    //
    // Wave rebuilds a health frame field by field (wave-corporate, wave-api `relay/protocol.ts`, relayed by Captain Wave on 05.12.2026;
    // the CLI team has not read that code):
    //   * the frame is `{"t":"health","v":{...}}`; a wrong type is `400 bad_frame`
    //   * metrics survive only under the names `disk_free_mb, disk_total_mb, mem_available_mb, mem_total_mb, load1, uptime_s, updates`
    //     (this PC sends no `load1` and no `updates`)
    //   * units survive only as `stonewave-sshd` / `sshd` (a PC sends none)
    //   * check ids match `^[a-z_]{1,24}$`, at most 20 checks, detail at most 200 characters
    //   * `version` matches `^[0-9A-Za-z.+-]{1,24}$`
    //   * at most one frame per 20 seconds (the daemon sends one a minute)

    fn id_ok(id: &str) -> bool {
        (1..=24).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
    }

    fn version_ok(v: &str) -> bool {
        (1..=24).contains(&v.len())
            && v.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'-'))
    }

    /// Everything Wave checks, on a frame as it goes on the wire. Returns what is wrong, empty when the frame passes.
    fn wave_complaints(line: &str) -> Vec<String> {
        let mut bad = Vec::new();
        let Ok(frame) = serde_json::from_str::<Value>(line) else {
            return vec!["not JSON".into()];
        };
        if frame["t"] != "health" {
            bad.push("t is not health".to_owned());
        }
        let v = &frame["v"];
        if !v["version"].as_str().is_some_and(version_ok) {
            bad.push(format!("version: {}", v["version"]));
        }
        if !v["ts"].is_u64() {
            bad.push("ts is not a number".to_owned());
        }
        match v["checks"].as_array() {
            None => bad.push("checks is not a list".to_owned()),
            Some(checks) => {
                if checks.len() > 20 {
                    bad.push(format!("{} checks", checks.len()));
                }
                for c in checks {
                    if !c["id"].as_str().is_some_and(id_ok) {
                        bad.push(format!("id: {}", c["id"]));
                    }
                    if !["ok", "warn", "fail", "info"].contains(&c["level"].as_str().unwrap_or(""))
                    {
                        bad.push(format!("level: {}", c["level"]));
                    }
                    match c["detail"].as_str() {
                        Some(d) if d.chars().count() <= 200 => {}
                        other => bad.push(format!("detail: {other:?}")),
                    }
                }
            }
        }
        const KNOWN: [&str; 7] = [
            "disk_free_mb",
            "disk_total_mb",
            "mem_available_mb",
            "mem_total_mb",
            "load1",
            "uptime_s",
            "updates",
        ];
        match v["metrics"].as_object() {
            None => bad.push("metrics is not an object".to_owned()),
            Some(m) => {
                for (k, val) in m {
                    if !KNOWN.contains(&k.as_str()) {
                        bad.push(format!("metric {k} would be dropped"));
                    }
                    if !val.is_number() {
                        bad.push(format!("metric {k} is not a number"));
                    }
                }
            }
        }
        match v["units"].as_object() {
            None => bad.push("units is not an object".to_owned()),
            Some(u) => {
                for k in u.keys() {
                    if !["stonewave-sshd", "sshd"].contains(&k.as_str()) {
                        bad.push(format!("unit {k} would be dropped"));
                    }
                }
            }
        }
        bad
    }

    /// The frame as the tunnel puts it on the wire.
    fn frame(p: &dyn Probe) -> String {
        Up::Health(report(p, 1000).to_string()).line()
    }

    #[test]
    fn a_real_pc_health_frame_passes_the_rules_of_wave() {
        let line = frame(&pc());
        println!("{line}");
        assert_eq!(wave_complaints(&line), Vec::<String>::new(), "{line}");
        let v: Value = serde_json::from_str(&line).unwrap();
        let ids: Vec<&str> = v["v"]["checks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["id"].as_str().unwrap())
            .collect();
        assert_eq!(
            ids,
            [
                "os",
                "arch",
                "curl",
                "outbound",
                "disk",
                "connected",
                "task",
                "reboot_required"
            ]
        );
        // exactly the metrics a PC has: no load, no updates
        let mut keys: Vec<&str> = v["v"]["metrics"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "disk_free_mb",
                "disk_total_mb",
                "mem_available_mb",
                "mem_total_mb",
                "uptime_s"
            ]
        );
        assert_eq!(v["v"]["metrics"]["mem_total_mb"], 32_000);
        assert_eq!(v["v"]["metrics"]["uptime_s"], 86_400);
        assert_eq!(v["v"]["units"], json!({}));
        // the task check says it runs
        let task = v["v"]["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == "task")
            .unwrap();
        assert_eq!(task["level"], "ok");
    }

    #[test]
    fn the_frame_checker_really_complains_about_what_wave_would_not_take() {
        // guard for the test above: a checker that accepts everything proves nothing
        let bad = r#"{"t":"health","v":{"ts":1,"version":"0.6.0 beta!","checks":[{"id":"Reboot-Required","level":"ok","detail":"x"}],"metrics":{"load1":0.1,"cpu_temp":3,"updates":"5"},"units":{"task":true}}}"#;
        let complaints = wave_complaints(bad).join(" | ");
        for expected in [
            "version",
            "id:",
            "cpu_temp",
            "updates is not a number",
            "unit task",
        ] {
            assert!(complaints.contains(expected), "{expected}: {complaints}");
        }
        let long = json!({"t":"health","v":{"ts":1,"version":"1","metrics":{},"units":{},
            "checks": (0..21).map(|_| json!({"id":"a","level":"ok","detail":"é".repeat(201)})).collect::<Vec<_>>()}});
        let complaints = wave_complaints(&long.to_string()).join(" | ");
        assert!(
            complaints.contains("21 checks") && complaints.contains("detail"),
            "{complaints}"
        );
    }

    #[test]
    fn what_cannot_be_read_is_left_out_not_guessed() {
        struct Blind;
        impl Probe for Blind {
            fn read(&self, _: &str) -> Option<String> {
                None
            }
            fn exists(&self, _: &str) -> bool {
                false
            }
            fn run(&self, _: &str, _: &[&str]) -> Option<String> {
                None
            }
            fn connect(&self, _: &str, _: u16) -> Result<Duration, String> {
                Err("timed out".into())
            }
            fn env(&self, _: &str) -> Option<String> {
                None
            }
        }
        let line = frame(&Blind);
        assert_eq!(wave_complaints(&line), Vec::<String>::new(), "{line}");
        let v: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(v["v"]["metrics"], json!({}));
        assert!(!line.contains("null"), "{line}");
        let reboot = v["v"]["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == "reboot_required")
            .unwrap();
        assert_eq!(reboot["level"], "info");
    }

    #[test]
    fn a_missing_task_and_a_pending_restart_show_as_checks() {
        let line = frame(&Pc {
            task_exists: false,
            reboot: Some(true),
        });
        assert_eq!(wave_complaints(&line), Vec::<String>::new(), "{line}");
        let v: Value = serde_json::from_str(&line).unwrap();
        let by = |id: &str| {
            v["v"]["checks"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["id"] == id)
                .unwrap()
                .clone()
        };
        assert_eq!(by("task")["level"], "warn");
        assert!(by("task")["detail"].as_str().unwrap().contains("missing"));
        assert_eq!(by("reboot_required")["level"], "warn");
    }

    #[test]
    fn a_long_detail_is_cut_to_200_characters() {
        assert_eq!(clip(&"ü".repeat(500)).chars().count(), 200);
        assert_eq!(clip("short"), "short");
    }

    #[test]
    fn the_frame_holds_no_path_user_or_secret() {
        let line = frame(&pc()).to_lowercase();
        for bad in [
            "ada",
            "appdata",
            "users\\",
            "token",
            "secret",
            "key",
            "11111111-1111",
        ] {
            assert!(!line.contains(bad), "{bad}: {line}");
        }
    }
}
