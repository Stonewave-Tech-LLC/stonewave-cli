//! `stonewave server updates`: which updates are waiting, and does the server need a reboot. Read only.
//!
//! It is not a second check. The numbers and findings are the `updates:*` and `reboot:*` findings of `doctor --health` (the same code runs),
//! cut out and written as their own schema ([`SCHEMA`]), together with how old the package lists are. **It installs nothing and runs nothing
//! that changes the server:** an update changes the server, and that is a decision with a click in Wave (D-225). What an administrator would
//! type is shown as text, and only as text.

use serde_json::{Value, json};

use crate::health_checks::{Area, Collection, Severity, finding_json};

/// The schema name of the JSON. Changes that break readers get a new number.
pub const SCHEMA: &str = "stonewave.updates/1";

/// The two checks of `doctor --health` this report is made of.
const AREA_IDS: [&str; 2] = ["updates", "reboot"];

fn area<'a>(areas: &'a [Area], id: &str) -> Option<&'a Area> {
    areas.iter().find(|a| a.id == id)
}

fn gaps(a: &Area) -> Vec<Value> {
    a.gaps
        .iter()
        .map(|g| json!({ "what": g.what, "reason": g.reason, "needs": g.needs }))
        .collect()
}

/// What an administrator would type for a finding. Shown, never run.
fn admin_command(key: &str) -> Option<(&'static str, &'static str)> {
    match key {
        "updates:security" => Some((
            "sudo apt-get upgrade",
            "Spielt die ausstehenden Updates ein. Danach prüfen, ob ein Neustart nötig ist.",
        )),
        "updates:lists-stale" => Some((
            "sudo apt-get update",
            "Holt die Paketlisten neu, damit die Zahlen stimmen.",
        )),
        "reboot:required" => Some((
            "sudo reboot",
            "Startet den Server neu. Besser in einem Wartungsfenster.",
        )),
        _ => None,
    }
}

/// The findings of the two checks, in the order of `doctor --health`.
fn findings(areas: &[Area]) -> Vec<&crate::health_checks::Finding> {
    areas
        .iter()
        .filter(|a| AREA_IDS.contains(&a.id))
        .flat_map(|a| a.findings.iter())
        .collect()
}

/// The most severe of the two checks' findings. `high` (security updates) is what makes the exit code 1, as in `doctor --health`.
pub fn exit_code(areas: &[Area]) -> u8 {
    u8::from(findings(areas).iter().any(|f| f.severity >= Severity::High))
}

/// The report as one JSON value: [`SCHEMA`].
pub fn to_json(host: &str, root: bool, now: u64, areas: &[Area]) -> Value {
    let part = |id: &str| -> Value {
        match area(areas, id) {
            Some(a) => json!({
                "collection": a.collection().as_str(),
                "data": a.data,
                "not_collected": gaps(a),
            }),
            None => {
                json!({ "collection": Collection::NotCollected.as_str(), "data": {}, "not_collected": [] })
            }
        }
    };
    let all = findings(areas);
    let commands: Vec<Value> = all
        .iter()
        .filter_map(|f| {
            admin_command(&f.key).map(|(c, why)| {
                json!({ "for": f.key, "command": c, "why_de": why, "needs_root": true, "run_by_stonewave": false })
            })
        })
        .collect();
    json!({
        "schema": SCHEMA,
        "applicable": true,
        "stonewave": crate::VERSION,
        "host": crate::health_checks::clean(host),
        "ts": now,
        "root": root,
        // said in the data on purpose: a reader (an agent) can rely on it
        "installs_nothing": true,
        "updates": part("updates"),
        "reboot": part("reboot"),
        "findings": all.iter().map(|f| finding_json(f)).collect::<Vec<_>>(),
        "commands": commands,
        "highest": all.iter().map(|f| f.severity).max().map_or("none", Severity::as_str),
    })
}

fn days_ago(days: u64) -> String {
    match days {
        0 => "heute".to_owned(),
        1 => "gestern".to_owned(),
        d => format!("vor {d} Tagen"),
    }
}

fn count(n: u64, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

/// Plain German text for people.
pub fn to_text(host: &str, areas: &[Area]) -> String {
    let v = to_json(host, false, 0, areas);
    let mut out = format!(
        "Updates · {}\nEs wird nichts eingespielt: Dieser Befehl zeigt nur an.\n\n",
        crate::health_checks::clean(host)
    );
    let u = &v["updates"]["data"];
    let line = |label: &str, text: &str| format!("{label:<22}{text}\n");
    match (u["security"].as_u64(), u["total"].as_u64()) {
        (Some(sec), Some(total)) => {
            let names: Vec<&str> = u["security_packages"]
                .as_array()
                .map(|a| a.iter().filter_map(Value::as_str).take(6).collect())
                .unwrap_or_default();
            out.push_str(&line(
                "Sicherheits-Updates",
                &if sec == 0 {
                    "keine offen".to_owned()
                } else {
                    format!("{} offen ({})", sec, names.join(", "))
                },
            ));
            out.push_str(&line(
                "Weitere Updates",
                &if total > sec {
                    count(total - sec, "Update", "Updates")
                } else {
                    "keine".to_owned()
                },
            ));
        }
        _ => out.push_str(&line("Updates", &not_checked(&v["updates"]))),
    }
    match u["lists_age_days"].as_u64() {
        Some(d) => out.push_str(&line("Paketlisten", &format!("zuletzt {}", days_ago(d)))),
        None => out.push_str(&line("Paketlisten", "Alter nicht geprüft")),
    }
    let r = &v["reboot"]["data"];
    match r["required"].as_bool() {
        Some(true) => {
            let pk: Vec<&str> = r["packages"]
                .as_array()
                .map(|a| a.iter().filter_map(Value::as_str).take(6).collect())
                .unwrap_or_default();
            let more = if pk.is_empty() {
                String::new()
            } else {
                format!(" ({})", pk.join(", "))
            };
            out.push_str(&line("Neustart", &format!("nötig{more}")));
        }
        Some(false) => out.push_str(&line("Neustart", "nicht nötig")),
        None => out.push_str(&line("Neustart", &not_checked(&v["reboot"]))),
    }
    let cmds = v["commands"].as_array().map_or(&[][..], Vec::as_slice);
    if !cmds.is_empty() {
        out.push_str("\nWas ein Administrator tun würde (dieses Programm tut es nicht):\n");
        for c in cmds {
            out.push_str(&format!(
                "  {:<24}# {}\n",
                c["command"].as_str().unwrap_or(""),
                c["why_de"].as_str().unwrap_or("")
            ));
        }
    }
    out
}

fn not_checked(part: &Value) -> String {
    let reason = part["not_collected"][0]["reason"].as_str().unwrap_or("");
    if reason.is_empty() {
        "nicht geprüft".to_owned()
    } else {
        format!("nicht geprüft ({reason})")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doctor::Probe;
    use crate::health_checks::{collect, to_json as health_json};
    use std::collections::HashMap;
    use std::time::Duration;

    const NOW: u64 = 1_800_000_000;
    const LISTS: &str = "find /var/lib/apt/periodic/update-success-stamp /var/lib/apt/lists -maxdepth 1 -type f ( -name update-success-stamp -o -name *_Packages* -o -name *_InRelease ) -printf %T@\\n";

    /// A made-up server, the same kind of fixture the health checks are tested with.
    #[derive(Default)]
    struct Fake {
        files: HashMap<String, String>,
        cmds: HashMap<String, String>,
    }

    impl Fake {
        fn file(mut self, p: &str, t: &str) -> Self {
            self.files.insert(p.into(), t.into());
            self
        }
        fn cmd(mut self, c: &str, t: &str) -> Self {
            self.cmds.insert(c.into(), t.into());
            self
        }
    }

    impl Probe for Fake {
        fn read(&self, path: &str) -> Option<String> {
            self.files.get(path).cloned()
        }
        fn exists(&self, path: &str) -> bool {
            self.files.contains_key(path)
        }
        fn run(&self, cmd: &str, args: &[&str]) -> Option<String> {
            self.cmds.get(&format!("{cmd} {}", args.join(" "))).cloned()
        }
        fn connect(&self, _: &str, _: u16) -> std::result::Result<Duration, String> {
            Err("not asked".into())
        }
        fn env(&self, _: &str) -> Option<String> {
            None
        }
    }

    fn server(apt: &str, lists_age_days: u64, reboot: Option<&str>) -> Fake {
        let mut f = Fake::default()
            .file("/proc/self/status", "Uid:\t1000\t1000\t1000\t1000\n")
            .file("/var/lib/dpkg/status", "")
            .cmd("apt list --upgradable", apt)
            .cmd(LISTS, &(NOW - lists_age_days * 86_400).to_string());
        if let Some(pkgs) = reboot {
            f = f
                .file("/var/run/reboot-required", "")
                .file("/var/run/reboot-required.pkgs", pkgs);
        }
        f
    }

    const SEC: &str = "Listing...\nopenssl/jammy-updates,jammy-security 3.0.2 amd64 [upgradable from: 3.0.1]\ncurl/jammy-updates,jammy-security 7.81 amd64 [upgradable from: 7.80]\nvim/jammy-updates 9.0 amd64 [upgradable from: 8.9]\n";

    /// The findings of `updates` and `reboot` in the health report, as the health report writes them.
    fn health_findings(areas: &[Area]) -> Vec<Value> {
        let h = health_json("h", false, NOW, areas);
        h["checks"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| AREA_IDS.contains(&c["id"].as_str().unwrap()))
            .flat_map(|c| c["findings"].as_array().unwrap().clone())
            .collect()
    }

    #[test]
    fn the_updates_are_the_findings_of_the_health_report_word_for_word() {
        for f in [
            server(SEC, 1, Some("linux-image-6.8.0-45-generic\n")),
            server(SEC, 10, None),
            server("Listing...\n", 2, None),
            server("Listing...\n", 20, Some("")),
        ] {
            let (root, areas) = collect(&f, NOW);
            let report = to_json("h", root, NOW, &areas);
            assert_eq!(report["schema"], SCHEMA);
            assert_eq!(
                report["findings"].as_array().unwrap(),
                &health_findings(&areas),
                "{report}"
            );
            // and the numbers: the same data object of the same check
            let health = health_json("h", root, NOW, &areas);
            for id in AREA_IDS {
                let want = health["checks"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|c| c["id"] == id)
                    .unwrap();
                assert_eq!(report[id]["data"], want["data"], "{id}");
                assert_eq!(report[id]["collection"], want["collection"], "{id}");
            }
            assert_eq!(report["installs_nothing"], true);
        }
    }

    #[test]
    fn security_updates_a_pending_reboot_and_old_lists_are_shown_with_the_commands_an_admin_would_type()
     {
        let (root, areas) = collect(
            &server(SEC, 10, Some("linux-image-6.8.0-45-generic\n")),
            NOW,
        );
        let r = to_json("web-01", root, NOW, &areas);
        assert_eq!(r["updates"]["data"]["security"], 2);
        assert_eq!(r["updates"]["data"]["total"], 3);
        assert_eq!(r["updates"]["data"]["lists_age_days"], 10);
        assert_eq!(r["reboot"]["data"]["required"], true);
        let keys: Vec<&str> = r["findings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["key"].as_str().unwrap())
            .collect();
        assert_eq!(
            keys,
            ["reboot:required", "updates:security", "updates:lists-stale"]
        );
        let cmds: Vec<&str> = r["commands"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["command"].as_str().unwrap())
            .collect();
        assert_eq!(
            cmds,
            ["sudo reboot", "sudo apt-get upgrade", "sudo apt-get update"]
        );
        assert!(
            r["commands"]
                .as_array()
                .unwrap()
                .iter()
                .all(|c| c["run_by_stonewave"] == false)
        );
        assert_eq!(r["highest"], "high");
        assert_eq!(exit_code(&areas), 1);
        let t = to_text("web-01", &areas);
        for want in [
            "Es wird nichts eingespielt",
            "Sicherheits-Updates   2 offen (openssl, curl)",
            "Weitere Updates       1 Update",
            "Paketlisten           zuletzt vor 10 Tagen",
            "Neustart              nötig (linux-image-6.8.0-45-generic)",
            "sudo apt-get upgrade",
            "dieses Programm tut es nicht",
        ] {
            assert!(t.contains(want), "{want} in\n{t}");
        }
    }

    #[test]
    fn a_healthy_server_has_no_command_and_exit_code_zero() {
        let (root, areas) = collect(&server("Listing...\n", 1, None), NOW);
        let r = to_json("h", root, NOW, &areas);
        assert!(r["findings"].as_array().unwrap().is_empty());
        assert!(r["commands"].as_array().unwrap().is_empty());
        assert_eq!(r["highest"], "none");
        assert_eq!(exit_code(&areas), 0);
        let t = to_text("h", &areas);
        assert!(
            t.contains("keine offen") && t.contains("nicht nötig") && !t.contains("Administrator"),
            "{t}"
        );
    }

    #[test]
    fn what_could_not_be_read_is_not_fine_and_not_zero() {
        // no apt at all, no dpkg
        let (root, areas) = collect(
            &Fake::default().file("/proc/self/status", "Uid:\t1000\t1000\t1000\t1000\n"),
            NOW,
        );
        let r = to_json("h", root, NOW, &areas);
        assert_eq!(r["updates"]["collection"], "not_collected");
        assert!(r["updates"]["data"]["security"].is_null());
        assert_eq!(r["reboot"]["data"]["required"], Value::Null);
        assert!(!r["updates"]["not_collected"].as_array().unwrap().is_empty());
        let t = to_text("h", &areas);
        assert!(
            t.contains("nicht geprüft") && !t.contains("keine offen"),
            "{t}"
        );
    }

    #[test]
    fn the_program_never_runs_anything_for_updates_itself() {
        // the module only reads the findings; it has no probe and no command of its own
        let source = include_str!("updates.rs");
        let production = source.split("#[cfg(test)]").next().unwrap();
        for word in [
            "Command::new",
            ".run(",
            ".run_slow(",
            ".run_checked(",
            "std::process",
        ] {
            assert!(!production.contains(word), "{word}");
        }
    }
}
