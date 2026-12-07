//! `stonewave server updates` and `stonewave server logs`, and the logs of `agent-shell`, with the real binary.
//!
//! These run on any machine, also one without `journalctl` or `apt` (a laptop): what cannot be read is said, never an error. The strict
//! checks of the unit name and the time, and the refusals of the agent shell, are checked here from the outside. On a Windows PC the two
//! commands read the PC's own files and ask Windows about a restart; their tests are at the end of this file (`on_a_windows_pc`), and the
//! profile folder is always a made-up one, never the real profile of whoever runs the tests.

mod common;

use std::process::Output;

/// A profile folder with nothing in it: where a Windows PC looks for its files.
fn empty_profile() -> std::path::PathBuf {
    std::env::temp_dir().join("stonewave-test-no-pc-here")
}

fn run(args: &[&str]) -> Output {
    run_in(args, &empty_profile())
}

fn run_in(args: &[&str], local: &std::path::Path) -> Output {
    common::stonewave()
        .args(args)
        .env("NO_COLOR", "1")
        .env("LOCALAPPDATA", local)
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
/// Returns true then, and the test has nothing more to look at. A Windows PC answers these two commands in its own way (see
/// `on_a_windows_pc` below), so the Linux-shaped checks have nothing to look at there either.
fn not_here(args: &[&str]) -> bool {
    if cfg!(target_os = "linux") {
        return false;
    }
    if cfg!(windows) {
        return true;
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

    /// The key that signed the made-up certificates: an ed25519 public key blob of made-up bytes.
    fn signer_blob() -> Vec<u8> {
        let mut b = Vec::new();
        put(&mut b, b"ssh-ed25519");
        put(&mut b, &[5u8; 32]);
        b
    }

    /// The trust list of the made-up server: the signer above.
    fn trust_text() -> String {
        format!("ssh-ed25519 {} made-up-ca\n", b64(&signer_blob()))
    }

    /// The text of `SSH_USER_AUTH`'s file for a made-up ed25519 user certificate, valid now for 15 minutes (the signature is not real: sshd
    /// checks that, the agent shell does not).
    fn auth_text(principals: &[&str]) -> String {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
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
        b.extend((now - 60).to_be_bytes());
        b.extend((now + 840).to_be_bytes());
        put(&mut b, b"");
        put(&mut b, b"");
        put(&mut b, b"");
        put(&mut b, &signer_blob());
        put(&mut b, &[1u8; 16]);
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
            .env(
                "STONEWAVE_TEST_TRUST_FILE",
                file(dir, "trusted", &trust_text()),
            )
            .env("STONEWAVE_TEST_REVOKED_FILE", dir.join("no-such-list"))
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

// ---------------------------------------------------------------- a Windows PC

/// A made-up profile folder (`%LOCALAPPDATA%`) with the private log folder of a PC under it, removed again at the end.
struct Profile(std::path::PathBuf);

impl Profile {
    fn new(label: &str) -> Profile {
        let dir = std::env::temp_dir().join(format!("sw-pclogs-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Profile(dir)
    }

    fn with_logs(label: &str) -> Profile {
        let p = Profile::new(label);
        std::fs::create_dir_all(p.logs()).unwrap();
        p
    }

    fn logs(&self) -> std::path::PathBuf {
        self.0.join("stonewave").join("logs")
    }

    fn put(&self, name: &str, lines: &[String]) {
        std::fs::write(self.logs().join(name), lines.join("\n") + "\n").unwrap();
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// `2026-12-05T10:00:01Z`: the time stamp the background task puts in front of its lines.
fn iso(secs: u64) -> String {
    let (days, rest) = (secs / 86_400, secs % 86_400);
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

fn ago(s: u64, text: &str) -> String {
    format!("{} {text}", iso(now_secs() - s))
}

fn json_of(o: &Output) -> serde_json::Value {
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert_eq!(out.lines().count(), 1, "one object: {out}");
    assert!(!out.contains('\u{1b}'), "{out}");
    serde_json::from_str(out.trim()).unwrap_or_else(|e| panic!("{e}: {out}"))
}

fn source<'a>(v: &'a serde_json::Value, id: &str) -> &'a serde_json::Value {
    v["sources"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == id)
        .unwrap_or_else(|| panic!("{id} in {v}"))
}

#[test]
fn on_a_windows_pc_logs_read_the_own_files_black_out_secrets_and_keep_the_schema() {
    if !cfg!(windows) {
        return;
    }
    let pc = Profile::with_logs("json");
    pc.put(
        "stonewaved.log",
        &[
            ago(7200, "daemon: long ago"),
            ago(120, "daemon: line is up"),
            ago(60, "daemon: key wak_abcdefghijklmnop1234567890 in a line"),
            ago(30, "daemon: connection failed: timed out"),
        ],
    );
    let audit = |s: u64, event: &str, result: &str| {
        format!(
            r#"{{"ts":{},"event":"{event}","result":"{result}","detail":"d","by":"stonewave-cli"}}"#,
            now_secs() - s
        )
    };
    pc.put(
        "audit.jsonl",
        &[
            audit(90, "connect.start", "ok"),
            audit(80, "revoke.task_end", "attention"),
        ],
    );
    let o = run_in(&["server", "logs", "--json"], &pc.0);
    assert_eq!(o.status.code(), Some(0), "{}", text(&o));
    let v = json_of(&o);
    assert_eq!(v["schema"], "stonewave.logs/1");
    assert_eq!(v["applicable"], true);
    assert_eq!(v["os"], "windows");
    assert_eq!(v["scope"], "system");
    assert_eq!(v["since"], "1h");
    assert_eq!(v["errors_only"], false);
    assert_eq!(v["max_lines"], 200);
    assert_eq!(v["secrets_blacked_out"], true);
    // the journal says it is not collected, and why
    let journal = source(&v, "journal");
    assert_eq!(journal["kind"], "journal");
    assert_eq!(journal["readable"], false);
    assert!(journal["reason"].as_str().unwrap().contains("kein Journal"));
    // the daemon log: the window, the secret out
    let d = source(&v, "stonewaved.log");
    assert_eq!(d["kind"], "file");
    assert_eq!(d["readable"], true);
    let lines = d["lines"].as_array().unwrap();
    assert_eq!(lines.len(), 3, "{lines:?}");
    let all = lines
        .iter()
        .map(|l| l.as_str().unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!all.contains("wak_abcdefghijklmnop"), "{all}");
    assert!(!all.contains("long ago"), "{all}");
    assert!(d["redacted_lines"].as_u64().unwrap() >= 1);
    assert_eq!(source(&v, "audit.jsonl")["line_count"], 2);
    // a wider window brings the old line in, errors only keeps what failed
    let wide = json_of(&run_in(
        &["server", "logs", "--since", "3h", "--json"],
        &pc.0,
    ));
    assert_eq!(wide["since"], "3h");
    assert_eq!(source(&wide, "stonewaved.log")["line_count"], 4);
    let err = json_of(&run_in(&["server", "logs", "--errors", "--json"], &pc.0));
    assert_eq!(err["errors_only"], true);
    let d = source(&err, "stonewaved.log");
    assert_eq!(d["line_count"], 1);
    assert!(d["lines"][0].as_str().unwrap().contains("failed"));
    let a = source(&err, "audit.jsonl");
    assert_eq!(a["line_count"], 1);
    assert!(a["lines"][0].as_str().unwrap().contains("revoke.task_end"));
    // one service: its own file only
    let one = json_of(&run_in(&["server", "logs", "audit", "--json"], &pc.0));
    assert_eq!(one["scope"], "unit:audit");
    assert_eq!(one["sources"].as_array().unwrap().len(), 1);
    assert_eq!(one["sources"][0]["id"], "audit.jsonl");
    // the text: German by default, English on request, and no secret in either
    let de = text(&run_in(&["server", "logs"], &pc.0));
    assert!(de.starts_with("Logs · PC · letzte 1h\n"), "{de}");
    assert!(
        de.contains("stonewaved.log\n") && de.contains("audit.jsonl\n"),
        "{de}"
    );
    assert!(!de.contains("wak_abcdefghijklmnop"), "{de}");
    let en = text(&run_in(
        &["server", "logs", "--lang", "en", "--errors"],
        &pc.0,
    ));
    assert!(
        en.starts_with("Logs · PC · last 1h · errors only\n"),
        "{en}"
    );
}

#[test]
fn on_a_windows_pc_only_the_names_that_exist_there_are_services() {
    if !cfg!(windows) {
        return;
    }
    let pc = Profile::with_logs("names");
    for name in ["nginx", "stonewave-sshd", "stonewaved.service", "journal"] {
        let o = run_in(&["server", "logs", name], &pc.0);
        assert_eq!(o.status.code(), Some(2), "{name}: {}", text(&o));
        assert!(o.stdout.is_empty(), "{name}");
        let err = String::from_utf8_lossy(&o.stderr).into_owned();
        assert!(
            err.contains("gibt es auf diesem PC nicht")
                && err.contains("stonewaved")
                && err.contains("audit"),
            "{name}: {err}"
        );
    }
    let o = run_in(&["server", "logs", "nginx", "--lang", "en"], &pc.0);
    assert_eq!(o.status.code(), Some(2));
    let err = String::from_utf8_lossy(&o.stderr).into_owned();
    assert!(
        err.contains("does not exist on this PC") && err.contains("There is:"),
        "{err}"
    );
    for name in ["stonewaved", "audit"] {
        assert_eq!(
            run_in(&["server", "logs", name], &pc.0).status.code(),
            Some(0),
            "{name}"
        );
    }
}

#[test]
fn on_a_windows_pc_without_logs_yet_it_says_so_calmly_and_exits_zero() {
    if !cfg!(windows) {
        return;
    }
    // no folder at all, an empty log folder, a profile folder that is not known: all exit 0
    let none = Profile::new("none");
    let empty = Profile::with_logs("empty");
    for pc in [&none, &empty] {
        let o = run_in(&["server", "logs"], &pc.0);
        assert_eq!(o.status.code(), Some(0), "{}", text(&o));
        let t = text(&o);
        assert!(t.contains("Auf diesem PC gibt es noch keine Logs"), "{t}");
        assert!(!t.contains("Fehler:") && !t.contains("sudo"), "{t}");
        let en = text(&run_in(&["server", "logs", "--lang", "en"], &pc.0));
        assert!(en.contains("There are no logs on this PC yet"), "{en}");
        let v = json_of(&run_in(&["server", "logs", "--json"], &pc.0));
        assert_eq!(v["applicable"], true);
        assert_eq!(
            source(&v, "stonewaved.log")["note"],
            "Die Datei gibt es noch nicht."
        );
        assert_eq!(source(&v, "audit.jsonl")["line_count"], 0);
    }
    // nothing of ours is created by reading
    assert!(!none.0.join("stonewave").exists());
}

#[test]
fn on_a_windows_pc_updates_say_whether_a_restart_is_needed_and_install_nothing() {
    if !cfg!(windows) {
        return;
    }
    let pc = Profile::new("updates");
    let o = run_in(&["server", "updates", "--json"], &pc.0);
    assert_eq!(o.status.code(), Some(0), "{}", text(&o));
    let v = json_of(&o);
    assert_eq!(v["schema"], "stonewave.updates/1");
    assert_eq!(v["applicable"], true);
    assert_eq!(v["os"], "windows");
    assert_eq!(v["installs_nothing"], true);
    assert_eq!(v["updates"]["collection"], "not_collected");
    assert_eq!(v["updates"]["not_collected"][0]["what"], "windows_update");
    assert!(
        matches!(
            v["reboot"]["collection"].as_str(),
            Some("collected" | "not_collected")
        ),
        "{v}"
    );
    assert_eq!(v["commands"].as_array().unwrap().len(), 0);
    for key in ["host", "ts", "findings", "highest", "stonewave"] {
        assert!(v.get(key).is_some(), "{key}: {v}");
    }
    let s = v.to_string();
    assert!(!s.contains("sudo") && !s.contains("apt-get"), "{s}");
    // the text: yes or no, and where updates are looked after; German by default
    let de = text(&run_in(&["server", "updates"], &pc.0));
    assert!(de.contains("Es wird nichts eingespielt"), "{de}");
    assert!(de.contains("Windows Update kümmert sich darum"), "{de}");
    assert!(de.contains("Neustart nötig"), "{de}");
    assert!(!de.contains("sudo") && !de.contains("Paketlisten"), "{de}");
    let en = text(&run_in(&["server", "updates", "--lang", "en"], &pc.0));
    assert!(
        en.contains("Nothing is installed") && en.contains("Restart needed"),
        "{en}"
    );
    // nothing was written to the profile
    assert!(std::fs::read_dir(&pc.0).unwrap().next().is_none());
}
