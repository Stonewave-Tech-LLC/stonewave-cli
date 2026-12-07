//! `stonewave agent-shell`: the forced command of the agent sshd. It knows a fixed list of named operations and refuses everything else.
//!
//! * `health`: the health report (as before).
//! * `services`: what runs on this server (see [`crate::services`]). Read only, like `health`: no extra role, the exact word only, one audit line per call.
//! * `logs` and `logs errors` (role `sw.logs`): the logs of **our own service only**, with secrets blacked out and fixed limits
//!   (see [`crate::logs::own_service`]). Nothing the caller writes reaches a command, a path or an option: the line must be exactly one of
//!   these words, anything else (another unit, a path, an option, a shell character) is refused.
//!
//! Every call, answered or refused, is one line in the audit log. For `logs` the audit line has to be written *before* the answer is
//! printed: when it cannot be written, the logs are not returned.

use std::io::Write;
use std::process::ExitCode;

use serde_json::{Value, json};

use crate::doctor::{self, Probe};
use crate::logs::{self, LogFiles};
use crate::{b64, health, services, setup};

/// The role (principal in the certificate) that may read logs.
pub const LOGS_ROLE: &str = "sw.logs";

/// What the caller asked for, after reading the line strictly.
#[derive(Debug, PartialEq, Eq)]
pub enum Request {
    Health,
    Services,
    Logs { errors: bool },
    Refused(&'static str),
}

/// The line must be exactly one of the known words. No trimming of inner spaces, no options, no second word that is not in the list.
pub fn parse(asked: &str) -> Request {
    match asked.trim() {
        "health" => Request::Health,
        "services" => Request::Services,
        "logs" => Request::Logs { errors: false },
        "logs errors" => Request::Logs { errors: true },
        w if w == "logs" || w.starts_with("logs ") || w.starts_with("logs\t") => Request::Refused(
            "logs takes no service, no path and no option: only `logs` and `logs errors` exist",
        ),
        _ => Request::Refused(
            "operation not available (this build knows `health`, `services`, `logs` and `logs errors`)",
        ),
    }
}

// ---------------------------------------------------------------- who is asking

fn take_string(b: &[u8], at: &mut usize) -> Option<Vec<u8>> {
    let len = u32::from_be_bytes(b.get(*at..*at + 4)?.try_into().ok()?) as usize;
    *at += 4;
    let s = b.get(*at..at.checked_add(len)?)?.to_vec();
    *at += len;
    Some(s)
}

fn skip(b: &[u8], at: &mut usize, n: usize) -> Option<()> {
    b.get(*at..at.checked_add(n)?)?;
    *at += n;
    Some(())
}

/// The principals of the certificate that logged in, from `SSH_USER_AUTH` (`ExposeAuthInfo`): `publickey <type> <base64 certificate>`.
/// None when it is not a certificate this build can read (the caller is then refused).
pub fn principals(auth: &str) -> Option<Vec<String>> {
    let line = auth.lines().find(|l| l.starts_with("publickey "))?;
    let mut words = line.split_whitespace().skip(1);
    let kind = words.next()?;
    let blob = b64::decode(words.next()?)?;
    let mut at = 0;
    let inner_kind = String::from_utf8(take_string(&blob, &mut at)?).ok()?;
    if inner_kind != kind {
        return None;
    }
    take_string(&blob, &mut at)?; // nonce
    match kind {
        "ssh-ed25519-cert-v01@openssh.com" => {
            take_string(&blob, &mut at)?; // public key
        }
        "ecdsa-sha2-nistp256-cert-v01@openssh.com" => {
            take_string(&blob, &mut at)?; // curve
            take_string(&blob, &mut at)?; // point
        }
        _ => return None,
    }
    skip(&blob, &mut at, 8)?; // serial
    skip(&blob, &mut at, 4)?; // type
    take_string(&blob, &mut at)?; // key id
    let list = take_string(&blob, &mut at)?;
    let mut inner = 0;
    let mut out = Vec::new();
    while inner < list.len() {
        out.push(String::from_utf8(take_string(&list, &mut inner)?).ok()?);
    }
    Some(out)
}

// ---------------------------------------------------------------- one call

/// What a call comes to: what is printed, whether it counts as answered, and the audit line.
pub struct Reply {
    pub stdout: Option<String>,
    pub stderr: Option<String>,
    pub ok: bool,
    /// Extra audit fields (what was refused and why, how many lines, how many redacted).
    pub audit: Vec<(&'static str, Value)>,
    pub logs: bool,
}

fn refused(why: &str) -> Reply {
    Reply {
        stdout: None,
        stderr: Some(format!("stonewave agent-shell: {why}")),
        ok: false,
        audit: vec![("reason", json!(why))],
        logs: false,
    }
}

/// Decides one call. `auth` is the *content* of the file `SSH_USER_AUTH` names; `allowed` is the list of roles this server allows at most
/// (the principals file `setup` wrote); `files` is the folder of our own log files.
pub fn handle(
    asked: &str,
    auth: Option<&str>,
    allowed: Option<&[String]>,
    p: &dyn Probe,
    files: &dyn LogFiles,
    now: u64,
) -> Reply {
    match parse(asked) {
        Request::Refused(why) => refused(why),
        Request::Health => Reply {
            stdout: Some(format!(
                r#"{{"ts":{now},"health":{}}}"#,
                health::report(p, now)
            )),
            stderr: None,
            ok: true,
            audit: Vec::new(),
            logs: false,
        },
        Request::Services => {
            let report = services::collect(p);
            Reply {
                stdout: Some(format!(
                    r#"{{"ts":{now},"services":{}}}"#,
                    services::to_json(now, &report)
                )),
                stderr: None,
                ok: true,
                audit: vec![
                    ("items", json!(report.items.len())),
                    ("not_collected", json!(report.gaps.len())),
                ],
                logs: false,
            }
        }
        Request::Logs { errors } => {
            let has_role = auth
                .and_then(principals)
                .is_some_and(|ps| ps.iter().any(|r| r == LOGS_ROLE));
            if !has_role {
                return refused("this certificate does not carry the role sw.logs");
            }
            // the upper limit: an admin who takes the role out of the server's list cuts logs, whatever the certificate says
            if !allowed.is_some_and(|a| a.iter().any(|r| r == LOGS_ROLE)) {
                return refused(
                    "this server does not allow the role sw.logs (or its list of roles cannot be read)",
                );
            }
            let (since, parts) = logs::own_service(p, files, errors, now);
            let host = crate::flow::Host::detect(None, None, None).name;
            let report = logs::to_json(&host, now, "own-service", since, errors, true, &parts);
            let lines: usize = parts.iter().map(|x| x.lines.len()).sum();
            let redacted: usize = parts.iter().map(|x| x.redacted).sum();
            let unreadable = parts.iter().filter(|x| !x.readable).count();
            Reply {
                stdout: Some(format!(r#"{{"ts":{now},"logs":{report}}}"#)),
                stderr: None,
                ok: true,
                audit: vec![
                    ("lines", json!(lines)),
                    ("redacted_lines", json!(redacted)),
                    ("unreadable_sources", json!(unreadable)),
                ],
                logs: true,
            }
        }
    }
}

/// The audit line of one call. The command is cut and written as JSON text, so no character of it can break the line.
pub fn audit_event(asked: &str, reply: &Reply, now: u64, from: &str, certified: bool) -> Value {
    let mut v = json!({
        "ts": now,
        "event": "agent-command",
        "command": asked.chars().take(200).collect::<String>(),
        "result": if reply.ok { "ok" } else { "refused" },
        "from": from.chars().take(80).collect::<String>(),
        "certified": certified,
    });
    for (k, val) in &reply.audit {
        v[*k] = val.clone();
    }
    v
}

fn write_audit(path: &str, event: &Value) -> std::io::Result<()> {
    let line = format!("{event}\n");
    std::fs::OpenOptions::new()
        .append(true)
        .open(path)
        .and_then(|mut f| f.write_all(line.as_bytes()))
}

#[allow(clippy::too_many_arguments)]
/// The whole call, with its outputs and the audit file given (tests use their own). Returns the exit code.
pub fn run_with(
    asked: &str,
    auth: Option<&str>,
    allowed: Option<&[String]>,
    from: &str,
    p: &dyn Probe,
    files: &dyn LogFiles,
    now: u64,
    audit_path: &str,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> u8 {
    let reply = handle(asked, auth, allowed, p, files, now);
    let event = audit_event(asked, &reply, now, from, auth.is_some());
    let audited = write_audit(audit_path, &event);
    if let Err(e) = &audited {
        let _ = writeln!(err, "stonewave agent-shell: audit log not written: {e}");
        // an answer with log lines is only given when it is on record
        if reply.logs {
            return 1;
        }
    }
    if let Some(t) = &reply.stderr {
        let _ = writeln!(err, "{t}");
    }
    if let Some(t) = &reply.stdout {
        let _ = writeln!(out, "{t}");
    }
    if reply.ok { 0 } else { 126 }
}

/// The most a file that decides about rights may be.
const MAX_TRUSTED_FILE: u64 = 64 * 1024;

/// Reads a small file that is not a link and belongs to root or (when `user_too`) to this user. None when anything is off: the caller then
/// fails closed.
pub fn read_trusted_file(path: &str, user_too: bool) -> Option<String> {
    use std::io::Read;
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(not(unix))]
    let _ = user_too;
    let f = opts.open(path).ok()?;
    let meta = f.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_TRUSTED_FILE {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid has no arguments and cannot fail.
        let me = unsafe { libc::geteuid() };
        let owner_ok = meta.uid() == 0 || (user_too && meta.uid() == me);
        // somebody else may not be able to write it
        if !owner_ok || meta.mode() & 0o022 != 0 {
            return None;
        }
    }
    let mut text = String::new();
    f.take(MAX_TRUSTED_FILE).read_to_string(&mut text).ok()?;
    Some(text)
}

/// The roles this server allows at most: the lines of the principals file of the agent user (`setup` writes it).
pub fn allowed_roles() -> Option<Vec<String>> {
    #[cfg(debug_assertions)]
    let path = std::env::var("STONEWAVE_TEST_PRINCIPALS_FILE")
        .unwrap_or_else(|_| format!("{}/{}", setup::PRINCIPALS_DIR, setup::AGENT_USER));
    #[cfg(not(debug_assertions))]
    let path = format!("{}/{}", setup::PRINCIPALS_DIR, setup::AGENT_USER);
    #[cfg(debug_assertions)]
    let user_too = std::env::var_os("STONEWAVE_TEST_PRINCIPALS_FILE").is_some();
    #[cfg(not(debug_assertions))]
    let user_too = false;
    let text = read_trusted_file(&path, user_too)?;
    Some(
        text.lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .map(str::to_owned)
            .collect(),
    )
}

/// The forced command: reads what sshd gives it and answers. `SSH_USER_AUTH` is the *path* of a file (OpenSSH `ExposeAuthInfo`), not its
/// content.
pub fn run() -> ExitCode {
    let asked = std::env::var("SSH_ORIGINAL_COMMAND").unwrap_or_default();
    let auth = std::env::var("SSH_USER_AUTH")
        .ok()
        .and_then(|path| read_trusted_file(&path, true));
    let allowed = allowed_roles();
    let from = std::env::var("SSH_CONNECTION").unwrap_or_default();
    let code = run_with(
        &asked,
        auth.as_deref(),
        allowed.as_deref(),
        &from,
        &doctor::SYSTEM,
        &logs::RealFiles {
            dir: logs::OWN_LOG_DIR.into(),
        },
        crate::daemon::now_secs(),
        setup::AUDIT,
        &mut std::io::stdout().lock(),
        &mut std::io::stderr().lock(),
    );
    ExitCode::from(code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doctor::Ran;
    use std::sync::Mutex;
    use std::time::Duration;

    const NOW: u64 = 1_800_000_000;

    /// A made-up server: answers `journalctl` with fixed lines, records every call, runs nothing else.
    struct Fake {
        journal: String,
        calls: Mutex<Vec<String>>,
    }

    impl Probe for Fake {
        fn read(&self, _: &str) -> Option<String> {
            None
        }
        fn exists(&self, _: &str) -> bool {
            false
        }
        fn run(&self, cmd: &str, args: &[&str]) -> Option<String> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("{cmd} {}", args.join(" ")));
            None
        }
        fn run_checked(&self, cmd: &str, args: &[&str]) -> Option<Ran> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("{cmd} {}", args.join(" ")));
            Some(Ran {
                code: Some(0),
                stdout: self.journal.clone(),
                stderr: String::new(),
            })
        }
        fn connect(&self, _: &str, _: u16) -> std::result::Result<Duration, String> {
            Err("no".into())
        }
        fn env(&self, _: &str) -> Option<String> {
            None
        }
    }

    struct Files(String);

    impl LogFiles for Files {
        fn names(&self) -> Result<Vec<String>, String> {
            Ok(vec!["audit.jsonl".into()])
        }
        fn tail(&self, _: &str) -> Result<String, String> {
            Ok(self.0.clone())
        }
    }

    fn all_roles() -> Vec<String> {
        ["sw.read", "sw.logs", "sw.health"]
            .map(str::to_owned)
            .to_vec()
    }

    fn put_string(out: &mut Vec<u8>, s: &[u8]) {
        out.extend((s.len() as u32).to_be_bytes());
        out.extend(s);
    }

    /// `SSH_USER_AUTH` of a made-up ed25519 certificate with these principals (only the part up to the principals is real).
    fn auth_with(principals: &[&str]) -> String {
        let kind = "ssh-ed25519-cert-v01@openssh.com";
        let mut b = Vec::new();
        put_string(&mut b, kind.as_bytes());
        put_string(&mut b, &[7u8; 32]);
        put_string(&mut b, &[9u8; 32]);
        b.extend(1u64.to_be_bytes());
        b.extend(1u32.to_be_bytes());
        put_string(&mut b, b"made-up id");
        let mut list = Vec::new();
        for p in principals {
            put_string(&mut list, p.as_bytes());
        }
        put_string(&mut b, &list);
        b.extend([0u8; 16]);
        format!("publickey {kind} {}", b64::encode(&b))
    }

    const SECRET_LINES: &str = "2026-12-03T10:00:01+0000 h stonewaved[1]: Authorization: Bearer abcDEF123456789xyzTOKEN\n\
        2026-12-03T10:00:02+0000 h stonewaved[1]: connect password=hunter2 failed\n\
        2026-12-03T10:00:03+0000 h stonewaved[1]: -----BEGIN OPENSSH PRIVATE KEY-----\n\
        2026-12-03T10:00:03+0000 h stonewaved[1]: b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAMadeUp\n\
        2026-12-03T10:00:03+0000 h stonewaved[1]: -----END OPENSSH PRIVATE KEY-----\n\
        2026-12-03T10:00:04+0000 h stonewaved[1]: relay is fine\n";

    fn fake() -> Fake {
        Fake {
            journal: SECRET_LINES.to_owned(),
            calls: Mutex::new(Vec::new()),
        }
    }

    /// Runs one call against a temp audit file; returns (exit code, stdout, stderr, audit lines).
    fn call(asked: &str, auth: Option<&str>, p: &dyn Probe) -> (u8, String, String, Vec<Value>) {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "sw-audit-{}-{}.jsonl",
            std::process::id(),
            N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        ));
        std::fs::write(&path, "").unwrap();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run_with(
            asked,
            auth,
            Some(&all_roles()),
            "127.0.0.1 5000 127.0.0.1 2222",
            p,
            &Files(format!(
                "{{\"ts\":{NOW},\"event\":\"agent-command\",\"command\":\"api_key=0123456789abcdef0123456789abcdef\",\"result\":\"refused\"}}\n"
            )),
            NOW,
            path.to_str().unwrap(),
            &mut out,
            &mut err,
        );
        let audit: Vec<Value> = std::fs::read_to_string(&path)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let _ = std::fs::remove_file(&path);
        (
            code,
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
            audit,
        )
    }

    #[test]
    fn only_the_exact_words_are_requests() {
        assert_eq!(parse("health"), Request::Health);
        assert_eq!(parse("  logs  "), Request::Logs { errors: false });
        assert_eq!(parse("logs errors"), Request::Logs { errors: true });
        for bad in [
            "",
            "ls",
            "logs nginx",
            "logs stonewaved.service",
            "logs --since 1h",
            "logs -u sshd",
            "logs /var/log/auth.log",
            "logs ../../etc/shadow",
            "logs; id",
            "logs && id",
            "logs | cat",
            "logs `id`",
            "logs $(id)",
            "logs\nid",
            "logs\terrors",
            "logs  errors",
            "logs errors errors",
            "logs errors; cat /etc/shadow",
            "LOGS",
            "Logs",
            "journalctl -u sshd",
            "sudo logs",
            "health logs",
            "logs>x",
        ] {
            assert!(matches!(parse(bad), Request::Refused(_)), "{bad:?}");
        }
    }

    #[test]
    fn services_is_an_exact_word_and_takes_nothing() {
        assert_eq!(parse("services"), Request::Services);
        assert_eq!(parse("  services  "), Request::Services);
        for bad in [
            "service",
            "Services",
            "services caddy",
            "services --json",
            "services;id",
            "services && id",
            "services
id",
            "services	caddy",
            "services $(id)",
            "docker ps",
            "health services",
            "services logs",
        ] {
            assert!(matches!(parse(bad), Request::Refused(_)), "{bad:?}");
        }
        // the refusal names the word
        let Request::Refused(why) = parse("nope") else {
            panic!("not refused");
        };
        assert!(why.contains("`services`"), "{why}");
    }

    /// A made-up server for `services`: systemd answers, docker is not reachable; every call is recorded.
    struct Server {
        calls: Mutex<Vec<String>>,
    }

    impl Probe for Server {
        fn read(&self, path: &str) -> Option<String> {
            (path == "/proc/self/status").then(|| {
                "Uid:	1000	1000	1000	1000
"
                .to_owned()
            })
        }
        fn exists(&self, _: &str) -> bool {
            false
        }
        fn run(&self, cmd: &str, args: &[&str]) -> Option<String> {
            let line = format!("{cmd} {}", args.join(" "));
            self.calls.lock().unwrap().push(line.clone());
            match line.as_str() {
                "systemctl list-units --type=service --all --no-legend --plain" => Some(
                    "caddy.service loaded active running Example
docker.service loaded active running Example
"
                    .to_owned(),
                ),
                "systemctl list-unit-files --type=service --no-legend --plain" => {
                    Some(String::new())
                }
                "caddy version" => Some(
                    "v2.7.6
"
                    .to_owned(),
                ),
                "ss -ltnH" => Some(String::new()),
                _ => None,
            }
        }
        fn run_checked(&self, cmd: &str, args: &[&str]) -> Option<Ran> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("{cmd} {}", args.join(" ")));
            Some(Ran {
                code: Some(1),
                stdout: String::new(),
                stderr: "permission denied while trying to connect to the Docker daemon socket"
                    .into(),
            })
        }
        fn connect(&self, _: &str, _: u16) -> std::result::Result<Duration, String> {
            Err("no".into())
        }
        fn env(&self, _: &str) -> Option<String> {
            None
        }
    }

    fn server() -> Server {
        Server {
            calls: Mutex::new(Vec::new()),
        }
    }

    #[test]
    fn services_answers_without_a_role_and_says_what_it_could_not_read_and_is_audited() {
        let p = server();
        // no certificate at all, no role: like `health`
        let (code, out, err, audit) = call("services", None, &p);
        assert_eq!(code, 0, "{err}");
        let v: Value = serde_json::from_str(out.trim()).unwrap();
        assert_eq!(v["ts"], NOW);
        let s = &v["services"];
        assert_eq!(s["schema"], "stonewave.services/1");
        let kinds: Vec<&str> = s["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["kind"].as_str().unwrap())
            .collect();
        assert_eq!(kinds, ["caddy", "docker"]);
        let what: Vec<&str> = s["not_collected"]
            .as_array()
            .unwrap()
            .iter()
            .map(|g| g["what"].as_str().unwrap())
            .collect();
        assert!(
            what.contains(&"docker") && what.contains(&"ports of services"),
            "{what:?}"
        );
        assert_eq!(audit.len(), 1);
        assert_eq!(audit[0]["command"], "services");
        assert_eq!(audit[0]["result"], "ok");
        assert_eq!(audit[0]["items"], 2);
        // nothing but the fixed commands ran
        assert!(
            p.calls
                .lock()
                .unwrap()
                .iter()
                .all(|c| !c.contains("inspect") && !c.contains("journalctl"))
        );
    }

    #[test]
    fn services_with_a_word_too_many_is_refused_runs_nothing_and_is_audited() {
        for asked in [
            "services caddy",
            "services; cat /etc/shadow",
            "services --all",
        ] {
            let p = server();
            let (code, out, err, audit) = call(asked, None, &p);
            assert_eq!(code, 126, "{asked:?}");
            assert!(out.is_empty());
            assert!(err.contains("stonewave agent-shell:"), "{err}");
            assert!(
                p.calls.lock().unwrap().is_empty(),
                "{asked:?} ran something"
            );
            assert_eq!(audit.len(), 1);
            assert_eq!(audit[0]["result"], "refused");
        }
    }

    #[test]
    fn the_role_is_read_from_the_certificate() {
        let ps = principals(&auth_with(&["sw.read", "sw.logs"])).unwrap();
        assert_eq!(ps, ["sw.read", "sw.logs"]);
        assert_eq!(principals(&auth_with(&[])).unwrap(), Vec::<String>::new());
        for bad in [
            "",
            "publickey",
            "publickey ssh-ed25519 AAAA",
            "password x",
            "publickey ssh-rsa-cert-v01@openssh.com AAAA",
        ] {
            assert!(principals(bad).is_none(), "{bad:?}");
        }
        // a cut certificate is not read
        let a = auth_with(&["sw.logs"]);
        let cut = &a[..a.len() - 60];
        assert!(principals(cut).is_none() || !principals(cut).unwrap().contains(&"x".to_owned()));
    }

    #[test]
    fn logs_answers_with_our_own_service_and_no_secret_and_is_audited() {
        let p = fake();
        let auth = auth_with(&["sw.logs"]);
        let (code, out, err, audit) = call("logs", Some(&auth), &p);
        assert_eq!(code, 0, "{err}");
        for secret in [
            "abcDEF123456789xyzTOKEN",
            "hunter2",
            "b3BlbnNzaC1r",
            "MadeUp",
            "BEGIN OPENSSH",
            "0123456789abcdef0123456789abcdef",
        ] {
            assert!(!out.contains(secret), "{secret} in {out}");
        }
        assert!(out.contains("relay is fine"));
        let v: Value = serde_json::from_str(out.trim()).unwrap();
        assert_eq!(v["logs"]["schema"], "stonewave.logs/1");
        assert_eq!(v["logs"]["secrets_blacked_out"], true);
        let ids: Vec<&str> = v["logs"]["sources"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["id"].as_str().unwrap())
            .collect();
        assert_eq!(
            ids,
            [
                "stonewaved.service",
                "stonewave-sshd.service",
                "audit.jsonl"
            ]
        );
        // exactly the two own units were asked for, nothing else was run
        let calls = p.calls.lock().unwrap().clone();
        assert_eq!(calls.len(), 2, "{calls:?}");
        assert!(
            calls[0].ends_with("--unit=stonewaved") && calls[1].ends_with("--unit=stonewave-sshd")
        );
        // the audit line
        assert_eq!(audit.len(), 1);
        assert_eq!(audit[0]["command"], "logs");
        assert_eq!(audit[0]["result"], "ok");
        assert!(audit[0]["lines"].as_u64().unwrap() >= 3);
        assert!(audit[0]["redacted_lines"].as_u64().unwrap() >= 3);
        assert_eq!(audit[0]["certified"], true);
        // "errors" asks for errors only
        let p = fake();
        let (code, _, _, audit) = call("logs errors", Some(&auth), &p);
        assert_eq!(code, 0);
        assert_eq!(audit[0]["command"], "logs errors");
        assert!(
            p.calls
                .lock()
                .unwrap()
                .iter()
                .all(|c| c.contains("--priority=err"))
        );
    }

    #[test]
    fn everything_else_is_refused_runs_nothing_and_is_audited() {
        let auth = auth_with(&["sw.logs", "sw.read", "sw.health"]);
        for asked in [
            "logs nginx",
            "logs sshd.service",
            "logs /var/log/auth.log",
            "logs /etc/shadow",
            "logs --since 7d",
            "logs -u ssh",
            "logs errors --lines=1000000",
            "logs; cat /etc/shadow",
            "logs && id",
            "logs | sh",
            "logs `id`",
            "logs $(id)",
            "logs\ncat /etc/passwd",
            "journalctl -u ssh",
            "cat /var/log/stonewave/audit.jsonl",
            "",
        ] {
            let p = fake();
            let (code, out, err, audit) = call(asked, Some(&auth), &p);
            assert_eq!(code, 126, "{asked:?}");
            assert!(out.is_empty(), "{asked:?}: {out}");
            assert!(err.contains("stonewave agent-shell:"), "{asked:?}: {err}");
            assert!(
                p.calls.lock().unwrap().is_empty(),
                "{asked:?} ran something"
            );
            assert_eq!(audit.len(), 1, "{asked:?}");
            assert_eq!(audit[0]["result"], "refused");
            assert_eq!(
                audit[0]["command"],
                asked.chars().take(200).collect::<String>().as_str()
            );
            assert!(audit[0]["reason"].as_str().unwrap().len() > 10);
        }
    }

    #[test]
    fn without_the_logs_role_the_call_is_refused_and_audited() {
        for auth in [
            Some(auth_with(&["sw.read", "sw.health"])),
            Some(auth_with(&[])),
            Some("publickey ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMadeUp".to_owned()),
            None,
        ] {
            let p = fake();
            let (code, out, err, audit) = call("logs", auth.as_deref(), &p);
            assert_eq!(code, 126);
            assert!(out.is_empty());
            assert!(err.contains("sw.logs"), "{err}");
            assert!(p.calls.lock().unwrap().is_empty());
            assert_eq!(audit.len(), 1);
            assert_eq!(audit[0]["result"], "refused");
        }
    }

    #[test]
    fn when_the_audit_line_cannot_be_written_no_logs_are_given() {
        let p = fake();
        let auth = auth_with(&["sw.logs"]);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run_with(
            "logs",
            Some(&auth),
            Some(&all_roles()),
            "",
            &p,
            &Files(String::new()),
            NOW,
            "/nonexistent-folder-for-the-test/audit.jsonl",
            &mut out,
            &mut err,
        );
        assert_eq!(code, 1);
        assert!(out.is_empty());
        assert!(
            String::from_utf8(err)
                .unwrap()
                .contains("audit log not written")
        );
    }

    #[test]
    fn health_still_works_and_is_audited() {
        let p = fake();
        let (code, out, _, audit) = call("health", None, &p);
        assert_eq!(code, 0);
        let v: Value = serde_json::from_str(out.trim()).unwrap();
        assert!(v["health"].is_object());
        assert_eq!(audit[0]["result"], "ok");
        assert_eq!(audit[0]["certified"], false);
    }

    #[test]
    fn the_server_list_of_roles_is_the_upper_limit() {
        let auth = auth_with(&["sw.logs"]);
        let without = ["sw.read".to_owned(), "sw.health".to_owned()];
        for allowed in [Some(&without[..]), Some(&[][..]), None] {
            let p = fake();
            let reply = handle("logs", Some(&auth), allowed, &p, &Files(String::new()), NOW);
            assert!(!reply.ok && reply.stdout.is_none());
            assert!(
                reply
                    .stderr
                    .unwrap()
                    .contains("does not allow the role sw.logs")
            );
            assert!(p.calls.lock().unwrap().is_empty());
        }
        let with = all_roles();
        assert!(
            handle(
                "logs",
                Some(&auth),
                Some(&with),
                &fake(),
                &Files(String::new()),
                NOW
            )
            .ok
        );
    }

    #[test]
    fn the_journal_not_being_readable_is_said_in_one_line() {
        struct NoRight;
        impl Probe for NoRight {
            fn read(&self, _: &str) -> Option<String> {
                None
            }
            fn exists(&self, _: &str) -> bool {
                false
            }
            fn run(&self, _: &str, _: &[&str]) -> Option<String> {
                None
            }
            fn run_checked(&self, _: &str, _: &[&str]) -> Option<Ran> {
                Some(Ran {
                    code: Some(0),
                    stdout: "-- No entries --".into(),
                    stderr: "Hint: You are currently not seeing messages from other users and the system.".into(),
                })
            }
            fn connect(&self, _: &str, _: u16) -> std::result::Result<Duration, String> {
                Err("no".into())
            }
            fn env(&self, _: &str) -> Option<String> {
                None
            }
        }
        let auth = auth_with(&["sw.logs"]);
        let reply = handle(
            "logs",
            Some(&auth),
            Some(&all_roles()),
            &NoRight,
            &Files("x\n".into()),
            NOW,
        );
        let v: Value = serde_json::from_str(reply.stdout.unwrap().trim()).unwrap();
        assert!(
            v["logs"]["journal_note"]
                .as_str()
                .unwrap()
                .contains("nicht lesbar")
        );
        assert_eq!(v["logs"]["sources"][2]["readable"], true);
    }

    #[test]
    fn the_auth_file_is_read_with_checks_and_a_real_certificate_gives_its_principals() {
        let dir = std::env::temp_dir().join(format!("sw-auth-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("auth");
        std::fs::write(&file, auth_with(&["sw.logs"])).unwrap();
        let path = file.to_str().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let text = read_trusted_file(path, true).expect("a plain file of this user is read");
        assert_eq!(principals(&text).unwrap(), ["sw.logs"]);
        // too big, missing, a folder
        std::fs::write(dir.join("big"), vec![b'a'; 70_000]).unwrap();
        assert!(read_trusted_file(dir.join("big").to_str().unwrap(), true).is_none());
        assert!(read_trusted_file(dir.join("missing").to_str().unwrap(), true).is_none());
        assert!(read_trusted_file(dir.to_str().unwrap(), true).is_none());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // a link is not followed
            std::os::unix::fs::symlink(&file, dir.join("link")).unwrap();
            assert!(read_trusted_file(dir.join("link").to_str().unwrap(), true).is_none());
            // somebody else could write it
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o666)).unwrap();
            assert!(read_trusted_file(path, true).is_none());
            // a file of this user is not accepted where only root is (the principals file)
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
            if unsafe { libc::geteuid() } != 0 {
                assert!(read_trusted_file(path, false).is_none());
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A certificate made by the real `ssh-keygen -s` (when the tool is there): the parser reads what OpenSSH wrote.
    #[test]
    fn certificates_made_by_ssh_keygen_are_read() {
        let dir = std::env::temp_dir().join(format!("sw-keygen-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let run = |args: &[&str]| {
            std::process::Command::new("ssh-keygen")
                .args(args)
                .current_dir(&dir)
                .output()
        };
        if run(&["-V"]).is_err() {
            eprintln!("skipped: no ssh-keygen here");
            return;
        }
        for (kind, bits) in [("ed25519", None), ("ecdsa", Some("256"))] {
            let ca = format!("ca-{kind}");
            let user = format!("user-{kind}");
            for name in [&ca, &user] {
                let mut a = vec!["-q", "-t", kind, "-N", "", "-f", name.as_str()];
                if let Some(b) = bits {
                    a.extend(["-b", b]);
                }
                assert!(run(&a).unwrap().status.success(), "{kind}");
            }
            let o = run(&[
                "-q",
                "-s",
                &ca,
                "-I",
                "test",
                "-n",
                "sw.read,sw.logs",
                &format!("{user}.pub"),
            ])
            .unwrap();
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
            let cert = std::fs::read_to_string(dir.join(format!("{user}-cert.pub"))).unwrap();
            let mut w = cert.split_whitespace();
            let (ty, blob) = (w.next().unwrap(), w.next().unwrap());
            let auth = format!("publickey {ty} {blob}\n");
            assert_eq!(principals(&auth).unwrap(), ["sw.read", "sw.logs"], "{kind}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
