//! `stonewave server updates` and `stonewave server logs`, and the logs of `agent-shell`, with the real binary.
//!
//! These run on any machine, also one without `journalctl` or `apt` (a laptop): what cannot be read is said, never an error. The strict
//! checks of the unit name and the time, and the refusals of the agent shell, are checked here from the outside.

mod common;

use std::process::Output;

fn run(args: &[&str]) -> Output {
    common::stonewave()
        .args(args)
        .env("NO_COLOR", "1")
        .env_remove("SSH_ORIGINAL_COMMAND")
        .env_remove("SSH_USER_AUTH")
        .output()
        .expect("the binary runs")
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

/// Not on Linux the command is not for this machine: one calm line, exit code 4, no check runs (the whole matrix is in `not_a_server.rs`).
/// Returns true then, and the test has nothing more to look at.
fn not_here(args: &[&str]) -> bool {
    if cfg!(target_os = "linux") {
        return false;
    }
    let o = run(args);
    assert_eq!(o.status.code(), Some(4), "{args:?}");
    true
}

#[test]
fn updates_json_is_one_object_in_its_schema_and_says_it_installs_nothing() {
    if not_here(&["server", "updates", "--json"]) {
        return;
    }
    let o = run(&["server", "updates", "--json"]);
    // 0, or 1 when a security update waits (like `doctor --health`); never a refused call
    assert!(
        matches!(o.status.code(), Some(0) | Some(1)),
        "{:?}",
        o.status
    );
    let out = String::from_utf8(o.stdout).unwrap();
    assert_eq!(out.lines().count(), 1, "{out}");
    let v: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["schema"], "stonewave.updates/1");
    assert_eq!(v["installs_nothing"], true);
    for key in ["updates", "reboot", "findings", "commands", "host", "ts"] {
        assert!(v.get(key).is_some(), "{key}: {out}");
    }
    assert!(
        v["commands"]
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["run_by_stonewave"] == false)
    );
}

#[test]
fn updates_agrees_with_the_health_report_of_the_same_machine() {
    if not_here(&["server", "updates", "--json"]) {
        return;
    }
    let u: serde_json::Value =
        serde_json::from_slice(&run(&["server", "updates", "--json"]).stdout).unwrap();
    let h: serde_json::Value =
        serde_json::from_slice(&run(&["doctor", "--health", "--json"]).stdout).unwrap();
    let mut want = Vec::new();
    for c in h["checks"].as_array().unwrap() {
        if matches!(c["id"].as_str(), Some("updates" | "reboot")) {
            want.extend(c["findings"].as_array().unwrap().clone());
            assert_eq!(u[c["id"].as_str().unwrap()]["data"], c["data"]);
        }
    }
    assert_eq!(u["findings"].as_array().unwrap(), &want);
}

#[test]
fn updates_as_text_is_german_and_never_runs_what_it_shows() {
    if not_here(&["server", "updates"]) {
        return;
    }
    let o = run(&["server", "updates"]);
    let t = text(&o);
    assert!(t.contains("Es wird nichts eingespielt"), "{t}");
    assert!(!t.contains('\u{1b}'));
}

#[test]
fn logs_json_is_one_object_and_a_missing_right_is_a_sentence() {
    if not_here(&["server", "logs", "--errors", "--since", "1h", "--json"]) {
        return;
    }
    let o = run(&["server", "logs", "--errors", "--since", "1h", "--json"]);
    assert_eq!(o.status.code(), Some(0), "{}", text(&o));
    let out = String::from_utf8(o.stdout).unwrap();
    let v: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["schema"], "stonewave.logs/1");
    assert_eq!(v["errors_only"], true);
    assert_eq!(v["since"], "1h");
    assert_eq!(v["secrets_blacked_out"], false);
    let src = &v["sources"][0];
    if src["readable"] == true {
        assert!(src["lines"].as_array().unwrap().len() <= 200);
    } else {
        let why = src["reason"].as_str().unwrap();
        assert!(why.ends_with('.') && why.len() > 20, "{why}");
    }
}

#[test]
fn logs_as_text_never_fails_for_a_missing_right() {
    if not_here(&["server", "logs", "--errors"]) {
        return;
    }
    let o = run(&["server", "logs", "--errors"]);
    assert_eq!(o.status.code(), Some(0), "{}", text(&o));
    let t = text(&o);
    assert!(
        t.starts_with("Logs · Journal · letzte 1h · nur Fehler"),
        "{t}"
    );
    assert!(
        t.contains("nicht lesbar:") || t.contains("Keine Fehler") || t.lines().count() > 2,
        "{t}"
    );
}

#[test]
fn the_unit_and_the_time_are_checked_before_anything_runs() {
    for args in [
        &["server", "logs", "--since", "8d"][..],
        &["server", "logs", "--since", "0h"],
        &["server", "logs", "--since", "1h;id"],
        &["server", "logs", "--since", "1ä"],
        &["server", "logs", "--since", "ä"],
        &["server", "logs", "--since", "1€"],
        &["server", "logs", "--since", "-1h"],
        &["server", "logs", "--since"],
        &["server", "logs", "a;b"],
        &["server", "logs", "a b"],
        &["server", "logs", "$(id)"],
        &["server", "logs", "../etc"],
        &["server", "logs", "x*"],
        &["server", "logs", "nginx", "sshd"],
        &["server", "logs", "--follow"],
        &["server", "logs", "-u", "ssh"],
        &["server", "logs", "--file", "/etc/passwd"],
        &["server", "updates", "--errors"],
        &["server", "updates", "nginx"],
        &["server", "health", "--errors"],
    ] {
        let o = run(args);
        assert_eq!(o.status.code(), Some(2), "{args:?}: {}", text(&o));
        assert!(o.stdout.is_empty(), "{args:?}");
    }
}

#[test]
fn a_service_name_and_the_time_are_accepted() {
    if not_here(&["server", "logs", "nginx"]) {
        return;
    }
    for args in [
        &["server", "logs", "nginx"][..],
        &["server", "logs", "ssh.service", "--since=30m"],
        &[
            "server",
            "logs",
            "stonewaved",
            "--errors",
            "--since",
            "7d",
            "--json",
        ],
    ] {
        let o = run(args);
        assert_eq!(o.status.code(), Some(0), "{args:?}: {}", text(&o));
    }
}

#[test]
fn the_help_names_the_new_commands() {
    let o = run(&["server", "logs", "--help"]);
    assert!(o.status.success());
    let t = text(&o);
    assert!(t.contains("server logs") && t.contains("server updates") && t.contains("--since"));
}

#[cfg(target_os = "linux")]
fn agent_shell(asked: &str) -> Output {
    common::stonewave()
        .arg("agent-shell")
        .env("SSH_ORIGINAL_COMMAND", asked)
        .env_remove("SSH_USER_AUTH")
        .output()
        .expect("the binary runs")
}

#[test]
#[cfg(target_os = "linux")] // gated on Windows and macOS (exit 4); see tests/lang.rs
fn the_agent_shell_refuses_what_it_does_not_know_and_prints_no_log_line() {
    for asked in [
        "logs nginx",
        "logs /etc/shadow",
        "logs --since 7d",
        "logs; id",
        "logs && id",
        "logs | cat",
        "logs `id`",
        "logs $(id)",
        "journalctl -u ssh",
        "cat /var/log/auth.log",
        "logs",        // a certificate without the role (here: none at all)
        "logs errors", // the same
    ] {
        let o = agent_shell(asked);
        assert_eq!(o.status.code(), Some(126), "{asked:?}: {}", text(&o));
        assert!(o.stdout.is_empty(), "{asked:?}: {}", text(&o));
    }
}

// ---- SSH_USER_AUTH is the path of a file (OpenSSH ExposeAuthInfo), not the certificate itself

#[cfg(target_os = "linux")]
mod auth_file {
    use std::os::unix::fs::PermissionsExt;

    fn b64(data: &[u8]) -> String {
        const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for c in data.chunks(3) {
            let n = (u32::from(c[0]) << 16)
                | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
                | u32::from(*c.get(2).unwrap_or(&0));
            for i in 0..4 {
                if i <= c.len() {
                    out.push(T[((n >> (18 - 6 * i)) & 63) as usize] as char);
                } else {
                    out.push('=');
                }
            }
        }
        out
    }

    fn put(out: &mut Vec<u8>, s: &[u8]) {
        out.extend((s.len() as u32).to_be_bytes());
        out.extend(s);
    }

    /// The text of `SSH_USER_AUTH`'s file for a made-up ed25519 certificate (only the part up to the principals is real).
    fn auth_text(principals: &[&str]) -> String {
        let kind = "ssh-ed25519-cert-v01@openssh.com";
        let mut b = Vec::new();
        put(&mut b, kind.as_bytes());
        put(&mut b, &[7u8; 32]);
        put(&mut b, &[9u8; 32]);
        b.extend(1u64.to_be_bytes());
        b.extend(1u32.to_be_bytes());
        put(&mut b, b"made-up");
        let mut list = Vec::new();
        for p in principals {
            put(&mut list, p.as_bytes());
        }
        put(&mut b, &list);
        b.extend([0u8; 16]);
        format!("publickey {kind} {}\n", b64(&b))
    }

    fn file(dir: &std::path::Path, name: &str, text: &str) -> String {
        let p = dir.join(name);
        std::fs::write(&p, text).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
        p.to_str().unwrap().to_owned()
    }

    fn call(auth: Option<&str>, roles: &str, dir: &std::path::Path) -> (Option<i32>, String) {
        let mut c = super::common::stonewave();
        c.arg("agent-shell")
            .env("SSH_ORIGINAL_COMMAND", "logs")
            .env(
                "STONEWAVE_TEST_PRINCIPALS_FILE",
                file(dir, "principals", roles),
            )
            .env_remove("SSH_USER_AUTH");
        if let Some(a) = auth {
            c.env("SSH_USER_AUTH", a);
        }
        let o = c.output().unwrap();
        (
            o.status.code(),
            String::from_utf8_lossy(&o.stderr).into_owned(),
        )
    }

    #[test]
    fn the_certificate_is_read_from_the_file_the_variable_names() {
        let dir = std::env::temp_dir().join(format!("sw-binauth-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let good = file(&dir, "auth-good", &auth_text(&["sw.read", "sw.logs"]));
        let no_role = file(&dir, "auth-norole", &auth_text(&["sw.read"]));
        // certificate with the role, server list with the role: the role check passes. Nothing here has an audit log, so the call ends at
        // "audit log not written" (exit 1) and gives no lines; on a machine that is set up it answers (0). It is never the refusal (126).
        let (code, err) = call(Some(&good), "sw.read\nsw.logs\n", &dir);
        assert!(matches!(code, Some(0) | Some(1)), "{code:?} {err}");
        assert!(!err.contains("sw.logs"), "{err}");
        // the server's list takes the role out: refused, whatever the certificate says
        let (code, err) = call(Some(&good), "# only reading\nsw.read\n", &dir);
        assert_eq!(code, Some(126));
        assert!(err.contains("does not allow the role sw.logs"), "{err}");
        // a certificate without the role
        let (code, err) = call(Some(&no_role), "sw.read\nsw.logs\n", &dir);
        assert_eq!(code, Some(126));
        assert!(err.contains("does not carry the role sw.logs"), "{err}");
        // the content in the variable (what a wrong reader would do), a missing file, nothing at all: refused
        for bad in [
            Some(auth_text(&["sw.logs"])),
            Some("/no/such/file".to_owned()),
            None,
        ] {
            let (code, err) = call(bad.as_deref(), "sw.logs\n", &dir);
            assert_eq!(code, Some(126), "{bad:?}");
            assert!(err.contains("does not carry the role"), "{err}");
        }
        // a link is not followed
        std::os::unix::fs::symlink(&good, dir.join("link")).unwrap();
        let (code, _) = call(dir.join("link").to_str(), "sw.logs\n", &dir);
        assert_eq!(code, Some(126));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
