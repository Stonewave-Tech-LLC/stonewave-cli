//! `stonewave server updates` on a Windows PC ("PC mode"): does Windows wait for a restart? Read only.
//!
//! That is all a PC can say without a COM interface and without asking for rights: the two registry keys Windows Update and servicing
//! create when they wait for a restart ([`crate::doctor::Probe::reboot_pending`], the same answer `doctor` gives the daemon's report). What
//! updates are pending is **not collected**: Windows Update looks after them, and this program does not guess. The JSON is the object of
//! Linux (`stonewave.updates/1`, `installs_nothing: true`) with `"os": "windows"`; the apt areas say "not collected" and why
//! (`docs/json.md`, rule 7). Nothing is installed and no command for an administrator is suggested: the text points to the settings page of
//! Windows Update.

use serde_json::{Value, json};

use crate::doctor::Probe;
use crate::lang::Lang;

/// The schema name: the one of Linux.
pub const SCHEMA: &str = crate::updates::SCHEMA;

/// Why the pending updates are not collected (English, it is in the JSON; the text says it in German).
const WINDOWS_UPDATE_REASON: &str = "Windows Update looks after the updates (Settings, Windows Update); this program does not read what is pending";
/// Why the answer about the restart may be missing.
const REBOOT_UNKNOWN_REASON: &str = "Windows did not say whether a restart is needed";

/// What this PC says about the restart: `Some(true)` when Windows waits for one, `None` when it did not say.
pub fn reboot_pending(p: &dyn Probe) -> Option<bool> {
    p.reboot_pending()
}

/// The object of `server updates --json` on a PC.
pub fn to_json(host: &str, now: u64, reboot: Option<bool>) -> Value {
    let (reboot_part, findings) = match reboot {
        Some(required) => (
            json!({
                "collection": "collected",
                "data": { "required": required },
                "not_collected": [],
            }),
            if required {
                vec![json!({
                    "key": "reboot:required",
                    "severity": "medium",
                    "severity_de": "mittel",
                    "title": "Restart after updates pending",
                    "location": "host · Windows",
                    "description": "Windows Update or the component store waits for a restart to finish updates.",
                    "recommendation": "Restart Windows when it suits you, after saving your work.",
                    "trust": "measured",
                    "source": { "registry": "HKLM\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion (WindowsUpdate\\Auto Update\\RebootRequired, Component Based Servicing\\RebootPending)" },
                    "evidence": [],
                })]
            } else {
                Vec::new()
            },
        ),
        None => (
            json!({
                "collection": "not_collected",
                "data": {},
                "not_collected": [{ "what": "reboot", "reason": REBOOT_UNKNOWN_REASON, "needs": null }],
            }),
            Vec::new(),
        ),
    };
    json!({
        "schema": SCHEMA,
        "applicable": true,
        "os": "windows",
        "stonewave": crate::VERSION,
        "host": crate::health_checks::clean(host),
        "ts": now,
        // said in the data on purpose: a reader (an agent) can rely on it
        "installs_nothing": true,
        "updates": {
            "collection": "not_collected",
            "data": {},
            "not_collected": [{ "what": "windows_update", "reason": WINDOWS_UPDATE_REASON, "needs": null }],
        },
        "reboot": reboot_part,
        "findings": findings,
        // nothing for an administrator to type on a PC
        "commands": [],
        "highest": if reboot == Some(true) { "medium" } else { "none" },
    })
}

/// The exit code: the same as on Linux (1 only for a finding of `high` or worse, which a PC has none of). A restart that is needed is a
/// hint, not a failure.
pub fn exit_code(_reboot: Option<bool>) -> u8 {
    0
}

/// The text for people, in German or English.
pub fn to_text(host: &str, reboot: Option<bool>, lang: Lang) -> String {
    let line = |label: &str, text: &str| format!("{label:<22}{text}\n");
    let mut out = format!(
        "Updates · {}\n{}\n\n",
        crate::health_checks::clean(host),
        lang.pick(
            "Es wird nichts eingespielt: Dieser Befehl zeigt nur an.",
            "Nothing is installed: this command only shows."
        )
    );
    out.push_str(&line(
        lang.pick("Windows-Updates", "Windows updates"),
        lang.pick(
            "nicht gelesen: Windows Update kümmert sich darum (Einstellungen, Windows Update)",
            "not read: Windows Update looks after them (Settings, Windows Update)",
        ),
    ));
    out.push_str(&line(
        lang.pick("Neustart nötig", "Restart needed"),
        match (reboot, lang) {
            (Some(true), Lang::De) => "ja",
            (Some(true), Lang::En) => "yes",
            (Some(false), Lang::De) => "nein",
            (Some(false), Lang::En) => "no",
            (None, Lang::De) => "nicht geprüft (Windows hat es nicht gesagt)",
            (None, Lang::En) => "not checked (Windows did not say)",
        },
    ));
    if reboot == Some(true) {
        out.push('\n');
        out.push_str(lang.pick(
            "Starte Windows neu, wenn es dir passt, und speichere vorher deine Arbeit.\n",
            "Restart Windows when it suits you, and save your work first.\n",
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A made-up PC: what Windows says about the restart.
    struct Pc(Option<bool>);

    impl Probe for Pc {
        fn read(&self, _: &str) -> Option<String> {
            None
        }
        fn exists(&self, _: &str) -> bool {
            false
        }
        fn run(&self, _: &str, _: &[&str]) -> Option<String> {
            None
        }
        fn connect(&self, _: &str, _: u16) -> Result<std::time::Duration, String> {
            Err("no".into())
        }
        fn env(&self, _: &str) -> Option<String> {
            None
        }
        fn reboot_pending(&self) -> Option<bool> {
            self.0
        }
    }

    #[test]
    fn the_restart_is_what_the_probe_says() {
        for answer in [Some(true), Some(false), None] {
            assert_eq!(reboot_pending(&Pc(answer)), answer);
        }
    }

    #[test]
    fn the_json_is_the_linux_object_with_os_and_not_collected_where_a_pc_has_nothing() {
        let yes = to_json("office-pc", 100, Some(true));
        assert_eq!(yes["schema"], "stonewave.updates/1");
        assert_eq!(yes["applicable"], true);
        assert_eq!(yes["os"], "windows");
        assert_eq!(yes["installs_nothing"], true);
        assert_eq!(yes["ts"], 100);
        assert_eq!(yes["host"], "office-pc");
        assert_eq!(yes["updates"]["collection"], "not_collected");
        assert_eq!(yes["updates"]["not_collected"][0]["what"], "windows_update");
        assert!(
            yes["updates"]["not_collected"][0]["reason"]
                .as_str()
                .unwrap()
                .contains("Windows Update looks after")
        );
        assert_eq!(yes["reboot"]["collection"], "collected");
        assert_eq!(yes["reboot"]["data"]["required"], true);
        assert_eq!(yes["findings"][0]["key"], "reboot:required");
        assert_eq!(yes["highest"], "medium");
        // no administrator command, nothing that is run for you
        assert_eq!(yes["commands"].as_array().unwrap().len(), 0);
        let no = to_json("office-pc", 100, Some(false));
        assert_eq!(no["reboot"]["data"]["required"], false);
        assert_eq!(no["findings"].as_array().unwrap().len(), 0);
        assert_eq!(no["highest"], "none");
        let unknown = to_json("office-pc", 100, None);
        assert_eq!(unknown["reboot"]["collection"], "not_collected");
        assert!(unknown["reboot"]["data"].as_object().unwrap().is_empty());
        assert_eq!(unknown["reboot"]["not_collected"][0]["what"], "reboot");
        // the same keys as the object of Linux
        let linux_keys = [
            "schema",
            "applicable",
            "stonewave",
            "host",
            "ts",
            "installs_nothing",
            "updates",
            "reboot",
            "findings",
            "commands",
            "highest",
        ];
        for k in linux_keys {
            assert!(yes.get(k).is_some(), "{k}");
        }
        // no secret, no path, one line
        let s = yes.to_string();
        assert!(
            !s.contains('\n') && !s.contains("sudo") && !s.contains("apt"),
            "{s}"
        );
    }

    #[test]
    fn the_text_says_yes_or_no_and_points_to_windows_update() {
        for (r, de, en) in [
            (
                Some(true),
                "Neustart nötig        ja",
                "Restart needed        yes",
            ),
            (
                Some(false),
                "Neustart nötig        nein",
                "Restart needed        no",
            ),
            (None, "nicht geprüft", "not checked"),
        ] {
            let d = to_text("pc", r, Lang::De);
            let e = to_text("pc", r, Lang::En);
            assert!(d.contains(de), "{d}");
            assert!(e.contains(en), "{e}");
            assert!(
                d.contains("Es wird nichts eingespielt")
                    && d.contains("Windows Update kümmert sich darum"),
                "{d}"
            );
            assert!(
                e.contains("Nothing is installed") && e.contains("Windows Update looks after them"),
                "{e}"
            );
            for bad in ["sudo", "apt", "Paketlisten", "Package lists", "admin"] {
                assert!(!d.contains(bad) && !e.contains(bad), "{bad}");
            }
            assert_eq!(d.contains("Starte Windows neu"), r == Some(true));
            assert_eq!(e.contains("Restart Windows when"), r == Some(true));
        }
    }

    #[test]
    fn the_exit_code_is_zero_whatever_windows_says() {
        for r in [Some(true), Some(false), None] {
            assert_eq!(exit_code(r), 0);
        }
    }
}
