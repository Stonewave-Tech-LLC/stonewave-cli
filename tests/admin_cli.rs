//! The `admin` commands as a script or an agent meets them: the real binary, a temporary home folder, nothing from this machine's real
//! configuration. None of these tests runs `ssh-keygen`, reads a key or touches the trust list of a server: they are about who is let in.

mod common;

use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

use serde_json::Value;

/// A key of an agent, made up for this file; the program must refuse before it ever matters.
const AGENT_KEY: &str = "wak_00000000-0000-4000-8000-0000000000bb_testKeyOnlyTestKeyOnly";

struct Home(PathBuf);

impl Home {
    fn new() -> Home {
        static N: AtomicU32 = AtomicU32::new(0);
        let p = std::env::temp_dir().join(format!(
            "swadmincli-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&p).unwrap();
        Home(p)
    }

    fn command(&self) -> Command {
        let mut c = common::stonewave();
        c.env("HOME", &self.0)
            .env("USERPROFILE", &self.0)
            .env("APPDATA", self.0.join("roaming"))
            .env("LOCALAPPDATA", self.0.join("local"))
            .env("XDG_CONFIG_HOME", self.0.join("xdg"))
            .env("STONEWAVE_KEYCHAIN", "off")
            .env("STONEWAVE_NO_ANIM", "1")
            .env_remove("NO_COLOR")
            .env_remove("WAVE_AGENT_KEY");
        c
    }

    /// Everything the program wrote under this home (nothing, in these tests).
    fn files(&self) -> usize {
        fn count(p: &std::path::Path) -> usize {
            std::fs::read_dir(p).map_or(0, |d| {
                d.flatten()
                    .map(|e| {
                        if e.path().is_dir() {
                            count(&e.path())
                        } else {
                            1
                        }
                    })
                    .sum()
            })
        }
        count(&self.0)
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn json_of(o: &Output) -> Value {
    serde_json::from_str(out(o).trim()).unwrap_or_else(|e| panic!("{e}: {}", out(o)))
}

/// Every `admin` line of the table, as an agent would send it.
const LINES: [(&[&str], &str); 6] = [
    (&["admin", "init", "--json"], "this_computer.admin_init"),
    (
        &[
            "admin",
            "sign",
            "--key",
            "agent.pub",
            "--principal",
            "sw.logs",
            "--json",
        ],
        "this_computer.admin_sign",
    ),
    (
        &["admin", "trust", "admin.pub", "--json"],
        "this_computer.admin_trust",
    ),
    (
        &["admin", "untrust", "SHA256:AAAA", "--json"],
        "this_computer.admin_untrust",
    ),
    (&["admin", "list", "--json"], "this_computer.admin_list"),
    (
        &[
            "admin",
            "revoke-cert",
            "7",
            "--key",
            "SHA256:AAAA",
            "--json",
        ],
        "this_computer.admin_revoke_cert",
    ),
];

#[test]
fn an_agent_is_refused_every_admin_command_and_nothing_is_written() {
    let home = Home::new();
    for (argv, action) in LINES {
        for via_flag in [false, true] {
            let mut c = home.command();
            if via_flag {
                c.env("MY_AGENT_KEY", AGENT_KEY)
                    .args(["--key-env", "MY_AGENT_KEY"]);
            } else {
                c.env("WAVE_AGENT_KEY", AGENT_KEY);
            }
            let o = c.args(["--lang", "en"]).args(argv).output().unwrap();
            assert_eq!(o.status.code(), Some(4), "{argv:?}: {}", err(&o));
            let v = json_of(&o);
            assert_eq!(v["schema"], "stonewave.error/1", "{argv:?}");
            assert_eq!(v["reason"], "human_only", "{argv:?}");
            // a line whose values differ from the table's placeholders is "not in the table", and refused all the same
            assert!(
                v["action"] == action || v["action"].is_null(),
                "{argv:?}: {v}"
            );
            assert!(!out(&o).contains("wak_") && !err(&o).contains("wak_"));
        }
    }
    assert_eq!(home.files(), 0, "an agent leaves no file behind");
}

#[test]
fn an_unknown_admin_word_is_refused_in_agent_mode_too() {
    let home = Home::new();
    let o = home
        .command()
        .env("WAVE_AGENT_KEY", AGENT_KEY)
        .args(["--lang", "en", "admin", "elevate", "--json"])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(4), "{}", err(&o));
    assert_eq!(home.files(), 0);
}

#[test]
fn signing_and_making_the_key_need_a_person_at_a_terminal() {
    let home = Home::new();
    for argv in [
        vec!["admin", "init", "--no-input"],
        vec![
            "admin",
            "sign",
            "--key",
            "agent.pub",
            "--principal",
            "sw.logs",
            "--no-input",
        ],
        // stdin of a test is not a terminal
        vec!["admin", "init"],
        vec![
            "admin",
            "sign",
            "--key",
            "agent.pub",
            "--principal",
            "sw.logs",
        ],
    ] {
        let o = home
            .command()
            .args(["--lang", "en"])
            .args(&argv)
            .output()
            .unwrap();
        assert_eq!(o.status.code(), Some(2), "{argv:?}: {}", err(&o));
        assert!(out(&o).is_empty(), "{argv:?}: {}", out(&o));
        assert!(err(&o).contains("person"), "{argv:?}: {}", err(&o));
    }
    // as JSON, one object that says why
    let o = home
        .command()
        .args(["--lang", "en", "admin", "init", "--json", "--no-input"])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(2));
    let v = json_of(&o);
    assert_eq!(v["schema"], "stonewave.error/1");
    assert_eq!(v["error"], "needs_terminal");
    assert_eq!(home.files(), 0, "nothing was made");
}

#[test]
fn a_right_that_may_never_be_signed_is_refused_before_anything_else() {
    let home = Home::new();
    for p in [
        "sw.elevate",
        "sw.shell",
        "sw.elevate@systemd:caddy.service",
        "sw.root",
        "sw.restart@",
    ] {
        let o = home
            .command()
            .args(["--lang", "en", "admin", "sign", "--key", "agent.pub"])
            .args(["--principal", "sw.read", "--principal", p])
            .output()
            .unwrap();
        assert_eq!(o.status.code(), Some(2), "{p}: {}", err(&o));
        assert!(out(&o).is_empty());
        assert!(err(&o).contains(p), "{p}: {}", err(&o));
    }
    // the hour is a hard cap
    for v in ["61m", "2h", "3601s", "1h1s", "0", "-5m"] {
        let o = home
            .command()
            .args(["--lang", "en", "admin", "sign", "--key", "agent.pub"])
            .args(["--principal", "sw.read", "--valid", v])
            .output()
            .unwrap();
        assert_eq!(o.status.code(), Some(2), "{v}: {}", err(&o));
    }
    assert_eq!(home.files(), 0);
}

#[test]
fn the_help_says_what_the_commands_are_and_what_they_cannot_do() {
    let home = Home::new();
    let o = home
        .command()
        .args(["--lang", "en", "admin", "--help"])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(0));
    let t = out(&o);
    assert!(t.contains("Usage: stonewave admin"), "{t}");
    for word in ["init", "sign", "trust", "untrust", "list", "revoke-cert"] {
        assert!(t.contains(word), "{word}: {t}");
    }
    let o = home
        .command()
        .args(["--lang", "en", "admin", "sign", "--help"])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(0));
    let t = out(&o);
    for flag in ["--key", "--principal", "--valid", "--identity", "--out"] {
        assert!(t.contains(flag), "{flag}: {t}");
    }
    assert!(t.contains("1h at most"), "{t}");
    let o = home
        .command()
        .args(["--lang", "de", "admin", "--help"])
        .output()
        .unwrap();
    assert!(out(&o).contains("Aufruf: stonewave admin"), "{}", out(&o));
    assert_eq!(home.files(), 0);
}

#[test]
fn the_server_commands_need_a_complete_command_line() {
    let home = Home::new();
    for argv in [
        vec!["admin", "trust"],
        vec!["admin", "untrust"],
        vec!["admin", "revoke-cert"],
        vec!["admin", "revoke-cert", "12"],
        vec!["admin", "list", "extra"],
        vec!["admin", "nothing"],
    ] {
        let o = home
            .command()
            .args(["--lang", "en"])
            .args(&argv)
            .output()
            .unwrap();
        assert_eq!(o.status.code(), Some(2), "{argv:?}: {}", err(&o));
    }
    assert_eq!(home.files(), 0);
}

/// The commands for a server say plainly that they are not for this machine, without reading a thing of it. (On Linux they would read the
/// real trust list when run as root, so this runs elsewhere only.)
#[cfg(not(target_os = "linux"))]
#[test]
fn the_server_commands_are_not_for_a_pc_or_a_mac() {
    let home = Home::new();
    for argv in [
        vec!["admin", "list", "--json"],
        vec!["admin", "trust", "admin.pub", "--json", "--dry-run"],
        vec!["admin", "untrust", "SHA256:AAAA", "--json", "--dry-run"],
        vec![
            "admin",
            "revoke-cert",
            "7",
            "--key",
            "SHA256:AAAA",
            "--json",
        ],
    ] {
        let o = home
            .command()
            .args(["--lang", "en"])
            .args(&argv)
            .output()
            .unwrap();
        assert_eq!(o.status.code(), Some(4), "{argv:?}: {}", err(&o));
        let v = json_of(&o);
        assert_eq!(v["applicable"], false, "{argv:?}");
    }
    assert_eq!(home.files(), 0);
}
