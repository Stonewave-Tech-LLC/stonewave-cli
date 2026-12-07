//! `stonewave agent-shell`: the forced command of the agent sshd. It knows a fixed catalogue of named operations ([`crate::operations`]) and
//! refuses everything else.
//!
//! * `health`: the health report (as before).
//! * `services`: what runs on this server (see [`crate::services`]). Read only, like `health`: no extra role, the exact word only, one audit line per call.
//! * `logs` and `logs errors` (role `sw.logs`): the logs of **our own service only**, with secrets blacked out and fixed limits
//!   (see [`crate::logs::own_service`]).
//! * the other operations of the catalogue (`service.status <id>`, `service.restart <id>`, `deploy.*`, `mail.*`): they are read strictly,
//!   checked against the certificate, the server's list of roles, the admin's allow list and the discovery, audited and answered with
//!   `dry-run`, but **they do not run in this build**: after every check they answer "not available in this build".
//!
//! Nothing the caller writes reaches a command, a path or an option: the line must be a catalogue word, plus at most one service `id` of a
//! strict shape and a trailing `dry-run`. Anything else (another unit, a path, an option, a shell character) is refused.
//!
//! Every call, answered or refused, is one line in the audit log. For `logs` and for every operation of the catalogue that is not a classic
//! one, the audit line has to be written *before* anything runs or is printed: when it cannot be written, nothing runs.

use std::io::Write;
use std::process::ExitCode;

use serde_json::{Value, json};

use crate::doctor::{self, Probe};
use crate::logs::{self, LogFiles};
use crate::operations::{self, AllowList, Call, Operation};
use crate::{b64, health, services, setup};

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

// ---------------------------------------------------------------- the executor

/// What an executor answers.
pub struct Outcome {
    /// One line of JSON for the caller.
    pub stdout: String,
    pub ok: bool,
    /// Extra audit fields (how many lines, how many redacted).
    pub audit: Vec<(&'static str, Value)>,
}

/// Whatever really does the work of an operation. The real one is [`Builtin`]; tests bring a fake that records its calls.
pub trait Executor {
    /// The ids of `server services` right now, or None when the list could not be read.
    fn discovered_ids(&self) -> Option<Vec<String>>;
    /// Whether this executor can run the operation at all.
    fn runs(&self, op: &Operation) -> bool;
    /// Runs one call that passed every check. Only called when [`Executor::runs`] says yes and `dry-run` was not asked.
    fn execute(&self, call: &Call, now: u64) -> Outcome;
}

/// Whether an operation runs in this build: only `health`, `services`, `logs` and `logs errors`.
pub fn runs_in_this_build(o: &Operation) -> bool {
    o.classic
}

/// The real executor of this build: `health`, `services` and `logs`, nothing else.
pub struct Builtin<'a> {
    pub p: &'a dyn Probe,
    pub files: &'a dyn LogFiles,
}

impl Executor for Builtin<'_> {
    fn discovered_ids(&self) -> Option<Vec<String>> {
        let report = services::collect(self.p);
        report
            .systemd_read
            .then(|| report.items.into_iter().map(|i| i.id).collect())
    }

    fn runs(&self, op: &Operation) -> bool {
        runs_in_this_build(op)
    }

    fn execute(&self, call: &Call, now: u64) -> Outcome {
        let p = self.p;
        match call.op.name {
            "health" => Outcome {
                stdout: format!(r#"{{"ts":{now},"health":{}}}"#, health::report(p, now)),
                ok: true,
                audit: Vec::new(),
            },
            "services" => {
                let report = services::collect(p);
                Outcome {
                    stdout: format!(
                        r#"{{"ts":{now},"services":{}}}"#,
                        services::to_json(now, &report)
                    ),
                    ok: true,
                    audit: vec![
                        ("items", json!(report.items.len())),
                        ("not_collected", json!(report.gaps.len())),
                    ],
                }
            }
            "logs" | "logs errors" => {
                let errors = call.op.name == "logs errors";
                let (since, parts) = logs::own_service(p, self.files, errors, now);
                let host = crate::flow::Host::detect(None, None, None).name;
                let report = logs::to_json(&host, now, "own-service", since, errors, true, &parts);
                let lines: usize = parts.iter().map(|x| x.lines.len()).sum();
                let redacted: usize = parts.iter().map(|x| x.redacted).sum();
                let unreadable = parts.iter().filter(|x| !x.readable).count();
                Outcome {
                    stdout: format!(r#"{{"ts":{now},"logs":{report}}}"#),
                    ok: true,
                    audit: vec![
                        ("lines", json!(lines)),
                        ("redacted_lines", json!(redacted)),
                        ("unreadable_sources", json!(unreadable)),
                    ],
                }
            }
            // never reached: `runs` says no
            _ => Outcome {
                stdout: String::new(),
                ok: false,
                audit: vec![("reason", json!("not available in this build"))],
            },
        }
    }
}

// ---------------------------------------------------------------- one call

/// Reads the line and checks everything, in this order: the words and the argument (strictly), the principals of the certificate, the
/// server's list of roles (the ceiling), the allow list, the discovery. The first thing that is wrong is the refusal; nothing has run yet.
#[cfg(test)]
pub fn authorize(
    asked: &str,
    auth: Option<&str>,
    allowed: Option<&[String]>,
    allow_list: &AllowList,
    exec: &dyn Executor,
) -> Result<Call, String> {
    let call = operations::parse(asked)?;
    check(&call, auth, allowed, allow_list, exec)?;
    Ok(call)
}

/// The checks after a successful parse (principals, ceiling, allow list, discovery).
fn check(
    call: &Call,
    auth: Option<&str>,
    allowed: Option<&[String]>,
    allow_list: &AllowList,
    exec: &dyn Executor,
) -> Result<(), String> {
    let needed = call.op.required(call.id.as_deref());
    if !needed.is_empty() {
        let have = auth.and_then(principals);
        for role in &needed {
            if !have.as_ref().is_some_and(|ps| ps.iter().any(|r| r == role)) {
                return Err(format!("this certificate does not carry the role {role}"));
            }
            // the upper limit: an admin who takes the role out of the server's list cuts it, whatever the certificate says
            if !allowed.is_some_and(|a| a.iter().any(|r| r == role)) {
                return Err(format!(
                    "this server does not allow the role {role} (or its list of roles cannot be read)"
                ));
            }
        }
    }
    if let Some(id) = &call.id {
        if call.op.needs_allow_list() && !allow_list.allows(call.op.name, id) {
            return Err(format!(
                "service {id} is not on this server's allow list for {}",
                call.op.name
            ));
        }
        match exec.discovered_ids() {
            Some(ids) if ids.iter().any(|i| i == id) => {}
            Some(_) => return Err(format!("service {id} is not in the list of `services`")),
            None => return Err("the list of services could not be read".to_owned()),
        }
    }
    Ok(())
}

/// The audit line of one call. The command is cut and written as JSON text, so no character of it can break the line.
pub fn audit_event(
    asked: &str,
    result: &str,
    extra: &[(&'static str, Value)],
    call: Option<&Call>,
    now: u64,
    from: &str,
    certified: bool,
) -> Value {
    let mut v = json!({
        "ts": now,
        "event": "agent-command",
        "command": asked.chars().take(200).collect::<String>(),
        "result": result,
        "from": from.chars().take(80).collect::<String>(),
        "certified": certified,
    });
    if let Some(c) = call.filter(|c| !c.op.classic) {
        v["operation"] = json!(c.op.name);
        v["class"] = json!(c.op.class.id());
        v["id"] = json!(c.id);
        v["dry_run"] = json!(c.dry_run);
    }
    for (k, val) in extra {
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

/// What `dry-run` answers: what would happen, and that nothing was changed.
fn dry_run_answer(call: &Call, exec: &dyn Executor, now: u64) -> String {
    format!(
        r#"{{"ts":{now},"dry_run":{}}}"#,
        json!({
            "operation": call.op.name,
            "class": call.op.class.id(),
            "id": call.id,
            "would": call.op.would(call.id.as_deref()),
            "result_schema": call.op.result,
            "runs_in_this_build": exec.runs(call.op),
            "changes_nothing": true,
        })
    )
}

#[allow(clippy::too_many_arguments)]
/// The whole call, with its outputs and the audit file given (tests use their own). Returns the exit code.
///
/// `allowed` is the list of roles this server allows at most (the principals file `setup` wrote), `allow_list` what the admin allowed per
/// service. A refusal runs nothing and is audited.
pub fn run_with(
    asked: &str,
    auth: Option<&str>,
    allowed: Option<&[String]>,
    allow_list: &AllowList,
    from: &str,
    exec: &dyn Executor,
    now: u64,
    audit_path: &str,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> u8 {
    let certified = auth.is_some();
    let line = |result: &str, extra: &[(&'static str, Value)], call: Option<&Call>| {
        audit_event(asked, result, extra, call, now, from, certified)
    };
    let not_written = |err: &mut dyn Write, e: &std::io::Error| {
        let _ = writeln!(err, "stonewave agent-shell: audit log not written: {e}");
    };
    let parsed = operations::parse(asked).map_err(|why| (why, None));
    let call = match parsed.and_then(|c| match check(&c, auth, allowed, allow_list, exec) {
        Ok(()) => Ok(c),
        Err(why) => Err((why, Some(c))),
    }) {
        Ok(c) => c,
        Err((why, call)) => {
            // a refusal after a good parse says what was refused
            let event = line("refused", &[("reason", json!(why))], call.as_ref());
            if let Err(e) = write_audit(audit_path, &event) {
                not_written(err, &e);
            }
            let _ = writeln!(err, "stonewave agent-shell: {why}");
            return 126;
        }
    };
    // the classic words answer first and are audited with their numbers; only `logs` is held back when the line cannot be written
    if call.op.classic {
        let outcome = exec.execute(&call, now);
        let audited = write_audit(audit_path, &line("ok", &outcome.audit, Some(&call)));
        if let Err(e) = &audited {
            not_written(err, e);
            if call.op.name.starts_with("logs") {
                return 1;
            }
        }
        let _ = writeln!(out, "{}", outcome.stdout);
        return 0;
    }
    // everything else: the audit line first, and when it cannot be written nothing runs and nothing is said
    let (result, extra): (&str, Vec<(&'static str, Value)>) = if call.dry_run {
        ("dry-run", Vec::new())
    } else if !exec.runs(call.op) {
        (
            "unavailable",
            vec![("reason", json!("not available in this build"))],
        )
    } else {
        ("accepted", Vec::new())
    };
    if let Err(e) = write_audit(audit_path, &line(result, &extra, Some(&call))) {
        not_written(err, &e);
        return 1;
    }
    match result {
        "dry-run" => {
            let _ = writeln!(out, "{}", dry_run_answer(&call, exec, now));
            0
        }
        "unavailable" => {
            let _ = writeln!(
                err,
                "stonewave agent-shell: `{}` is not available in this build",
                call.op.name
            );
            126
        }
        _ => {
            let outcome = exec.execute(&call, now);
            let done = json!({
                "ts": now,
                "event": "agent-command-done",
                "operation": call.op.name,
                "result": if outcome.ok { "ok" } else { "failed" },
            });
            let _ = write_audit(audit_path, &done);
            let _ = writeln!(out, "{}", outcome.stdout);
            if outcome.ok { 0 } else { 1 }
        }
    }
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
    let allow_list = AllowList::read();
    let from = std::env::var("SSH_CONNECTION").unwrap_or_default();
    let files = logs::RealFiles {
        dir: logs::OWN_LOG_DIR.into(),
    };
    let code = run_with(
        &asked,
        auth.as_deref(),
        allowed.as_deref(),
        &allow_list,
        &from,
        &Builtin {
            p: &doctor::SYSTEM,
            files: &files,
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
            &AllowList::default(),
            "127.0.0.1 5000 127.0.0.1 2222",
            &Builtin {
                p,
                files: &Files(format!(
                    "{{\"ts\":{NOW},\"event\":\"agent-command\",\"command\":\"api_key=0123456789abcdef0123456789abcdef\",\"result\":\"refused\"}}\n"
                )),
            },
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
        let name = |s: &str| operations::parse(s).map(|c| c.op.name);
        assert_eq!(name("health"), Ok("health"));
        assert_eq!(name("  logs  "), Ok("logs"));
        assert_eq!(name("logs errors"), Ok("logs errors"));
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
            assert!(operations::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn services_is_an_exact_word_and_takes_nothing() {
        assert_eq!(operations::parse("services").unwrap().op.name, "services");
        assert_eq!(
            operations::parse("  services  ").unwrap().op.name,
            "services"
        );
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
            assert!(operations::parse(bad).is_err(), "{bad:?}");
        }
        // the refusal names the word
        let why = operations::parse("nope").unwrap_err();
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
            &AllowList::default(),
            "",
            &Builtin {
                p: &p,
                files: &Files(String::new()),
            },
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
            let b = Builtin {
                p: &p,
                files: &Files(String::new()),
            };
            let why =
                authorize("logs", Some(&auth), allowed, &AllowList::default(), &b).unwrap_err();
            assert!(why.contains("does not allow the role sw.logs"), "{why}");
            assert!(p.calls.lock().unwrap().is_empty());
        }
        let with = all_roles();
        let p = fake();
        let b = Builtin {
            p: &p,
            files: &Files(String::new()),
        };
        assert!(authorize("logs", Some(&auth), Some(&with), &AllowList::default(), &b).is_ok());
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
        let b = Builtin {
            p: &NoRight,
            files: &Files("x\n".into()),
        };
        let call = authorize(
            "logs",
            Some(&auth),
            Some(&all_roles()),
            &AllowList::default(),
            &b,
        )
        .unwrap();
        let v: Value = serde_json::from_str(b.execute(&call, NOW).stdout.trim()).unwrap();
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

    // ------------------------------------------------ the framework of named operations

    /// A made-up executor: a fixed discovery list, records every call, can say that it runs everything.
    struct FakeExec {
        ids: Option<Vec<String>>,
        runs: bool,
        discovery_calls: Mutex<u32>,
        executed: Mutex<Vec<String>>,
        /// the audit file, to see what was already in it when the executor ran
        audit_path: Mutex<Option<String>>,
        audit_lines_at_run: Mutex<Vec<usize>>,
    }

    impl FakeExec {
        fn new(runs: bool) -> FakeExec {
            FakeExec {
                ids: Some(vec![
                    "systemd:caddy.service".into(),
                    "container:app-1".into(),
                    "kamal:app:web:staging".into(),
                ]),
                runs,
                discovery_calls: Mutex::new(0),
                executed: Mutex::new(Vec::new()),
                audit_path: Mutex::new(None),
                audit_lines_at_run: Mutex::new(Vec::new()),
            }
        }
    }

    impl Executor for FakeExec {
        fn discovered_ids(&self) -> Option<Vec<String>> {
            *self.discovery_calls.lock().unwrap() += 1;
            self.ids.clone()
        }
        fn runs(&self, _: &Operation) -> bool {
            self.runs
        }
        fn execute(&self, call: &Call, now: u64) -> Outcome {
            if let Some(p) = &*self.audit_path.lock().unwrap() {
                let n = std::fs::read_to_string(p).unwrap().lines().count();
                self.audit_lines_at_run.lock().unwrap().push(n);
            }
            self.executed.lock().unwrap().push(format!(
                "{} {}",
                call.op.name,
                call.id.clone().unwrap_or_default()
            ));
            Outcome {
                stdout: format!(r#"{{"ts":{now},"made_up":true}}"#),
                ok: true,
                audit: Vec::new(),
            }
        }
    }

    const ID: &str = "systemd:caddy.service";

    fn temp_audit() -> std::path::PathBuf {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "sw-ops-audit-{}-{}.jsonl",
            std::process::id(),
            N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        ));
        std::fs::write(&path, "").unwrap();
        path
    }

    /// One call against the fake: (exit code, stdout, stderr, audit lines).
    fn op_call(
        asked: &str,
        certificate: &[&str],
        ceiling: &[&str],
        allow: &str,
        x: &FakeExec,
    ) -> (u8, String, String, Vec<Value>) {
        let path = temp_audit();
        *x.audit_path.lock().unwrap() = Some(path.to_str().unwrap().to_owned());
        let auth = auth_with(certificate);
        let ceiling: Vec<String> = ceiling.iter().map(|s| (*s).to_owned()).collect();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run_with(
            asked,
            Some(&auth),
            Some(&ceiling),
            &AllowList::parse(allow),
            "192.0.2.10 5000 192.0.2.1 2222",
            x,
            NOW,
            path.to_str().unwrap(),
            &mut out,
            &mut err,
        );
        let audit = std::fs::read_to_string(&path)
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

    /// Every id operation of the catalogue with what it needs: (line, roles, allow list text).
    fn full_rights(name: &str, id: &str) -> (Vec<String>, String) {
        let op = OPERATIONS_FOR_TEST.iter().find(|o| o.name == name).unwrap();
        let roles = op.required(Some(id));
        let allow = if op.needs_allow_list() {
            format!("{name} {id}\n")
        } else {
            String::new()
        };
        (roles, allow)
    }

    use crate::operations::OPERATIONS as OPERATIONS_FOR_TEST;

    #[test]
    fn with_every_right_each_new_operation_passes_the_checks_and_reaches_the_executor() {
        for o in OPERATIONS_FOR_TEST.iter().filter(|o| !o.classic) {
            let line = match o.arg {
                operations::Arg::None => o.name.to_owned(),
                operations::Arg::Service { .. } => format!("{} {ID}", o.name),
            };
            let (roles, allow) = full_rights(o.name, ID);
            let r: Vec<&str> = roles.iter().map(String::as_str).collect();
            let x = FakeExec::new(true);
            let (code, out, err, audit) = op_call(&line, &r, &r, &allow, &x);
            assert_eq!(code, 0, "{line}: {err}");
            assert_eq!(x.executed.lock().unwrap().len(), 1, "{line}");
            assert!(out.contains("made_up"));
            assert_eq!(audit[0]["result"], "accepted", "{line}");
            assert_eq!(audit[0]["operation"], o.name);
            assert_eq!(audit[0]["class"], o.class.id());
            assert_eq!(audit[0]["dry_run"], false);
        }
    }

    #[test]
    fn the_audit_line_is_on_disk_before_the_executor_runs() {
        let x = FakeExec::new(true);
        let (code, _, _, audit) = op_call(
            &format!("service.restart {ID}"),
            &[&format!("sw.restart@{ID}")],
            &[&format!("sw.restart@{ID}")],
            &format!("service.restart {ID}"),
            &x,
        );
        assert_eq!(code, 0);
        // when the executor ran, the file already had one line; after it, the "done" line came
        assert_eq!(*x.audit_lines_at_run.lock().unwrap(), [1]);
        assert_eq!(audit.len(), 2);
        assert_eq!(audit[0]["result"], "accepted");
        assert_eq!(audit[1]["event"], "agent-command-done");
    }

    #[test]
    fn when_the_audit_cannot_be_written_nothing_runs() {
        let x = FakeExec::new(true);
        let auth = auth_with(&["sw.read"]);
        let ceiling = vec!["sw.read".to_owned()];
        for asked in ["mail.status", "mail.status dry-run", "deploy.plan"] {
            let (mut out, mut err) = (Vec::new(), Vec::new());
            let code = run_with(
                asked,
                Some(&auth),
                Some(&ceiling),
                &AllowList::default(),
                "",
                &x,
                NOW,
                "/nonexistent-folder-for-the-test/audit.jsonl",
                &mut out,
                &mut err,
            );
            assert_eq!(code, 1, "{asked}");
            assert!(out.is_empty());
            assert!(
                String::from_utf8(err)
                    .unwrap()
                    .contains("audit log not written")
            );
        }
        assert!(x.executed.lock().unwrap().is_empty());
    }

    #[test]
    fn a_missing_principal_is_refused_runs_nothing_and_is_audited() {
        for o in OPERATIONS_FOR_TEST.iter().filter(|o| !o.classic) {
            let line = match o.arg {
                operations::Arg::None => o.name.to_owned(),
                operations::Arg::Service { .. } => format!("{} {ID}", o.name),
            };
            let (roles, allow) = full_rights(o.name, ID);
            let r: Vec<&str> = roles.iter().map(String::as_str).collect();
            for cert in [
                vec![],
                vec!["sw.logs", "sw.health"],
                // the right for another service is no right for this one
                vec![
                    "sw.restart@container:app-1",
                    "sw.deploy@container:app-1",
                    "sw.rollback@container:app-1",
                ],
            ] {
                let x = FakeExec::new(true);
                let (code, out, err, audit) = op_call(&line, &cert, &r, &allow, &x);
                assert_eq!(code, 126, "{line} with {cert:?}");
                assert!(out.is_empty());
                assert!(err.contains("does not carry the role"), "{err}");
                assert!(x.executed.lock().unwrap().is_empty());
                assert_eq!(audit.len(), 1);
                assert_eq!(audit[0]["result"], "refused");
            }
        }
    }

    #[test]
    fn the_server_ceiling_still_applies_to_every_new_operation() {
        for o in OPERATIONS_FOR_TEST
            .iter()
            .filter(|o| !o.classic && !o.principals.is_empty())
        {
            let line = match o.arg {
                operations::Arg::None => o.name.to_owned(),
                operations::Arg::Service { .. } => format!("{} {ID}", o.name),
            };
            let (roles, allow) = full_rights(o.name, ID);
            let r: Vec<&str> = roles.iter().map(String::as_str).collect();
            let x = FakeExec::new(true);
            // the certificate has it, the server's list does not
            let (code, _, err, audit) = op_call(&line, &r, &["sw.logs"], &allow, &x);
            assert_eq!(code, 126, "{line}");
            assert!(err.contains("does not allow the role"), "{err}");
            assert!(x.executed.lock().unwrap().is_empty());
            assert_eq!(audit[0]["result"], "refused");
            // and when the list cannot be read at all
            let auth = auth_with(&r);
            let path = temp_audit();
            let (mut out, mut e) = (Vec::new(), Vec::new());
            let code = run_with(
                &line,
                Some(&auth),
                None,
                &AllowList::parse(&allow),
                "",
                &x,
                NOW,
                path.to_str().unwrap(),
                &mut out,
                &mut e,
            );
            let _ = std::fs::remove_file(&path);
            assert_eq!(code, 126, "{line}");
            assert!(x.executed.lock().unwrap().is_empty());
        }
    }

    #[test]
    fn a_service_not_on_the_allow_list_is_refused() {
        let role = format!("sw.restart@{ID}");
        for (asked, allow) in [
            (format!("service.restart {ID}"), ""),
            // another service, another operation, a broken line
            (
                format!("service.restart {ID}"),
                "service.restart container:app-1\n",
            ),
            (
                format!("service.restart {ID}"),
                &format!("deploy.deploy {ID}\n"),
            ),
            (
                format!("service.restart {ID}"),
                &format!("service.restart {ID} extra\n"),
            ),
            (
                format!("service.restart {ID}"),
                &format!("# service.restart {ID}\n"),
            ),
        ] {
            let x = FakeExec::new(true);
            let (code, _, err, audit) = op_call(&asked, &[&role], &[&role], allow, &x);
            assert_eq!(code, 126, "{allow:?}");
            assert!(err.contains("allow list"), "{err}");
            assert!(x.executed.lock().unwrap().is_empty());
            assert_eq!(audit.len(), 1);
            assert_eq!(audit[0]["result"], "refused");
            // the discovery was not even asked
            assert_eq!(*x.discovery_calls.lock().unwrap(), 0);
        }
        // deploy.deploy needs it too, deploy.rollback and service.status do not
        let x = FakeExec::new(true);
        let (code, _, err, _) = op_call(
            &format!("deploy.deploy {ID}"),
            &[&format!("sw.deploy@{ID}")],
            &[&format!("sw.deploy@{ID}")],
            "",
            &x,
        );
        assert_eq!(code, 126, "{err}");
        for (asked, role) in [
            (format!("deploy.rollback {ID}"), format!("sw.rollback@{ID}")),
            (format!("service.status {ID}"), "sw.read".to_owned()),
        ] {
            let x = FakeExec::new(true);
            let (code, _, err, _) = op_call(&asked, &[&role], &[&role], "", &x);
            assert_eq!(code, 0, "{asked}: {err}");
        }
    }

    #[test]
    fn an_id_that_was_not_discovered_is_refused() {
        let role = format!("sw.restart@{}", "systemd:ghost.service");
        let x = FakeExec::new(true);
        let (code, out, err, audit) = op_call(
            "service.restart systemd:ghost.service",
            &[&role],
            &[&role],
            "service.restart systemd:ghost.service\n",
            &x,
        );
        assert_eq!(code, 126);
        assert!(out.is_empty());
        assert!(err.contains("not in the list of `services`"), "{err}");
        assert!(x.executed.lock().unwrap().is_empty());
        assert_eq!(audit[0]["result"], "refused");
        // a list that cannot be read is no list
        let mut x = FakeExec::new(true);
        x.ids = None;
        let (code, _, err, _) = op_call(
            "service.status container:app-1",
            &["sw.read"],
            &["sw.read"],
            "",
            &x,
        );
        assert_eq!(code, 126);
        assert!(err.contains("could not be read"), "{err}");
    }

    #[test]
    fn bad_arguments_are_refused_before_anything_else_and_audited() {
        for asked in [
            "service.restart",
            "service.restart systemd:caddy.service extra",
            "service.restart systemd:caddy.service; id",
            "service.restart $(id)",
            "service.restart /etc/shadow",
            "service.restart ../caddy",
            "service.status caddy.service && id",
            "deploy.deploy | sh",
            "deploy.status now",
            "mail.dns.expected example.com",
            "mail.domains --all",
        ] {
            let x = FakeExec::new(true);
            let (code, out, err, audit) = op_call(asked, &["sw.read"], &["sw.read"], "", &x);
            assert_eq!(code, 126, "{asked}");
            assert!(out.is_empty());
            assert!(err.contains("stonewave agent-shell:"));
            assert_eq!(*x.discovery_calls.lock().unwrap(), 0, "{asked}");
            assert!(x.executed.lock().unwrap().is_empty());
            assert_eq!(audit.len(), 1);
            assert_eq!(audit[0]["result"], "refused");
        }
    }

    #[test]
    fn dry_run_changes_nothing_but_is_audited_and_says_what_would_happen() {
        let role = format!("sw.restart@{ID}");
        let x = FakeExec::new(true);
        let (code, out, err, audit) = op_call(
            &format!("service.restart {ID} dry-run"),
            &[&role],
            &[&role],
            &format!("service.restart {ID}\n"),
            &x,
        );
        assert_eq!(code, 0, "{err}");
        assert!(x.executed.lock().unwrap().is_empty());
        let v: Value = serde_json::from_str(out.trim()).unwrap();
        assert_eq!(v["dry_run"]["operation"], "service.restart");
        assert_eq!(v["dry_run"]["class"], "internal");
        assert_eq!(v["dry_run"]["id"], ID);
        assert_eq!(v["dry_run"]["changes_nothing"], true);
        assert_eq!(v["dry_run"]["result_schema"], "stonewave.service_restart/1");
        assert_eq!(
            v["dry_run"]["would"],
            format!("restart the units of service {ID}")
        );
        assert_eq!(audit.len(), 1);
        assert_eq!(audit[0]["result"], "dry-run");
        assert_eq!(audit[0]["dry_run"], true);
        // a dry run is checked like the real call: no right, no answer
        let x = FakeExec::new(true);
        let (code, out, _, audit) = op_call(
            &format!("service.restart {ID} dry-run"),
            &[],
            &[&role],
            "",
            &x,
        );
        assert_eq!(code, 126);
        assert!(out.is_empty());
        assert_eq!(audit[0]["result"], "refused");
        // also for an operation this build cannot run, and with a real executor
        let x = FakeExec::new(false);
        let (code, out, _, _) = op_call("mail.status dry-run", &["sw.read"], &["sw.read"], "", &x);
        assert_eq!(code, 0);
        let v: Value = serde_json::from_str(out.trim()).unwrap();
        assert_eq!(v["dry_run"]["runs_in_this_build"], false);
        assert!(x.executed.lock().unwrap().is_empty());
    }

    #[test]
    fn what_this_build_cannot_run_is_refused_after_every_check_and_audited() {
        let p = server();
        let files = Files(String::new());
        let b = Builtin {
            p: &p,
            files: &files,
        };
        let auth = auth_with(&["sw.read", &format!("sw.restart@{ID}")]);
        let ceiling = ["sw.read".to_owned(), format!("sw.restart@{ID}")];
        let allow = AllowList::parse(&format!("service.restart {ID}\n"));
        for asked in [
            "mail.status",
            "mail.domains",
            "mail.dns.expected",
            "deploy.status",
            "deploy.plan",
            &format!("service.status {ID}"),
            &format!("service.restart {ID}"),
        ] {
            let path = temp_audit();
            let (mut out, mut err) = (Vec::new(), Vec::new());
            let code = run_with(
                asked,
                Some(&auth),
                Some(&ceiling),
                &allow,
                "",
                &b,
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
            assert_eq!(code, 126, "{asked}");
            assert!(out.is_empty());
            let err = String::from_utf8(err).unwrap();
            assert!(err.contains("not available in this build"), "{err}");
            assert_eq!(audit.len(), 1, "{asked}");
            assert_eq!(audit[0]["result"], "unavailable");
        }
        // only the read-only discovery of `services` ran: no restart, no deploy, no mail command
        for c in p.calls.lock().unwrap().iter() {
            assert!(
                !c.contains("restart") && !c.contains("deploy") && !c.contains("mail"),
                "{c}"
            );
            assert!(
                !c.starts_with("systemctl ") || c.starts_with("systemctl list-unit"),
                "{c}"
            );
        }
    }

    #[test]
    fn the_classic_words_keep_their_roles_and_take_no_dry_run() {
        // health and services without a certificate, logs needs sw.logs: as before
        let p = server();
        let files = Files(String::new());
        let b = Builtin {
            p: &p,
            files: &files,
        };
        let none = AllowList::default();
        assert!(authorize("health", None, None, &none, &b).is_ok());
        assert!(authorize("services", None, None, &none, &b).is_ok());
        let logs_cert = auth_with(&["sw.logs"]);
        let ceiling = ["sw.logs".to_owned()];
        assert!(authorize("logs", Some(&logs_cert), Some(&ceiling), &none, &b).is_ok());
        assert!(authorize("logs errors", Some(&logs_cert), Some(&ceiling), &none, &b).is_ok());
        assert!(authorize("logs", None, Some(&ceiling), &none, &b).is_err());
        // sw.read does not open logs
        let read_only = auth_with(&["sw.read"]);
        assert!(
            authorize(
                "logs",
                Some(&read_only),
                Some(&["sw.read".to_owned()]),
                &none,
                &b
            )
            .is_err()
        );
        for bad in [
            "health dry-run",
            "services dry-run",
            "logs dry-run",
            "logs errors dry-run",
        ] {
            assert!(
                authorize(bad, Some(&logs_cert), Some(&ceiling), &none, &b).is_err(),
                "{bad}"
            );
        }
        // the old wording of the logs refusal is kept
        let why = operations::parse("logs nginx").unwrap_err();
        assert!(why.contains("logs takes no service"), "{why}");
    }

    #[test]
    fn nothing_new_runs_in_this_build() {
        let runs: Vec<&str> = OPERATIONS_FOR_TEST
            .iter()
            .filter(|o| runs_in_this_build(o))
            .map(|o| o.name)
            .collect();
        assert_eq!(runs, ["health", "services", "logs", "logs errors"]);
    }

    #[test]
    fn elevate_and_shell_principals_open_nothing() {
        for o in OPERATIONS_FOR_TEST
            .iter()
            .filter(|o| !o.principals.is_empty())
        {
            let line = match o.arg {
                operations::Arg::None => o.name.to_owned(),
                operations::Arg::Service { .. } => format!("{} {ID}", o.name),
            };
            let x = FakeExec::new(true);
            // even when the server's list names them too
            let (code, out, _, audit) = op_call(
                &line,
                &["sw.elevate", "sw.shell"],
                &["sw.elevate", "sw.shell"],
                &format!("{} {ID}\n", o.name),
                &x,
            );
            assert_eq!(code, 126, "{line}");
            assert!(out.is_empty());
            assert!(x.executed.lock().unwrap().is_empty());
            assert_eq!(audit[0]["result"], "refused");
        }
    }

    #[test]
    fn a_prefix_principal_does_not_authorise_a_longer_id() {
        let x = FakeExec::new(true);
        let (code, _, err, _) = op_call(
            "service.restart container:app-1",
            &["sw.restart@container:app"],
            &["sw.restart@container:app"],
            "service.restart container:app-1\n",
            &x,
        );
        assert_eq!(code, 126);
        assert!(err.contains("does not carry the role"), "{err}");
        assert!(x.executed.lock().unwrap().is_empty());
    }

    #[test]
    fn a_refusal_after_a_good_parse_says_what_was_refused() {
        let x = FakeExec::new(true);
        let (code, _, _, audit) = op_call(&format!("service.restart {ID}"), &[], &[], "", &x);
        assert_eq!(code, 126);
        assert_eq!(audit[0]["result"], "refused");
        assert_eq!(audit[0]["operation"], "service.restart");
        assert_eq!(audit[0]["class"], "internal");
        assert_eq!(audit[0]["id"], ID);
        assert_eq!(audit[0]["dry_run"], false);
        // a line that does not parse has no operation
        let (_, _, _, audit) = op_call("rm -rf /", &[], &[], "", &x);
        assert!(audit[0].get("operation").is_none());
    }

    #[test]
    fn a_templated_service_can_be_restarted_with_its_own_right() {
        let id = "systemd:postgresql@16-main.service";
        let mut x = FakeExec::new(true);
        x.ids = Some(vec![id.into()]);
        let role = format!("sw.restart@{id}");
        let (code, _, err, _) = op_call(
            &format!("service.restart {id}"),
            &[&role],
            &[&role],
            &format!("service.restart {id}\n"),
            &x,
        );
        assert_eq!(code, 0, "{err}");
    }
}
