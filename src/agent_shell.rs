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
//! **The certificate that logged in is judged on every call** ([`check_certificate`]). sshd has checked its signature, its time and that one of
//! its principals is on the agent user's list. The forced command checks the rest, because sshd accepts a certificate when *one* principal
//! matches and only looks once, at login: the certificate must be a user certificate, valid now and never for more than one hour, carry only
//! principals an admin may sign (never `sw.elevate` or `sw.shell`, none unknown), be signed by a key that is in the trust list *now*, and not
//! be on the list of revoked certificates. Each refusal is exit code 126 and one audit line.
//!
//! Every call, answered or refused, is one line in the audit log. For `logs` and for every operation of the catalogue that is not a classic
//! one, the audit line has to be written *before* anything runs or is printed: when it cannot be written, nothing runs.

use std::io::Write;
use std::process::ExitCode;

use serde_json::{Value, json};

use crate::doctor::{self, Probe};
use crate::logs::{self, LogFiles};
use crate::operations::{self, AllowList, Call, Operation};
use crate::{health, services, setup, ssh_cert};

// ---------------------------------------------------------------- who is asking

/// The principals of the certificate that logged in, from `SSH_USER_AUTH` (`ExposeAuthInfo`): `publickey <type> <base64 certificate>`.
/// None when it is not a certificate this build can read (the caller is then refused).
pub fn principals(auth: &str) -> Option<Vec<String>> {
    ssh_cert::parse_auth(auth).map(|c| c.principals)
}

// ---------------------------------------------------------------- the certificate itself

/// What the server says about certificates, read fresh for every call: who it trusts as a signer and which certificates were revoked one by one.
/// `None` means the file is there and could not be read safely: the call is then refused (fail closed).
pub struct CertPolicy {
    /// The `SHA256:` fingerprints of the keys in the server's trust list (the certificate authorities sshd takes).
    pub trusted_signers: Option<Vec<String>>,
    /// `(serial, fingerprint of the signer)` of every revoked certificate.
    pub revoked: Option<Vec<(u64, String)>>,
}

/// The fingerprints of every key in a trust list (one public key per line, `#` starts a comment). A line that is not a key is skipped.
pub fn trusted_fingerprints(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| {
            let mut w = l.split_whitespace();
            w.next()?;
            ssh_cert::fingerprint_of_key(w.next()?)
        })
        .collect()
}

/// The lines of the list of revoked certificates: `<serial> <fingerprint of the signer>`, then maybe a note. `#` starts a comment. Besides the
/// entries it gives the numbers (from 1) of the lines it could not read.
pub fn revoked_lines(text: &str) -> (Vec<(u64, String)>, Vec<usize>) {
    let (mut entries, mut bad) = (Vec::new(), Vec::new());
    for (i, l) in text.lines().enumerate() {
        let l = l.trim();
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        let mut w = l.split_whitespace();
        let entry = (|| {
            let serial = w.next()?.parse().ok()?;
            let fp = w.next()?;
            ssh_cert::is_fingerprint(fp).then(|| (serial, fp.to_owned()))
        })();
        match entry {
            Some(e) => entries.push(e),
            None => bad.push(i + 1),
        }
    }
    (entries, bad)
}

/// The readable entries of the list of revoked certificates, for the tests (the commands use [`revoked_lines`], the shell [`revoked_strict`]).
#[cfg(test)]
pub fn parse_revoked(text: &str) -> Vec<(u64, String)> {
    revoked_lines(text).0
}

/// The list as the forced command needs it: `None` when any line cannot be read. A damaged entry must not quietly stop revoking, so the
/// list as a whole counts as unreadable (every call is refused until an admin fixes the line; `admin list` names it).
pub fn revoked_strict(text: &str) -> Option<Vec<(u64, String)>> {
    let (entries, bad) = revoked_lines(text);
    bad.is_empty().then_some(entries)
}

impl CertPolicy {
    /// Reads the two files of this server. A missing list of revoked certificates is an empty one; a missing trust list is not.
    pub fn read() -> CertPolicy {
        // in a debug build (the tests only) the two files can be named by the environment, like the principals file; they are then read as
        // files of the current user. A release build has no such way.
        #[cfg(debug_assertions)]
        let (trust, revoked_file, user_too) = (
            std::env::var("STONEWAVE_TEST_TRUST_FILE").unwrap_or_else(|_| setup::TRUST.to_owned()),
            std::env::var("STONEWAVE_TEST_REVOKED_FILE")
                .unwrap_or_else(|_| setup::REVOKED_SERIALS.to_owned()),
            std::env::var_os("STONEWAVE_TEST_TRUST_FILE").is_some(),
        );
        #[cfg(not(debug_assertions))]
        let (trust, revoked_file, user_too) = (
            setup::TRUST.to_owned(),
            setup::REVOKED_SERIALS.to_owned(),
            false,
        );
        let trusted_signers = read_trusted_file(&trust, user_too).map(|t| trusted_fingerprints(&t));
        let revoked = if std::path::Path::new(&revoked_file)
            .symlink_metadata()
            .is_ok()
        {
            read_trusted_file_max(&revoked_file, user_too, MAX_REVOKED_FILE)
                .and_then(|t| revoked_strict(&t))
        } else {
            Some(Vec::new())
        };
        CertPolicy {
            trusted_signers,
            revoked,
        }
    }
}

/// The answer of [`check_certificate`]: the certificate (when it could be read, for the audit line) and whether the call may go on.
pub struct CertCheck {
    pub cert: Option<ssh_cert::Cert>,
    pub verdict: Result<(), String>,
}

/// Looks at the certificate that logged in, as a whole. sshd has checked its signature, its time and that one of its principals is on the
/// agent user's list; these are the checks sshd does not do, or does only once at login (a session can outlive a revocation):
///
/// * it is a user certificate we can read;
/// * it is valid now and was never valid for more than one hour ([`ssh_cert::MAX_VALID_SECS`]);
/// * every principal is one an admin may sign: never `sw.elevate` or `sw.shell`, and none we do not know (sshd accepts a certificate when
///   *one* principal matches, so the rest has to be looked at here);
/// * the signer is in the server's trust list *now* (an untrusted signer cuts the sessions it opened, too);
/// * the certificate is not on the list of revoked certificates.
pub fn check_certificate(auth: &str, now: u64, policy: &CertPolicy) -> CertCheck {
    let Some(cert) = ssh_cert::parse_auth(auth) else {
        return CertCheck {
            cert: None,
            verdict: Err("the certificate cannot be read".to_owned()),
        };
    };
    let verdict = judge(&cert, now, policy);
    CertCheck {
        cert: Some(cert),
        verdict,
    }
}

fn judge(cert: &ssh_cert::Cert, now: u64, policy: &CertPolicy) -> Result<(), String> {
    if cert.cert_type != 1 {
        return Err("this is not a user certificate".to_owned());
    }
    if now < cert.valid_after {
        return Err("this certificate is not valid yet".to_owned());
    }
    if now >= cert.valid_before {
        return Err("this certificate has expired".to_owned());
    }
    if cert.window() > ssh_cert::MAX_VALID_SECS {
        return Err("this certificate is valid for more than one hour".to_owned());
    }
    // sshd refuses a certificate with a critical option it does not know; so does this, for a certificate that reached it another way
    if let Some(name) = cert.unknown_critical_option() {
        return Err(format!(
            "this certificate carries the critical option {} that this server cannot honour",
            name.chars().take(60).collect::<String>()
        ));
    }
    for p in &cert.principals {
        match ssh_cert::principal_allowed(p) {
            Ok(()) => {}
            Err(ssh_cert::PrincipalRefusal::Never) => {
                return Err(format!(
                    "this certificate carries the principal {p}, which no certificate for this server may carry"
                ));
            }
            Err(ssh_cert::PrincipalRefusal::Unknown) => {
                return Err(format!(
                    "this certificate carries a principal this server does not know ({})",
                    p.chars().take(60).collect::<String>()
                ));
            }
        }
    }
    let signer = cert.signer_fingerprint();
    match &policy.trusted_signers {
        Some(list) if list.contains(&signer) => {}
        Some(_) => {
            return Err(
                "this certificate was signed by a key this server does not trust".to_owned(),
            );
        }
        None => return Err("the server's list of trusted keys cannot be read".to_owned()),
    }
    match &policy.revoked {
        Some(list) if !list.iter().any(|(s, f)| *s == cert.serial && *f == signer) => Ok(()),
        Some(_) => Err("this certificate was revoked".to_owned()),
        None => Err("the server's list of revoked certificates cannot be read".to_owned()),
    }
}

/// The fields a call adds to its audit line when the certificate could be read.
fn cert_fields(cert: &ssh_cert::Cert) -> Vec<(&'static str, Value)> {
    vec![
        ("cert_serial", json!(cert.serial)),
        (
            "cert_key_id",
            json!(cert.key_id.chars().take(120).collect::<String>()),
        ),
        ("cert_signer", json!(cert.signer_fingerprint())),
        ("cert_valid_before", json!(cert.valid_before)),
    ]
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

/// Reads the line and checks everything, in this order: the words and the argument (strictly), the certificate as a whole (
/// [`check_certificate`]: a user certificate, valid now and for at most an hour, only allowed principals, a signer that is trusted now, a
/// serial that is not revoked; `run_with` does this first, on every call), the principals of the certificate for this call, the server's list
/// of roles (the ceiling), the allow list, the discovery. The first thing that is wrong is the refusal; nothing has run yet.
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
    policy: &CertPolicy,
    from: &str,
    exec: &dyn Executor,
    now: u64,
    audit_path: &str,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> u8 {
    let certified = auth.is_some();
    // the certificate as a whole first (time, principals, signer, revocation), every call: a session can outlive a revocation
    let cert_check = auth.map(|a| check_certificate(a, now, policy));
    let cert_extra: Vec<(&'static str, Value)> = cert_check
        .as_ref()
        .and_then(|c| c.cert.as_ref())
        .map(cert_fields)
        .unwrap_or_default();
    let line = |result: &str, extra: &[(&'static str, Value)], call: Option<&Call>| {
        let mut all = cert_extra.clone();
        all.extend_from_slice(extra);
        audit_event(asked, result, &all, call, now, from, certified)
    };
    let not_written = |err: &mut dyn Write, e: &std::io::Error| {
        let _ = writeln!(err, "stonewave agent-shell: audit log not written: {e}");
    };
    let parsed = operations::parse(asked).map_err(|why| (why, None));
    let call = match parsed.and_then(|c| {
        let refused = cert_check
            .as_ref()
            .and_then(|k| k.verdict.clone().err())
            .or_else(|| check(&c, auth, allowed, allow_list, exec).err());
        match refused {
            None => Ok(c),
            Some(why) => Err((why, Some(c))),
        }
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
/// The list of revoked certificates may be longer than the others (one line per certificate; about 10,000), and is still bounded.
pub const MAX_REVOKED_FILE: u64 = 1024 * 1024;

/// Reads a small file that is not a link and belongs to root or (when `user_too`) to this user. None when anything is off: the caller then
/// fails closed.
pub fn read_trusted_file(path: &str, user_too: bool) -> Option<String> {
    read_trusted_file_max(path, user_too, MAX_TRUSTED_FILE)
}

/// [`read_trusted_file`] with another size limit.
pub fn read_trusted_file_max(path: &str, user_too: bool, max: u64) -> Option<String> {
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
    if !meta.is_file() || meta.len() > max {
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
    f.take(max).read_to_string(&mut text).ok()?;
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
    let policy = CertPolicy::read();
    let from = std::env::var("SSH_CONNECTION").unwrap_or_default();
    let files = logs::RealFiles {
        dir: logs::OWN_LOG_DIR.into(),
    };
    let code = run_with(
        &asked,
        auth.as_deref(),
        allowed.as_deref(),
        &allow_list,
        &policy,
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

    /// `SSH_USER_AUTH` of a made-up certificate with these principals: valid now for 15 minutes, signed by the made-up key 1, serial 7.
    fn auth_with(principals: &[&str]) -> String {
        ssh_cert::fake::auth(&ssh_cert::fake::Spec::new(NOW, principals))
    }

    /// The server's view of the world for the tests: it trusts the made-up key 1 and has revoked nothing.
    fn policy() -> CertPolicy {
        CertPolicy {
            trusted_signers: Some(vec![ssh_cert::fake::signer_fingerprint(1)]),
            revoked: Some(Vec::new()),
        }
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
            &policy(),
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
            &policy(),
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
            &policy(),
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
                &policy(),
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
                &policy(),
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
                &policy(),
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

    // ------------------------------------------------ the certificate as a whole

    use crate::b64;
    use crate::ssh_cert::fake::{self, Spec};

    /// One call with this certificate and this view of the server: (exit code, stdout, stderr, audit lines). The server's ceiling lets
    /// every role through, so a refusal here is the certificate's.
    fn cert_call(
        asked: &str,
        spec: &Spec,
        policy: &CertPolicy,
        x: &FakeExec,
    ) -> (u8, String, String, Vec<Value>) {
        let path = temp_audit();
        *x.audit_path.lock().unwrap() = Some(path.to_str().unwrap().to_owned());
        let auth = fake::auth(spec);
        let ceiling = all_roles();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run_with(
            asked,
            Some(&auth),
            Some(&ceiling),
            &AllowList::parse(&format!("service.restart {ID}\n")),
            policy,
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

    /// Every call the framework knows, to try each refusal on all of them.
    const EVERY_CALL: [&str; 6] = [
        "health",
        "services",
        "logs",
        "service.status systemd:caddy.service",
        "service.restart systemd:caddy.service",
        "service.restart systemd:caddy.service dry-run",
    ];

    /// The certificate is refused whatever is asked: exit 126, one audit line that says so (and whose certificate it was), nothing run and
    /// nothing said on stdout.
    fn assert_refused_everywhere(spec: &Spec, policy: &CertPolicy, reason: &str) {
        for asked in EVERY_CALL {
            let x = FakeExec::new(true);
            let (code, out, err, audit) = cert_call(asked, spec, policy, &x);
            assert_eq!(code, 126, "{asked}: {err}");
            assert!(out.is_empty(), "{asked}: {out}");
            assert!(err.contains(reason), "{asked}: {err}");
            assert!(x.executed.lock().unwrap().is_empty(), "{asked}");
            assert_eq!(
                *x.discovery_calls.lock().unwrap(),
                0,
                "{asked}: nothing was looked at"
            );
            assert_eq!(audit.len(), 1, "{asked}");
            assert_eq!(audit[0]["result"], "refused", "{asked}");
            assert!(
                audit[0]["reason"].as_str().unwrap().contains(reason),
                "{asked}"
            );
            assert_eq!(audit[0]["certified"], true);
            assert_eq!(audit[0]["cert_serial"], spec.serial);
        }
    }

    #[test]
    fn a_good_certificate_passes_and_its_serial_and_signer_are_in_the_audit_line() {
        let x = FakeExec::new(true);
        let spec = Spec::new(NOW, &["sw.read", &format!("sw.restart@{ID}")]);
        let (code, _, err, audit) = cert_call("health", &spec, &policy(), &x);
        assert_eq!(code, 0, "{err}");
        assert_eq!(audit[0]["result"], "ok");
        assert_eq!(audit[0]["cert_serial"], 7);
        assert_eq!(audit[0]["cert_key_id"], "made-up id");
        assert_eq!(audit[0]["cert_signer"], fake::signer_fingerprint(1));
        assert_eq!(audit[0]["cert_valid_before"], NOW + 840);
        // exactly one hour is the longest that passes
        let mut spec = Spec::new(NOW, &["sw.read"]);
        spec.valid_after = NOW - 10;
        spec.valid_before = NOW - 10 + 3600;
        assert_eq!(
            cert_call("health", &spec, &policy(), &FakeExec::new(true)).0,
            0
        );
    }

    #[test]
    fn a_certificate_signed_by_a_key_the_server_does_not_trust_is_refused() {
        let mut spec = Spec::new(NOW, &["sw.read"]);
        spec.signer = 2; // made-up key 2: not in the trust list
        assert_refused_everywhere(&spec, &policy(), "does not trust");
    }

    #[test]
    fn a_certificate_whose_signer_was_untrusted_afterwards_is_refused_at_its_next_call() {
        let spec = Spec::new(NOW, &["sw.read"]);
        // the same certificate: fine while its signer is in the list, refused the moment the list no longer has it
        assert_eq!(
            cert_call("health", &spec, &policy(), &FakeExec::new(true)).0,
            0
        );
        let untrusted = CertPolicy {
            trusted_signers: Some(vec![fake::signer_fingerprint(2)]),
            revoked: Some(Vec::new()),
        };
        assert_refused_everywhere(&spec, &untrusted, "does not trust");
        let empty = CertPolicy {
            trusted_signers: Some(Vec::new()),
            revoked: Some(Vec::new()),
        };
        assert_refused_everywhere(&spec, &empty, "does not trust");
    }

    #[test]
    fn an_expired_certificate_is_refused() {
        let mut spec = Spec::new(NOW, &["sw.read"]);
        spec.valid_after = NOW - 900;
        spec.valid_before = NOW; // ends this very second: not valid at NOW any more
        assert_refused_everywhere(&spec, &policy(), "expired");
        spec.valid_before = NOW - 1;
        assert_refused_everywhere(&spec, &policy(), "expired");
    }

    #[test]
    fn a_certificate_that_is_not_valid_yet_is_refused() {
        let mut spec = Spec::new(NOW, &["sw.read"]);
        spec.valid_after = NOW + 1;
        spec.valid_before = NOW + 900;
        assert_refused_everywhere(&spec, &policy(), "not valid yet");
    }

    #[test]
    fn a_certificate_made_for_more_than_one_hour_is_refused_even_while_it_is_valid() {
        let mut spec = Spec::new(NOW, &["sw.read"]);
        spec.valid_after = NOW - 10;
        spec.valid_before = NOW - 10 + 3601;
        assert_refused_everywhere(&spec, &policy(), "more than one hour");
        // a certificate that never ends
        spec.valid_before = u64::MAX;
        assert_refused_everywhere(&spec, &policy(), "more than one hour");
        spec.valid_after = 0;
        assert_refused_everywhere(&spec, &policy(), "more than one hour");
    }

    #[test]
    fn a_certificate_with_elevate_or_shell_is_refused_whatever_else_it_carries() {
        for never in ["sw.elevate", "sw.shell"] {
            // the server's own list may even name them: the whole certificate is refused, also for calls that need no right
            let spec = Spec::new(NOW, &["sw.read", "sw.logs", never]);
            assert_refused_everywhere(&spec, &policy(), never);
            let only = Spec::new(NOW, &[never]);
            assert_refused_everywhere(&only, &policy(), never);
        }
    }

    #[test]
    fn a_certificate_with_an_unknown_principal_is_refused() {
        for unknown in [
            "sw.admin",
            "root",
            "sw.restart",
            "sw.restart@../../x",
            "sw.read@x",
        ] {
            let spec = Spec::new(NOW, &["sw.read", unknown]);
            assert_refused_everywhere(&spec, &policy(), "does not know");
        }
    }

    /// A certificate signed by an ECDSA P-256 key, an hour long, with the rights of an agent, `force-command` and `source-address` as critical
    /// options, an extension with a value, and a long key id with colons and equals signs.
    fn with_options_and_extension(now: u64) -> (Spec, CertPolicy) {
        let mut ca = Vec::new();
        for part in [&b"ecdsa-sha2-nistp256"[..], b"nistp256", &[4u8; 65]] {
            ca.extend((part.len() as u32).to_be_bytes());
            ca.extend(part);
        }
        let mut spec = Spec::new(
            now,
            &[
                "sw.read",
                "sw.logs",
                "sw.health",
                "sw.restart@systemd:caddy.service",
                "sw.deploy@systemd:caddy.service",
            ],
        );
        spec.serial = 41;
        spec.key_id = "example-grant-7:by=sam:agent=agent-1".into();
        spec.valid_after = now - 10;
        spec.valid_before = now - 10 + 3600;
        spec.critical = vec![
            ("force-command".into(), "agent-shell".into()),
            ("source-address".into(), "127.0.0.1".into()),
        ];
        spec.extensions = vec![("example-ext@example.com".into(), "server-1".into())];
        let policy = CertPolicy {
            trusted_signers: Some(vec![ssh_cert::fingerprint(&ca)]),
            revoked: Some(Vec::new()),
        };
        spec.signer_blob = Some(ca);
        (spec, policy)
    }

    #[test]
    fn a_certificate_with_options_and_an_extension_is_accepted_and_its_key_id_is_audited_as_it_is()
    {
        let (spec, policy) = with_options_and_extension(NOW);
        {
            let asked = "health";
            let x = FakeExec::new(true);
            let (code, _, err, audit) = cert_call(asked, &spec, &policy, &x);
            assert_eq!(code, 0, "{asked}: {err}");
            assert_eq!(
                audit[0]["cert_key_id"],
                "example-grant-7:by=sam:agent=agent-1"
            );
            assert_eq!(audit[0]["cert_serial"], 41);
            assert_eq!(
                audit[0]["cert_signer"],
                policy.trusted_signers.as_ref().unwrap()[0]
            );
            // nothing of the certificate but the facts above: no key, no signature, no option value
            let line = audit[0].to_string();
            assert!(
                !line.contains("127.0.0.1") && !line.contains("server-1"),
                "{line}"
            );
        }
    }

    #[test]
    fn the_same_certificate_is_refused_when_the_signer_is_not_trusted_or_it_is_too_long_or_has_a_right_that_never_exists()
     {
        let (spec, policy) = with_options_and_extension(NOW);
        let other = CertPolicy {
            trusted_signers: Some(vec![fake::signer_fingerprint(2)]),
            revoked: Some(Vec::new()),
        };
        assert_refused_everywhere(&spec, &other, "does not trust");
        let mut long = spec.clone();
        long.valid_before = long.valid_after + 3601;
        assert_refused_everywhere(&long, &policy, "more than one hour");
        for never in ["sw.elevate", "sw.shell"] {
            let mut s = spec.clone();
            s.principals.push(never.to_owned());
            assert_refused_everywhere(&s, &policy, never);
        }
        // a one-time certificate of five minutes with `sw.elevate` is refused too: this server never has that right
        let mut once = spec.clone();
        once.valid_before = once.valid_after + 300;
        once.principals = vec!["sw.elevate".to_owned()];
        assert_refused_everywhere(&once, &policy, "sw.elevate");
    }

    #[test]
    fn critical_options_and_extensions_that_openssh_knows_are_no_reason_to_refuse_but_an_unknown_critical_option_is()
     {
        let (mut spec, policy) = with_options_and_extension(NOW);
        spec.critical
            .push(("verify-required".into(), String::new()));
        spec.extensions.push(("permit-pty".into(), String::new()));
        spec.extensions
            .push(("something-new@example.com".into(), "x".into()));
        let x = FakeExec::new(true);
        assert_eq!(cert_call("health", &spec, &policy, &x).0, 0);
        // a critical option nobody can honour: sshd would not have let it in, and this does not serve it either
        let mut bad = spec.clone();
        bad.critical
            .push(("require-hardware@example.com".into(), "yes".into()));
        assert_refused_everywhere(
            &bad,
            &policy,
            "critical option require-hardware@example.com",
        );
        // the same name as an extension is only an extension
        let mut ext = spec.clone();
        ext.extensions
            .push(("require-hardware@example.com".into(), "yes".into()));
        assert_eq!(
            cert_call("health", &ext, &policy, &FakeExec::new(true)).0,
            0
        );
    }

    #[test]
    fn a_revoked_certificate_is_refused_but_only_that_serial_of_that_signer() {
        let spec = Spec::new(NOW, &["sw.read"]);
        let signer = fake::signer_fingerprint(1);
        let revoked = |serial: u64, fp: &str| CertPolicy {
            trusted_signers: Some(vec![
                fake::signer_fingerprint(1),
                fake::signer_fingerprint(2),
            ]),
            revoked: Some(vec![(serial, fp.to_owned())]),
        };
        assert_refused_everywhere(&spec, &revoked(7, &signer), "revoked");
        // another serial, or the same serial of another key, is another certificate
        assert_eq!(
            cert_call("health", &spec, &revoked(8, &signer), &FakeExec::new(true)).0,
            0
        );
        assert_eq!(
            cert_call(
                "health",
                &spec,
                &revoked(7, &fake::signer_fingerprint(2)),
                &FakeExec::new(true)
            )
            .0,
            0
        );
    }

    #[test]
    fn when_a_list_cannot_be_read_the_certificate_is_refused() {
        let spec = Spec::new(NOW, &["sw.read"]);
        let no_trust = CertPolicy {
            trusted_signers: None,
            revoked: Some(Vec::new()),
        };
        assert_refused_everywhere(&spec, &no_trust, "list of trusted keys cannot be read");
        let no_revoked = CertPolicy {
            trusted_signers: policy().trusted_signers,
            revoked: None,
        };
        assert_refused_everywhere(
            &spec,
            &no_revoked,
            "list of revoked certificates cannot be read",
        );
    }

    #[test]
    fn a_host_certificate_and_a_certificate_that_cannot_be_read_are_refused() {
        let mut spec = Spec::new(NOW, &["sw.read"]);
        spec.cert_type = 2;
        assert_refused_everywhere(&spec, &policy(), "not a user certificate");
        // text that is not a certificate: refused, audited, and the audit line has no certificate fields
        for auth in ["garbage", "publickey ssh-ed25519 AAAA", ""] {
            let x = FakeExec::new(true);
            let path = temp_audit();
            let (mut out, mut err) = (Vec::new(), Vec::new());
            let code = run_with(
                "health",
                Some(auth),
                Some(&all_roles()),
                &AllowList::default(),
                &policy(),
                "",
                &x,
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
            assert_eq!(code, 126, "{auth:?}");
            assert!(out.is_empty());
            assert!(String::from_utf8(err).unwrap().contains("cannot be read"));
            assert_eq!(audit[0]["result"], "refused");
            assert!(audit[0].get("cert_serial").is_none());
        }
    }

    #[test]
    fn the_trust_list_and_the_revoked_list_are_read_leniently_but_never_trust_more_than_they_say() {
        let a = fake::signer_fingerprint(1);
        let b64key = |n: u8| b64::encode(&fake::signer(n));
        let text = format!(
            "# admin keys\n\nssh-ed25519 {} Sam admin\nssh-rsa {} hand-made\nnot a key\nssh-ed25519 !!!notbase64 x\n",
            b64key(1),
            b64key(3)
        );
        let list = trusted_fingerprints(&text);
        assert!(list.contains(&a) && list.contains(&fake::signer_fingerprint(3)));
        assert_eq!(list.len(), 2, "{list:?}");
        assert!(trusted_fingerprints("").is_empty());
        let revoked = parse_revoked(&format!(
            "# header\n12 {a}\n13 {a} a note\nx {a}\n14 not-a-fingerprint\n15\n"
        ));
        assert_eq!(revoked, vec![(12, a.clone()), (13, a.clone())]);
        // the shell's reading is strict: one line it cannot read makes the whole list unreadable, and it says which lines
        let text = format!("# header\n12 {a}\nx {a}\n14 not-a-fingerprint\n15\n");
        assert_eq!(revoked_strict(&text), None);
        assert_eq!(revoked_lines(&text).1, vec![3, 4, 5]);
        assert_eq!(
            revoked_strict(&format!("# header\n\n12 {a}\n13 {a} a note\n")),
            Some(vec![(12, a.clone()), (13, a)])
        );
        assert_eq!(revoked_strict(""), Some(Vec::new()));
    }

    #[test]
    fn a_list_of_revoked_certificates_with_a_damaged_line_refuses_every_call() {
        let spec = Spec::new(NOW, &["sw.read"]);
        // the policy as `CertPolicy::read` makes it from a damaged file: the list is unreadable (None)
        let damaged = format!("12 {}\nthis line is damaged\n", fake::signer_fingerprint(1));
        let policy = CertPolicy {
            trusted_signers: Some(vec![fake::signer_fingerprint(1)]),
            revoked: revoked_strict(&damaged),
        };
        assert!(policy.revoked.is_none());
        assert_refused_everywhere(
            &spec,
            &policy,
            "list of revoked certificates cannot be read",
        );
    }

    #[test]
    fn the_list_of_revoked_certificates_may_hold_thousands_of_entries_and_is_still_bounded() {
        use std::io::Write;
        let a = fake::signer_fingerprint(1);
        let dir = std::env::temp_dir().join(format!("sw-revoked-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let big = dir.join("big");
        let mut f = std::fs::File::create(&big).unwrap();
        for n in 1..=5000u64 {
            writeln!(f, "{n} {a}").unwrap();
        }
        drop(f);
        // far past the 64 KiB of the other lists, inside the limit of this one
        let len = std::fs::metadata(&big).unwrap().len();
        assert!(len > MAX_TRUSTED_FILE && len < MAX_REVOKED_FILE, "{len}");
        let path = big.to_str().unwrap();
        // (a file of the test's own user: the test passes `user_too`)
        let text = read_trusted_file_max(path, true, MAX_REVOKED_FILE);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&big).unwrap().permissions().mode() & 0o022;
            if mode == 0 {
                assert_eq!(revoked_strict(&text.unwrap()).unwrap().len(), 5000);
            }
        }
        #[cfg(not(unix))]
        assert_eq!(revoked_strict(&text.unwrap()).unwrap().len(), 5000);
        // the bound still holds: the same file is refused when the limit is lower
        assert_eq!(read_trusted_file_max(path, true, 1000), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
