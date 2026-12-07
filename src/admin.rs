//! `stonewave admin`: the interim signer for agent certificates, and the commands that make a server trust it.
//!
//! **On the admin's own PC** (any system with `ssh-keygen`):
//!
//! * `admin init` makes the admin signing key and prints only its PUBLIC half. The key is an ed25519 key file, protected by a passphrase that
//!   `ssh-keygen` itself asks for on the terminal. This program never sees the passphrase, never puts it on a command line and never keeps it
//!   in the environment.
//! * `admin sign --key <agent public key> --principal <p> ... --valid <duration>` makes a short-lived SSH certificate for an agent key, with
//!   `ssh-keygen -s`, which asks for the passphrase again. Every principal is checked against an allow list in code first
//!   ([`crate::ssh_cert::principal_allowed`]); `sw.elevate` and `sw.shell` are refused before the key is touched. The validity is 15 minutes
//!   and at most one hour: a hard cap, not an option. Every certificate has its own serial number.
//!
//! **On the server, as root** (see [`crate::admin_server`]): `admin trust`, `admin untrust`, `admin list` and `admin revoke-cert`.
//!
//! The honest limit: a key file on the PC can be used by a program that runs on that PC as the same user. That is why every `sign` asks for
//! the passphrase, and why the certificates are short. A hardware or keychain store for the key is a later step. A later version of
//! the Wave app signs the same kind of certificate for the same trust list; then the interim ends with one `admin untrust` and nothing else
//! on the server.
//!
//! Humans only: `init` and `sign` ask a question on the terminal, so they refuse with `--no-input`, in agent mode and when stdin is not a
//! terminal. Agent mode refuses all of `admin` anyway (the actions are people-only in `actions.rs`).

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde_json::{Value, json};

use crate::admin_server::{self, Which};
use crate::agent::exec::System as SystemExec;
use crate::agent::key::{Acl, atomic_write, ensure_private_dir};
use crate::lang::Lang;
use crate::platform::{self, Os};
use crate::setup::Sys;
use crate::ssh_cert::{self, DEFAULT_VALID_SECS, MAX_PRINCIPALS, MAX_VALID_SECS};

pub const INIT_SCHEMA: &str = "stonewave.admin_init/1";
pub const SIGN_SCHEMA: &str = "stonewave.admin_sign/1";

/// The folder of this tool's admin files, inside the user's config folder (`%LOCALAPPDATA%` on Windows). It is not the folder of the agent
/// key and not the folder of the account sign-in.
pub const DIR_NAME: &str = "stonewave-admin";
const KEY_FILE: &str = "admin_signing_key";
const PUB_FILE: &str = "admin_signing_key.pub";
const SERIAL_FILE: &str = "serial";
const LOCK_FILE: &str = "serial.lock";
/// A public key file is a line or two; this is more than enough and keeps a wrong file (a disk image) from being read.
const MAX_KEY_FILE: u64 = 4096;

// ---------------------------------------------------------------- failures

/// Why a command did not do its job: the exit code and the sentence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub code: u8,
    pub msg: String,
}

fn fail(code: u8, msg: impl Into<String>) -> Failure {
    Failure {
        code,
        msg: msg.into(),
    }
}

/// 1 something went wrong, 2 the command line (or the way it is run) is wrong, 4 this machine cannot do it.
const E_FAILED: u8 = 1;
const E_USAGE: u8 = 2;
const E_NOT_HERE: u8 = 4;

// ---------------------------------------------------------------- files

/// The admin files of one PC.
#[derive(Debug, Clone)]
pub struct Paths {
    pub dir: PathBuf,
}

impl Paths {
    pub fn new(dir: PathBuf) -> Paths {
        Paths { dir }
    }

    /// `<config>/stonewave-admin`, from the environment (`get` reads one variable), next to the folder `wave` that holds the agent key.
    pub fn resolve(
        os: crate::agent::dirs::Os,
        get: &dyn Fn(&str) -> Option<String>,
    ) -> Result<(Paths, String), String> {
        let d = crate::agent::dirs::Dirs::resolve(os, get)?;
        let root = d
            .config
            .parent()
            .ok_or("cannot find your config folder")?
            .to_path_buf();
        Ok((Paths::new(root.join(DIR_NAME)), d.win_user))
    }

    pub fn key(&self) -> PathBuf {
        self.dir.join(KEY_FILE)
    }

    pub fn public(&self) -> PathBuf {
        self.dir.join(PUB_FILE)
    }

    fn serial(&self) -> PathBuf {
        self.dir.join(SERIAL_FILE)
    }

    fn lock(&self) -> PathBuf {
        self.dir.join(LOCK_FILE)
    }
}

/// How far before the moment of signing a certificate starts (clock skew between this PC and the server). Not part of the validity.
pub const BACKDATE_SECS: u64 = 60;
/// The shortest certificate `sign` makes: the window starts [`BACKDATE_SECS`] early, so anything shorter than two minutes would be
/// over (or nearly) at the moment it is signed.
pub const MIN_VALID_SECS: u64 = 120;

/// The path with the folder resolved (the file does not have to exist yet) and a link followed, so that another spelling of the same
/// place (`./`, `..`, a link, another case on Windows) compares equal.
fn resolved(p: &Path) -> PathBuf {
    if let Ok(c) = std::fs::canonicalize(p) {
        return c;
    }
    let dir = match p.parent() {
        Some(d) if !d.as_os_str().is_empty() => std::fs::canonicalize(d),
        _ => std::fs::canonicalize("."),
    };
    match (dir, p.file_name()) {
        (Ok(d), Some(n)) => d.join(n),
        _ => p.to_path_buf(),
    }
}

/// Whether writing the certificate to `out` would replace a key file: the agent's key, or anything of the admin folder (the private key,
/// its public half, the serial and its lock), however the path is spelled.
fn protects_a_key_file(out: &Path, agent_key: &Path, paths: &Paths) -> bool {
    let target = resolved(out);
    let admin_dir = resolved(&paths.dir);
    target == resolved(agent_key) || target.starts_with(&admin_dir)
}

fn exists(p: &Path) -> bool {
    p.symlink_metadata().is_ok()
}

/// Reads a small text file; refuses a big one without reading it all.
fn read_small(path: &Path, what: &str, lang: Lang) -> Result<String, Failure> {
    let f = std::fs::File::open(path).map_err(|e| {
        fail(
            E_USAGE,
            lang.pick(
                format!(
                    "{what} ({}) lässt sich nicht lesen: {}",
                    path.display(),
                    e.kind()
                ),
                format!("cannot read {what} ({}): {}", path.display(), e.kind()),
            ),
        )
    })?;
    let mut text = String::new();
    f.take(MAX_KEY_FILE + 1)
        .read_to_string(&mut text)
        .map_err(|e| {
            fail(
                E_USAGE,
                lang.pick(
                    format!(
                        "{what} ({}) ist keine Textdatei: {}",
                        path.display(),
                        e.kind()
                    ),
                    format!(
                        "{what} ({}) is not a text file: {}",
                        path.display(),
                        e.kind()
                    ),
                ),
            )
        })?;
    if text.len() as u64 > MAX_KEY_FILE {
        return Err(fail(
            E_USAGE,
            lang.pick(
                format!(
                    "{what} ({}) ist zu groß für einen öffentlichen Schlüssel",
                    path.display()
                ),
                format!("{what} ({}) is too big for a public key", path.display()),
            ),
        ));
    }
    Ok(text)
}

// ---------------------------------------------------------------- ssh-keygen

/// What `ssh-keygen` answered.
#[derive(Debug, Clone, Default)]
pub struct KeygenRun {
    pub ok: bool,
}

/// The `ssh-keygen` of this machine. The tests bring a fake.
pub trait Keygen {
    /// Whether the program is there at all.
    fn available(&self) -> bool;
    /// Runs it with these arguments. With `terminal`, its standard input and error stay on the terminal, so that it can ask for a passphrase
    /// (a passphrase never goes through this program); otherwise it gets no input and its output is collected.
    fn run(&self, args: &[String], terminal: bool) -> std::io::Result<KeygenRun>;
}

/// The real `ssh-keygen`, found on the PATH.
pub struct SystemKeygen;

impl Keygen for SystemKeygen {
    fn available(&self) -> bool {
        std::process::Command::new("ssh-keygen")
            .arg("-?")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok()
    }

    fn run(&self, args: &[String], terminal: bool) -> std::io::Result<KeygenRun> {
        use std::process::{Command, Stdio};
        let mut c = Command::new("ssh-keygen");
        c.args(args).stdout(Stdio::null());
        if terminal {
            c.stdin(Stdio::inherit()).stderr(Stdio::inherit());
            let status = c.status()?;
            return Ok(KeygenRun {
                ok: status.success(),
            });
        }
        let status = c.stdin(Stdio::null()).stderr(Stdio::null()).status()?;
        Ok(KeygenRun {
            ok: status.success(),
        })
    }
}

fn no_keygen(lang: Lang) -> Failure {
    fail(
        E_NOT_HERE,
        lang.pick(
            "ssh-keygen fehlt auf diesem Computer. Es gehört zu OpenSSH: unter Windows ist es in \"Optionale Features\" (OpenSSH-Client) oder in Git for Windows, auf dem Mac und unter Linux ist es meist schon da. Danach noch einmal.",
            "ssh-keygen is missing on this computer. It comes with OpenSSH: on Windows it is an optional feature (OpenSSH Client) or part of Git for Windows, on a Mac and on Linux it is usually there already. Then try again.",
        ),
    )
}

// ---------------------------------------------------------------- the request

/// `15m`, `1h`, `90s`, `1h30m`: whole seconds, minutes or hours, each with its unit. At least one second, at most one hour.
pub fn parse_duration(s: &str, lang: Lang) -> Result<u64, String> {
    let bad = || {
        lang.pick(
            format!("--valid {s:?}: gemeint ist eine Dauer wie 15m, 1h oder 90s (höchstens 1h)"),
            format!("--valid {s:?}: expected a duration like 15m, 1h or 90s (1h at most)"),
        )
    };
    if s.is_empty() || s.len() > 20 {
        return Err(bad());
    }
    let (mut total, mut digits) = (0u64, String::new());
    for c in s.chars() {
        if c.is_ascii_digit() {
            digits.push(c);
            continue;
        }
        let unit = match c {
            's' => 1,
            'm' => 60,
            'h' => 3600,
            _ => return Err(bad()),
        };
        let n: u64 = digits.parse().map_err(|_| bad())?;
        digits.clear();
        total = n
            .checked_mul(unit)
            .and_then(|x| total.checked_add(x))
            .ok_or_else(bad)?;
    }
    if !digits.is_empty() || total == 0 {
        return Err(bad());
    }
    if total < MIN_VALID_SECS {
        return Err(too_short(s, lang));
    }
    if total > MAX_VALID_SECS {
        return Err(lang.pick(
            format!("--valid {s}: ein Zertifikat gilt höchstens 1 Stunde (das ist fest eingebaut)"),
            format!("--valid {s}: a certificate is valid for 1 hour at most (this is built in)"),
        ));
    }
    Ok(total)
}

fn too_short(s: &str, lang: Lang) -> String {
    lang.pick(
        format!(
            "--valid {s}: mindestens 2 Minuten (das Zeitfenster beginnt eine Minute vor dem Unterschreiben, wegen abweichender Uhren; ein kürzeres Zertifikat wäre sofort abgelaufen)"
        ),
        format!(
            "--valid {s}: 2 minutes at least (the window starts a minute before the moment of signing, for clocks that differ; a shorter certificate would be over at once)"
        ),
    )
}

/// The text that names the identity in the key id: letters, digits and ` ._@:-`, at most 60 characters. Anything else becomes `_`.
pub fn clean_identity(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || " ._@:-".contains(c) {
                c
            } else {
                '_'
            }
        })
        .take(60)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// Checks the principals against the allow list and removes duplicates, in order. Nothing has touched a key yet.
pub fn check_principals(given: &[String], lang: Lang) -> Result<Vec<String>, String> {
    if given.is_empty() {
        return Err(lang
            .pick(
                "gib mindestens ein Recht an: --principal sw.read (erlaubt: sw.health, sw.logs, sw.read, sw.restart@<id>, sw.deploy@<id>, sw.rollback@<id>)",
                "give at least one right: --principal sw.read (allowed: sw.health, sw.logs, sw.read, sw.restart@<id>, sw.deploy@<id>, sw.rollback@<id>)",
            )
            .to_owned());
    }
    let mut out: Vec<String> = Vec::new();
    for p in given {
        match ssh_cert::principal_allowed(p) {
            Ok(()) => {}
            Err(ssh_cert::PrincipalRefusal::Never) => {
                return Err(lang.pick(
                    format!(
                        "{:?} wird von diesem Programm nie unterschrieben: sw.elevate und sw.shell gibt es hier nicht. Es wurde nichts angefasst.",
                        p.chars().take(60).collect::<String>()
                    ),
                    format!(
                        "{:?} is never signed by this program: sw.elevate and sw.shell do not exist here. Nothing was touched.",
                        p.chars().take(60).collect::<String>()
                    ),
                ));
            }
            Err(ssh_cert::PrincipalRefusal::Unknown) => {
                return Err(lang.pick(
                    format!(
                        "{:?} ist kein Recht, das hier unterschrieben werden darf (erlaubt: sw.health, sw.logs, sw.read, sw.restart@<id>, sw.deploy@<id>, sw.rollback@<id>)",
                        p.chars().take(60).collect::<String>()
                    ),
                    format!(
                        "{:?} is not a right this program signs (allowed: sw.health, sw.logs, sw.read, sw.restart@<id>, sw.deploy@<id>, sw.rollback@<id>)",
                        p.chars().take(60).collect::<String>()
                    ),
                ));
            }
        }
        if !out.contains(p) {
            out.push(p.clone());
        }
    }
    if out.len() > MAX_PRINCIPALS {
        return Err(lang.pick(
            format!("höchstens {MAX_PRINCIPALS} Rechte in einem Zertifikat"),
            format!("at most {MAX_PRINCIPALS} rights in one certificate"),
        ));
    }
    Ok(out)
}

/// What `admin sign` is asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignRequest {
    /// The public key file of the agent.
    pub agent_key: PathBuf,
    pub principals: Vec<String>,
    pub valid_secs: u64,
    pub identity: String,
    /// Where the certificate goes; next to the agent key when not given.
    pub out: Option<PathBuf>,
}

/// What `admin sign` made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signed {
    pub file: PathBuf,
    pub serial: u64,
    pub key_id: String,
    pub principals: Vec<String>,
    pub valid_after: u64,
    pub valid_before: u64,
    /// The fingerprint of the admin key that signed it.
    pub signer: String,
    /// The fingerprint of the agent key it is for.
    pub agent_key: String,
}

// ---------------------------------------------------------------- the serial number

/// The lock around the serial file; gone when dropped. A lock left by a crash is taken over after half a minute (it is held for a few
/// milliseconds).
struct Lock(PathBuf);

impl Lock {
    fn take(path: PathBuf, lang: Lang) -> Result<Lock, Failure> {
        for attempt in 0..2 {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(_) => return Ok(Lock(path)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && attempt == 0 => {
                    let stale = std::fs::metadata(&path)
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|t| t.elapsed().ok())
                        .is_some_and(|age| age.as_secs() > 30);
                    if !stale {
                        break;
                    }
                    let _ = std::fs::remove_file(&path);
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => break,
                Err(e) => {
                    return Err(fail(
                        E_FAILED,
                        lang.pick(
                            format!("kann die Sperrdatei nicht anlegen: {}", e.kind()),
                            format!("cannot make the lock file: {}", e.kind()),
                        ),
                    ));
                }
            }
        }
        Err(fail(
            E_FAILED,
            lang.pick(
                "ein anderes `admin sign` läuft gerade (oder eines ist abgestürzt: dann ist die Sperrdatei nach einer halben Minute weg)",
                "another `admin sign` is running (or one crashed: its lock file is taken over after half a minute)",
            ),
        ))
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Takes the next serial number and keeps it, **before** anything is signed with it: it is written to disk (and the folder synced) first, so
/// a crash after this point can only waste a number, never use one twice. The number is one more than the last one, but never below the
/// time in seconds: when the file is lost, the numbers start again above every earlier one.
pub fn next_serial(paths: &Paths, now: u64, lang: Lang) -> Result<u64, Failure> {
    let _lock = Lock::take(paths.lock(), lang)?;
    let last = match std::fs::read_to_string(paths.serial()) {
        Ok(t) => t.trim().parse::<u64>().map_err(|_| {
            fail(
                E_FAILED,
                lang.pick(
                    format!(
                        "die Seriennummern-Datei {} ist beschädigt. Lösche sie von Hand: die Zählung beginnt dann bei der aktuellen Uhrzeit in Sekunden, also über jeder früheren Nummer.",
                        paths.serial().display()
                    ),
                    format!(
                        "the serial file {} is damaged. Delete it by hand: the count then starts at the current time in seconds, which is above every earlier number.",
                        paths.serial().display()
                    ),
                ),
            )
        })?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0,
        Err(e) => {
            return Err(fail(
                E_FAILED,
                lang.pick(
                    format!("kann die Seriennummern-Datei nicht lesen: {}", e.kind()),
                    format!("cannot read the serial file: {}", e.kind()),
                ),
            ));
        }
    };
    let next = last.saturating_add(1).max(now);
    atomic_write(&paths.serial(), format!("{next}\n").as_bytes(), 0o600).map_err(|e| {
        fail(
            E_FAILED,
            lang.pick(
                format!("kann die Seriennummer nicht sichern: {}", e.kind()),
                format!("cannot keep the serial number: {}", e.kind()),
            ),
        )
    })?;
    #[cfg(unix)]
    {
        // the rename must be on disk too, or a crash could bring the old number back
        if let Ok(d) = std::fs::File::open(&paths.dir) {
            let _ = d.sync_all();
        }
    }
    Ok(next)
}

// ---------------------------------------------------------------- init

/// What `admin init` made: only public data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Initialised {
    /// The whole public key line (`ssh-ed25519 AAAA... stonewave-admin`).
    pub public_key: String,
    pub fingerprint: String,
    pub key_file: PathBuf,
    pub public_file: PathBuf,
}

/// Makes the admin signing key. Refuses when one is there. The passphrase is asked by `ssh-keygen` on the terminal.
pub fn init(
    kg: &dyn Keygen,
    paths: &Paths,
    acl: &Acl<'_>,
    lang: Lang,
) -> Result<Initialised, Failure> {
    if !kg.available() {
        return Err(no_keygen(lang));
    }
    let (key, public) = (paths.key(), paths.public());
    if exists(&key) || exists(&public) {
        return Err(fail(
            E_FAILED,
            lang.pick(
                format!(
                    "es gibt hier schon einen Admin-Schlüssel ({}). Er wird nie überschrieben: nichts wurde geändert. (Wer neu beginnen will, verschiebt die Dateien von Hand und trägt den neuen Schlüssel am Server ein: `sudo stonewave admin untrust` für den alten.)",
                    paths.dir.display()
                ),
                format!(
                    "an admin key already exists here ({}). It is never overwritten: nothing was changed. (To start over, move the files away by hand and trust the new key on the server: `sudo stonewave admin untrust` for the old one.)",
                    paths.dir.display()
                ),
            ),
        ));
    }
    ensure_private_dir(&paths.dir, acl).map_err(|e| {
        fail(
            E_FAILED,
            lang.pick(
                format!("kann den privaten Ordner nicht anlegen: {e}"),
                format!("cannot make the private folder: {e}"),
            ),
        )
    })?;
    let args: Vec<String> = [
        "-q",
        "-t",
        "ed25519",
        "-a",
        "100",
        "-C",
        "stonewave-admin",
        "-f",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .chain([key.to_string_lossy().into_owned()])
    .collect();
    let undo = || {
        let _ = std::fs::remove_file(&key);
        let _ = std::fs::remove_file(&public);
    };
    match kg.run(&args, true) {
        Ok(r) if r.ok => {}
        _ => {
            undo();
            return Err(fail(
                E_FAILED,
                lang.pick(
                    "ssh-keygen hat keinen Schlüssel gemacht (abgebrochen, oder die Passphrasen stimmten nicht überein). Nichts wurde behalten.",
                    "ssh-keygen did not make a key (cancelled, or the passphrases did not match). Nothing was kept.",
                ),
            ));
        }
    }
    // the key must be protected: it must not open with an empty passphrase
    let check: Vec<String> = vec![
        "-y".into(),
        "-P".into(),
        String::new(),
        "-f".into(),
        key.to_string_lossy().into_owned(),
    ];
    if !matches!(kg.run(&check, false), Ok(r) if !r.ok) {
        undo();
        return Err(fail(
            E_FAILED,
            lang.pick(
                "Der Schlüssel hat keine Passphrase (oder ssh-keygen ließ sich nicht fragen), deshalb wurde er wieder entfernt. Ohne Passphrase könnte jedes Programm auf diesem PC damit Zertifikate unterschreiben. Noch einmal, mit einer Passphrase.",
                "The key has no passphrase (or ssh-keygen could not be asked), so it was removed again. Without a passphrase any program on this PC could sign certificates with it. Run it again and choose a passphrase.",
            ),
        ));
    }
    let line = std::fs::read_to_string(&public).map_err(|e| {
        undo();
        fail(
            E_FAILED,
            lang.pick(
                format!(
                    "der öffentliche Schlüssel fehlt nach ssh-keygen: {}",
                    e.kind()
                ),
                format!("the public key is missing after ssh-keygen: {}", e.kind()),
            ),
        )
    })?;
    let parsed = admin_server::parse_public_key(&line, lang).map_err(|e| {
        undo();
        fail(E_FAILED, e)
    })?;
    if parsed.kind != "ssh-ed25519" {
        undo();
        return Err(fail(
            E_FAILED,
            lang.pick(
                "ssh-keygen hat keinen ed25519-Schlüssel gemacht",
                "ssh-keygen did not make an ed25519 key",
            ),
        ));
    }
    // the rights of the files: 0600 and 0644 (Unix), or the current user only (Windows, through icacls)
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let set = |p: &Path, mode: u32| {
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode))
        };
        if let Err(e) = set(&key, 0o600).and_then(|()| set(&public, 0o644)) {
            undo();
            return Err(fail(
                E_FAILED,
                lang.pick(
                    format!(
                        "kann die Rechte der Schlüsseldatei nicht setzen: {}",
                        e.kind()
                    ),
                    format!("cannot set the rights of the key file: {}", e.kind()),
                ),
            ));
        }
    }
    if cfg!(windows)
        && let Err(e) = crate::agent::key::icacls(acl, &key, false)
    {
        undo();
        return Err(fail(
            E_FAILED,
            lang.pick(
                format!("kann die Rechte der Schlüsseldatei nicht auf dein Konto beschränken: {e}"),
                format!("cannot restrict the key file to your account: {e}"),
            ),
        ));
    }
    Ok(Initialised {
        public_key: format!("{} {} stonewave-admin", parsed.kind, parsed.key),
        fingerprint: admin_server::fingerprint_of(&parsed),
        key_file: key,
        public_file: public,
    })
}

// ---------------------------------------------------------------- sign

/// The default place of the certificate: next to the agent key, `<name>-cert.pub` (what `ssh-keygen -s` does too).
pub fn default_out(agent_key: &Path) -> PathBuf {
    let name = agent_key
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let stem = name.strip_suffix(".pub").unwrap_or(&name);
    agent_key.with_file_name(format!("{stem}-cert.pub"))
}

fn unique_work_dir(paths: &Paths, now: u64) -> PathBuf {
    paths.dir.join(format!("work-{}-{now}", std::process::id()))
}

/// Makes the certificate. Everything is checked before the key is touched; what `ssh-keygen` wrote is read back and compared with what was
/// asked, and only then it is put where the person wants it.
pub fn sign(
    kg: &dyn Keygen,
    paths: &Paths,
    now: u64,
    req: &SignRequest,
    lang: Lang,
) -> Result<Signed, Failure> {
    // 1. what is asked, before any key is touched
    let principals = check_principals(&req.principals, lang).map_err(|e| fail(E_USAGE, e))?;
    if req.valid_secs < MIN_VALID_SECS {
        return Err(fail(
            E_USAGE,
            too_short(&format!("{}s", req.valid_secs), lang),
        ));
    }
    if req.valid_secs > MAX_VALID_SECS {
        return Err(fail(
            E_USAGE,
            lang.pick(
                "ein Zertifikat gilt höchstens 1 Stunde",
                "a certificate is valid for 1 hour at most",
            ),
        ));
    }
    let identity = clean_identity(&req.identity);
    if identity.is_empty() {
        return Err(fail(
            E_USAGE,
            lang.pick(
                "--identity ist leer (nach dem Bereinigen)",
                "--identity is empty (after cleaning)",
            ),
        ));
    }
    let text = read_small(&req.agent_key, "the agent's public key file", lang)?;
    let agent = admin_server::parse_public_key(&text, lang).map_err(|e| fail(E_USAGE, e))?;
    let out = req
        .out
        .clone()
        .unwrap_or_else(|| default_out(&req.agent_key));
    if protects_a_key_file(&out, &req.agent_key, paths) {
        return Err(fail(
            E_USAGE,
            lang.pick(
                "--out darf keine Schlüsseldatei überschreiben",
                "--out must not overwrite a key file",
            ),
        ));
    }
    if exists(&out) && !out.is_file() {
        return Err(fail(
            E_USAGE,
            lang.pick(
                format!("{} ist keine gewöhnliche Datei", out.display()),
                format!("{} is not a plain file", out.display()),
            ),
        ));
    }
    // 2. the tool and the key
    if !kg.available() {
        return Err(no_keygen(lang));
    }
    let admin_pub = read_small(&paths.public(), "the admin public key", lang).map_err(|_| {
        fail(
            E_FAILED,
            lang.pick(
                "es gibt noch keinen Admin-Schlüssel auf diesem PC: erst `stonewave admin init`",
                "there is no admin key on this PC yet: run `stonewave admin init` first",
            ),
        )
    })?;
    let admin_key =
        admin_server::parse_public_key(&admin_pub, lang).map_err(|e| fail(E_FAILED, e))?;
    let signer = admin_server::fingerprint_of(&admin_key);
    if !paths.key().is_file() {
        return Err(fail(
            E_FAILED,
            lang.pick(
                "die private Schlüsseldatei fehlt",
                "the private key file is missing",
            ),
        ));
    }
    // 3. the serial, kept on disk before it is used; and the window of time
    let serial = next_serial(paths, now, lang)?;
    // the start is a minute early, so that a server whose clock is a few seconds behind does not refuse a fresh certificate; the LENGTH is
    // what was asked for (at most an hour), so the one-hour rule of the agent shell holds for the certificate's own window
    let valid_after = now.saturating_sub(BACKDATE_SECS);
    let valid_before = valid_after + req.valid_secs;
    let key_id = format!("{identity} serial={serial} at={}", ssh_cert::iso(now));
    // 4. ssh-keygen, in a folder of its own: it writes `<name>-cert.pub` next to the key it signs, and that must not be the person's folder
    let work = unique_work_dir(paths, now);
    std::fs::create_dir(&work).map_err(|e| {
        fail(
            E_FAILED,
            lang.pick(
                format!("kann den Arbeitsordner nicht anlegen: {}", e.kind()),
                format!("cannot make the work folder: {}", e.kind()),
            ),
        )
    })?;
    let clean_up = |work: &Path| {
        let _ = std::fs::remove_file(work.join("agent.pub"));
        let _ = std::fs::remove_file(work.join("agent-cert.pub"));
        let _ = std::fs::remove_dir(work);
    };
    let result = (|| {
        let copy = work.join("agent.pub");
        std::fs::write(&copy, format!("{} {} agent\n", agent.kind, agent.key)).map_err(|e| {
            fail(
                E_FAILED,
                lang.pick(
                    format!("kann den Arbeitsordner nicht beschreiben: {}", e.kind()),
                    format!("cannot write in the work folder: {}", e.kind()),
                ),
            )
        })?;
        let args: Vec<String> = vec![
            "-q".into(),
            "-s".into(),
            paths.key().to_string_lossy().into_owned(),
            "-I".into(),
            key_id.clone(),
            "-n".into(),
            principals.join(","),
            "-V".into(),
            format!(
                "{}Z:{}Z",
                ssh_cert::keygen_time(valid_after),
                ssh_cert::keygen_time(valid_before)
            ),
            "-z".into(),
            serial.to_string(),
            // no extension at all: no tty, no forwarding, no user rc
            "-O".into(),
            "clear".into(),
            copy.to_string_lossy().into_owned(),
        ];
        match kg.run(&args, true) {
            Ok(r) if r.ok => {}
            _ => {
                return Err(fail(
                    E_FAILED,
                    lang.pick(
                        "ssh-keygen hat nicht unterschrieben (falsche Passphrase oder abgebrochen). Es wurde kein Zertifikat gemacht.",
                        "ssh-keygen did not sign (wrong passphrase or cancelled). No certificate was made.",
                    ),
                ));
            }
        }
        // read back what was written, and compare it with what was asked
        let made = std::fs::read_to_string(work.join("agent-cert.pub")).map_err(|e| {
            fail(
                E_FAILED,
                lang.pick(
                    format!("das Zertifikat fehlt nach ssh-keygen: {}", e.kind()),
                    format!("the certificate is missing after ssh-keygen: {}", e.kind()),
                ),
            )
        })?;
        let cert = ssh_cert::parse_cert_line(&made);
        let ok = cert.as_ref().is_some_and(|c| {
            c.cert_type == 1
                && c.serial == serial
                && c.key_id == key_id
                && c.principals == principals
                && c.valid_after == valid_after
                && c.valid_before == valid_before
                && c.window() <= MAX_VALID_SECS
                && c.signer_fingerprint() == signer
        });
        if !ok {
            return Err(fail(
                E_FAILED,
                lang.pick(
                    "das Zertifikat von ssh-keygen ist nicht das, was verlangt war. Es wurde verworfen.",
                    "the certificate ssh-keygen wrote is not what was asked for. It was thrown away.",
                ),
            ));
        }
        let text = format!("{}\n", made.trim_end());
        atomic_write(&out, text.as_bytes(), 0o644).map_err(|e| {
            fail(
                E_FAILED,
                lang.pick(
                    format!(
                        "kann das Zertifikat nicht nach {} schreiben: {e}",
                        out.display()
                    ),
                    format!("cannot write the certificate to {}: {e}", out.display()),
                ),
            )
        })?;
        Ok(())
    })();
    clean_up(&work);
    result?;
    Ok(Signed {
        file: out,
        serial,
        key_id,
        principals,
        valid_after,
        valid_before,
        signer,
        agent_key: ssh_cert::fingerprint_of_key(&agent.key).unwrap_or_default(),
    })
}

// ---------------------------------------------------------------- the command line

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cmd {
    Init,
    Sign {
        key: String,
        principals: Vec<String>,
        valid: Option<String>,
        identity: Option<String>,
        out: Option<String>,
    },
    Trust {
        file: String,
    },
    Untrust {
        what: String,
    },
    List,
    RevokeCert {
        serial: String,
        key: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parsed {
    pub cmd: Cmd,
    pub json: bool,
    pub dry_run: bool,
}

/// What `parse` found: a command to run, or the help of one part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    Run(Parsed),
    /// The help, for this subcommand (`None`: all of `admin`).
    Help(Option<&'static str>),
}

const SUBS: [&str; 6] = ["init", "sign", "trust", "untrust", "list", "revoke-cert"];

/// Reads the words after `admin`. The error is a sentence for a person (exit code 2).
pub fn parse(raw: &[String], lang: Lang) -> Result<Line, String> {
    let sub = raw.first().map(String::as_str);
    let known = |s: &str| SUBS.iter().find(|k| **k == s).copied();
    if matches!(sub, None | Some("-h" | "--help" | "help")) {
        return Ok(Line::Help(raw.get(1).and_then(|s| known(s))));
    }
    let sub = sub.and_then(known).ok_or_else(|| {
        lang.pick(
            format!(
                "admin braucht eins von: {} (`stonewave admin --help`)",
                SUBS.join(", ")
            ),
            format!(
                "admin needs one of: {} (`stonewave admin --help`)",
                SUBS.join(", ")
            ),
        )
    })?;
    let (mut json, mut dry_run) = (false, false);
    let (mut key, mut valid, mut identity, mut out) = (None, None, None, None);
    let mut principals: Vec<String> = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut it = raw[1..].iter();
    while let Some(arg) = it.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f, Some(v.to_owned())),
            _ => (arg.as_str(), None),
        };
        let mut value = |name: &str| -> Result<String, String> {
            inline
                .clone()
                .or_else(|| it.next().cloned())
                .ok_or_else(|| {
                    lang.pick(
                        format!("{name} braucht einen Wert"),
                        format!("{name} needs a value"),
                    )
                })
        };
        match (flag, sub) {
            ("-h" | "--help", _) => return Ok(Line::Help(known(sub))),
            ("--json", _) => json = true,
            ("--dry-run", "trust" | "untrust" | "revoke-cert") => dry_run = true,
            ("--key", "sign" | "revoke-cert") => key = Some(value("--key")?),
            ("--principal", "sign") => principals.push(value("--principal")?),
            ("--valid", "sign") => valid = Some(value("--valid")?),
            ("--identity", "sign") => identity = Some(value("--identity")?),
            ("--out", "sign") => out = Some(value("--out")?),
            (f, _) if f.starts_with('-') => {
                return Err(lang.pick(
                    format!("admin {sub}: unbekannte Option {f}"),
                    format!("admin {sub}: unknown option {f}"),
                ));
            }
            _ => words.push(arg.clone()),
        }
    }
    let no_words = |words: &[String]| -> Result<(), String> {
        match words.first() {
            None => Ok(()),
            Some(w) => Err(lang.pick(
                format!("admin {sub}: unerwartetes Argument {w}"),
                format!("admin {sub}: unexpected argument {w}"),
            )),
        }
    };
    let one_word = |words: &[String], what: &str| -> Result<String, String> {
        match words {
            [w] => Ok(w.clone()),
            [] => Err(lang.pick(
                format!("admin {sub} braucht {what}"),
                format!("admin {sub} needs {what}"),
            )),
            [_, extra, ..] => Err(lang.pick(
                format!("admin {sub}: unerwartetes Argument {extra}"),
                format!("admin {sub}: unexpected argument {extra}"),
            )),
        }
    };
    let cmd = match sub {
        "init" => {
            no_words(&words)?;
            Cmd::Init
        }
        "sign" => {
            no_words(&words)?;
            Cmd::Sign {
                key: key.ok_or_else(|| {
                    lang.pick(
                        "admin sign braucht --key <öffentliche Schlüsseldatei des Agenten>",
                        "admin sign needs --key <public key file of the agent>",
                    )
                    .to_owned()
                })?,
                principals,
                valid,
                identity,
                out,
            }
        }
        "trust" => Cmd::Trust {
            file: one_word(&words, lang.pick("eine öffentliche Schlüsseldatei", "a public key file"))?,
        },
        "untrust" => Cmd::Untrust {
            what: one_word(
                &words,
                lang.pick(
                    "eine öffentliche Schlüsseldatei oder einen Fingerabdruck",
                    "a public key file or a fingerprint",
                ),
            )?,
        },
        "list" => {
            no_words(&words)?;
            Cmd::List
        }
        _ => Cmd::RevokeCert {
            serial: one_word(&words, lang.pick("die Seriennummer", "the serial number"))?,
            key: key.ok_or_else(|| {
                lang.pick(
                    "admin revoke-cert braucht --key <Fingerabdruck des unterschreibenden Schlüssels>",
                    "admin revoke-cert needs --key <fingerprint of the signing key>",
                )
                .to_owned()
            })?,
        },
    };
    Ok(Line::Run(Parsed { cmd, json, dry_run }))
}

/// Whether the words after `admin` are a command line this program accepts (the table of actions is checked against it).
#[cfg(test)]
pub fn accepts(raw: &[String]) -> bool {
    matches!(parse(raw, Lang::En), Ok(Line::Run(_)))
}

/// Which systems each part runs on, as the real gate says it: `init` and `sign` on every system, the server commands on Linux only.
/// (The table of actions is checked against this.)
#[cfg(test)]
pub fn runs_on(os: &Os, raw: &[String]) -> bool {
    match raw.first().map(String::as_str) {
        Some("trust" | "untrust" | "list" | "revoke-cert") => {
            platform::gate(os, false, None, Lang::En, &mut Vec::new()).is_none()
        }
        _ => true,
    }
}

// ---------------------------------------------------------------- the help

const HELP_DE: &str = "\
Aufruf: stonewave admin <Teil> [Optionen]

Der Übergangs-Unterzeichner für Agenten-Zertifikate. Der Schlüssel entsteht auf dem PC des Admins und verlässt ihn nie; der Server
vertraut nur dem öffentlichen Teil, den root dort einträgt. Nichts davon geht über Wave oder das Relay.

Auf dem PC des Admins (nur ein Mensch, mit Passphrase am Terminal):
  init          Den Admin-Schlüssel machen (ed25519, mit Passphrase) und nur den ÖFFENTLICHEN Teil zeigen
  sign          Ein kurzlebiges Zertifikat für den Schlüssel eines Agenten unterschreiben: `stonewave admin sign --key <agent.pub> --principal sw.read --valid 15m`
Auf dem Server (braucht root, nur Linux):
  trust <Datei>             Den öffentlichen Schlüssel des Admins in die Vertrauensliste eintragen (--dry-run zeigt nur)
  untrust <Datei|Fingerabdruck>  Ihn wieder austragen: danach wird jedes Zertifikat dieses Schlüssels abgelehnt (--dry-run zeigt nur)
  list          Die vertrauten Schlüssel nach Fingerabdruck und die gesperrten Zertifikate zeigen
  revoke-cert <Seriennummer> --key <Fingerabdruck>   Ein einzelnes Zertifikat sperren (--dry-run zeigt nur)

`stonewave admin <Teil> --help` zeigt die Optionen. --json gibt ein JSON-Objekt aus (Schemas stonewave.admin_*/1); es enthält nie ein Geheimnis.
Die ehrliche Grenze: Eine Schlüsseldatei auf dem PC kann ein Programm benutzen, das auf diesem PC läuft. Darum fragt jedes `sign` nach der
Passphrase, und die Zertifikate gelten höchstens 1 Stunde. Ein Hardware- oder Schlüsselbund-Speicher kommt später.
Exit-Codes: 0 in Ordnung, 1 Fehler, 2 falscher Aufruf (auch: kein Terminal oder --no-input), 4 nicht für diesen Computer (kein ssh-keygen, kein Linux-Server, kein root).
";

const HELP_EN: &str = "\
Usage: stonewave admin <part> [options]

The interim signer for agent certificates. The key is made on the admin's own PC and never leaves it; the server trusts only its public
half, which root enters there. None of it goes through Wave or the relay.

On the admin's PC (people only, with a passphrase on the terminal):
  init          Make the admin key (ed25519, with a passphrase) and show only the PUBLIC half
  sign          Sign a short-lived certificate for an agent's key: `stonewave admin sign --key <agent.pub> --principal sw.read --valid 15m`
On the server (needs root, Linux only):
  trust <file>              Enter the admin's public key in the trust list (--dry-run only shows)
  untrust <file|fingerprint>  Take it out again: every certificate of that key is refused afterwards (--dry-run only shows)
  list          Show the trusted keys by fingerprint and the revoked certificates
  revoke-cert <serial> --key <fingerprint>   Revoke one certificate (--dry-run only shows)

`stonewave admin <part> --help` shows the options. --json prints one JSON object (schemas stonewave.admin_*/1); it never holds a secret.
The honest limit: a key file on the PC can be used by a program that runs on that PC. That is why every `sign` asks for the passphrase and
the certificates are valid for 1 hour at most. A hardware or keychain store comes later.
Exit codes: 0 fine, 1 an error, 2 a wrong command line (also: no terminal, or --no-input), 4 not for this computer (no ssh-keygen, not a Linux server, not root).
";

fn sub_help(sub: &str, lang: Lang) -> &'static str {
    match (sub, lang) {
        ("init", Lang::De) => {
            "Aufruf: stonewave admin init [--json]\n\nMacht den Admin-Schlüssel in deinem Konfigurationsordner (stonewave-admin) und zeigt nur den öffentlichen Teil. ssh-keygen fragt die Passphrase am Terminal; dieses Programm sieht sie nie. Ein vorhandener Schlüssel wird nie überschrieben. Ein Schlüssel ohne Passphrase wird wieder entfernt.\n  --json   ein JSON-Objekt (stonewave.admin_init/1)\n"
        }
        ("init", Lang::En) => {
            "Usage: stonewave admin init [--json]\n\nMakes the admin key in your config folder (stonewave-admin) and shows only the public half. ssh-keygen asks for the passphrase on the terminal; this program never sees it. An existing key is never overwritten. A key without a passphrase is removed again.\n  --json   one JSON object (stonewave.admin_init/1)\n"
        }
        ("sign", Lang::De) => {
            "Aufruf: stonewave admin sign --key <agent.pub> --principal <Recht> [--principal ...] [--valid 15m] [--identity <Text>] [--out <Datei>] [--json]\n\nUnterschreibt ein kurzlebiges Zertifikat für den öffentlichen Schlüssel eines Agenten (ssh-keygen -s; die Passphrase wird am Terminal gefragt).\n  --key <Datei>        die öffentliche Schlüsseldatei des Agenten\n  --principal <Recht>  sw.health, sw.logs, sw.read, sw.restart@<id>, sw.deploy@<id>, sw.rollback@<id> (mehrmals möglich). sw.elevate und sw.shell gibt es nie\n  --valid <Dauer>      15m (Standard), mindestens 2m, höchstens 1h (fest eingebaut); das Fenster beginnt 60 Sekunden vor dem Unterschreiben\n  --identity <Text>    wer oder was unterschreibt, steht in der Schlüssel-Id (Standard: admin)\n  --out <Datei>        wohin das Zertifikat kommt (Standard: neben dem Schlüssel, <Name>-cert.pub, Rechte 0644)\n  --json               ein JSON-Objekt (stonewave.admin_sign/1), ohne Geheimnis\n"
        }
        ("sign", Lang::En) => {
            "Usage: stonewave admin sign --key <agent.pub> --principal <right> [--principal ...] [--valid 15m] [--identity <text>] [--out <file>] [--json]\n\nSigns a short-lived certificate for an agent's public key (ssh-keygen -s; the passphrase is asked on the terminal).\n  --key <file>         the agent's public key file\n  --principal <right>  sw.health, sw.logs, sw.read, sw.restart@<id>, sw.deploy@<id>, sw.rollback@<id> (repeatable). sw.elevate and sw.shell never exist\n  --valid <duration>   15m (default), 2 minutes at least, 1h at most (built in); the window starts 60 seconds before signing\n  --identity <text>    who or what signs, named in the key id (default: admin)\n  --out <file>         where the certificate goes (default: next to the key, <name>-cert.pub, mode 0644)\n  --json               one JSON object (stonewave.admin_sign/1), with no secret\n"
        }
        ("trust", Lang::De) => {
            "Aufruf: stonewave admin trust <öffentliche Schlüsseldatei> [--dry-run] [--json]\n\nTrägt den öffentlichen Schlüssel des Admins in die Vertrauensliste dieses Servers ein (braucht root; dieselbe Liste wie `setup --trust-file`). Genau ein Schlüssel pro Datei, wiederholbar, mit Protokollzeile.\n  --dry-run   nur zeigen, nichts ändern\n  --json      ein JSON-Objekt (stonewave.admin_trust/1)\n"
        }
        ("trust", Lang::En) => {
            "Usage: stonewave admin trust <public key file> [--dry-run] [--json]\n\nEnters the admin's public key in this server's trust list (needs root; the same list as `setup --trust-file`). Exactly one key per file, safe to repeat, with an audit line.\n  --dry-run   only show, change nothing\n  --json      one JSON object (stonewave.admin_trust/1)\n"
        }
        ("untrust", Lang::De) => {
            "Aufruf: stonewave admin untrust <öffentliche Schlüsseldatei|Fingerabdruck> [--dry-run] [--json]\n\nNimmt den Schlüssel aus der Vertrauensliste (braucht root). Danach wird jedes Zertifikat dieses Schlüssels abgelehnt, auch in offenen Sitzungen beim nächsten Aufruf. Mehr ändert sich am Server nicht.\n  --dry-run   nur zeigen, nichts ändern\n  --json      ein JSON-Objekt (stonewave.admin_untrust/1)\n"
        }
        ("untrust", Lang::En) => {
            "Usage: stonewave admin untrust <public key file|fingerprint> [--dry-run] [--json]\n\nTakes the key out of the trust list (needs root). Every certificate of that key is refused afterwards, also in open sessions at their next call. Nothing else changes on the server.\n  --dry-run   only show, change nothing\n  --json      one JSON object (stonewave.admin_untrust/1)\n"
        }
        ("list", Lang::De) => {
            "Aufruf: stonewave admin list [--json]\n\nZeigt die Schlüssel der Vertrauensliste nach Fingerabdruck und die gesperrten Zertifikate (braucht root).\n  --json   ein JSON-Objekt (stonewave.admin_list/1)\n"
        }
        ("list", Lang::En) => {
            "Usage: stonewave admin list [--json]\n\nShows the keys of the trust list by fingerprint and the revoked certificates (needs root).\n  --json   one JSON object (stonewave.admin_list/1)\n"
        }
        ("revoke-cert", Lang::De) => {
            "Aufruf: stonewave admin revoke-cert <Seriennummer> --key <Fingerabdruck> [--dry-run] [--json]\n\nSperrt ein einzelnes Zertifikat (braucht root): in der Liste, die der Agenten-Zugang bei jedem Aufruf liest, und in der Sperrliste von sshd.\n  --key <Fingerabdruck>   SHA256:... des Schlüssels, der das Zertifikat unterschrieben hat (`admin list` zeigt ihn)\n  --dry-run   nur zeigen, nichts ändern\n  --json      ein JSON-Objekt (stonewave.admin_revoke_cert/1)\n"
        }
        ("revoke-cert", Lang::En) => {
            "Usage: stonewave admin revoke-cert <serial> --key <fingerprint> [--dry-run] [--json]\n\nRevokes one certificate (needs root): on the list the agent access reads at every call, and on sshd's own revocation list.\n  --key <fingerprint>   SHA256:... of the key that signed the certificate (`admin list` shows it)\n  --dry-run   only show, change nothing\n  --json      one JSON object (stonewave.admin_revoke_cert/1)\n"
        }
        (_, Lang::De) => HELP_DE,
        (_, Lang::En) => HELP_EN,
    }
}

/// The help text for `admin` or one part of it.
pub fn help_text(sub: Option<&str>, lang: Lang) -> &'static str {
    sub_help(sub.unwrap_or(""), lang)
}

// ---------------------------------------------------------------- the commands

fn print_error(json: bool, f: &Failure) {
    if json {
        println!(
            "{}",
            json!({
                "schema": "stonewave.error/1",
                "error": "admin_failed",
                "exit_code": f.code,
                "message": f.msg,
            })
        );
    } else {
        eprintln!("stonewave: {}", f.msg);
    }
}

fn needs_a_person(json: bool, what: &str, lang: Lang) -> Option<ExitCode> {
    use crossterm::tty::IsTty;
    let why = if crate::no_input::on() {
        lang.pick(
            "es würde nach deiner Passphrase fragen, und mit --no-input (oder als Agent) wird nie gefragt. Das tippt ein Mensch selbst am Terminal.",
            "it would ask for your passphrase, and with --no-input (or as an agent) nothing is ever asked. A person types this at a terminal.",
        )
    } else if !std::io::stdin().is_tty() {
        lang.pick(
            "die Eingabe ist kein Terminal, und ssh-keygen muss die Passphrase dort fragen. Das tippt ein Mensch selbst am Terminal.",
            "stdin is not a terminal, and ssh-keygen has to ask for the passphrase there. A person types this at a terminal.",
        )
    } else {
        return None;
    };
    let f = fail(E_USAGE, format!("{what}: {why}"));
    if json {
        println!(
            "{}",
            json!({
                "schema": "stonewave.error/1",
                "error": "needs_terminal",
                "command": what,
                "message": format!("{what} asks for a passphrase on the terminal, so only a person at a terminal can run it."),
            })
        );
    } else {
        eprintln!("stonewave: {}", f.msg);
    }
    Some(ExitCode::from(E_USAGE))
}

fn now() -> u64 {
    crate::daemon::now_secs()
}

fn init_text(i: &Initialised, lang: Lang) -> String {
    let mut s = String::new();
    s.push_str(lang.pick(
        "Admin-Schlüssel gemacht. Das ist sein ÖFFENTLICHER Teil (der private bleibt in der Datei, mit deiner Passphrase):\n\n",
        "Admin key made. This is its PUBLIC half (the private one stays in its file, behind your passphrase):\n\n",
    ));
    s.push_str(&format!("  {}\n\n", i.public_key));
    s.push_str(&format!(
        "{}\n  {}\n  {}\n\n",
        lang.pick("Fingerabdruck und Dateien:", "Fingerprint and files:"),
        i.fingerprint,
        i.key_file.display()
    ));
    s.push_str(lang.pick(
        "Nächster Schritt: Der Server muss diesem Schlüssel vertrauen. Kopiere die öffentliche Datei (nur die .pub) auf den Server und trage sie dort als root ein:\n  sudo stonewave admin trust <Datei.pub>\n\n",
        "Next step: the server has to trust this key. Copy the public file (only the .pub) to the server and enter it there as root:\n  sudo stonewave admin trust <file.pub>\n\n",
    ));
    s.push_str(lang.pick(
        "Die ehrliche Grenze: Die Schlüsseldatei liegt auf diesem PC. Ein Programm, das hier als du läuft, könnte sie benutzen; darum ist sie mit einer Passphrase geschützt, jedes `sign` fragt danach, und die Zertifikate gelten höchstens 1 Stunde. Ein Hardware- oder Schlüsselbund-Speicher kommt später.\n",
        "The honest limit: the key file lives on this PC. A program that runs here as you could use it; that is why it is protected by a passphrase, every `sign` asks for it, and the certificates are valid for 1 hour at most. A hardware or keychain store comes later.\n",
    ));
    s
}

fn sign_text(s: &Signed, lang: Lang) -> String {
    let minutes = (s.valid_before - s.valid_after).div_ceil(60);
    let mut out = String::new();
    out.push_str(lang.pick("Zertifikat unterschrieben.\n", "Certificate signed.\n"));
    out.push_str(&format!(
        "  {} {}\n  {} {}\n  {} {}\n  {} {}\n  {} {} .. {} ({} {})\n",
        lang.pick("Datei:     ", "file:      "),
        s.file.display(),
        lang.pick("Seriennr.: ", "serial:    "),
        s.serial,
        lang.pick("Schlüssel-Id:", "key id:    "),
        s.key_id,
        lang.pick("Rechte:    ", "rights:    "),
        s.principals.join(", "),
        lang.pick("gültig:    ", "valid:     "),
        ssh_cert::iso(s.valid_after),
        ssh_cert::iso(s.valid_before),
        minutes,
        lang.pick("Minuten", "minutes"),
    ));
    out.push_str(lang.pick(
        "Gib die Datei dem Agenten weiter. Der Server nimmt sie nur an, solange er deinem Admin-Schlüssel vertraut und sie nicht abgelaufen oder gesperrt ist.\n",
        "Hand the file to the agent. The server accepts it only while it trusts your admin key and it is neither expired nor revoked.\n",
    ));
    out
}

fn run_init(parsed: &Parsed, lang: Lang) -> ExitCode {
    if let Some(code) = needs_a_person(parsed.json, "admin init", lang) {
        return code;
    }
    let get = |k: &str| std::env::var(k).ok();
    let (paths, user) = match Paths::resolve(crate::agent::dirs::Os::current(), &get) {
        Ok(p) => p,
        Err(e) => {
            print_error(parsed.json, &fail(E_FAILED, e));
            return ExitCode::from(E_FAILED);
        }
    };
    let acl = Acl {
        exec: &SystemExec,
        user: &user,
    };
    match init(&SystemKeygen, &paths, &acl, lang) {
        Ok(i) if parsed.json => {
            println!(
                "{}",
                json!({
                    "schema": INIT_SCHEMA,
                    "public_key": i.public_key,
                    "fingerprint": i.fingerprint,
                    "key_file": i.key_file.to_string_lossy(),
                    "public_file": i.public_file.to_string_lossy(),
                })
            );
            ExitCode::SUCCESS
        }
        Ok(i) => {
            print!("{}", init_text(&i, lang));
            ExitCode::SUCCESS
        }
        Err(f) => {
            print_error(parsed.json, &f);
            ExitCode::from(f.code)
        }
    }
}

fn sign_json(s: &Signed) -> Value {
    json!({
        "schema": SIGN_SCHEMA,
        "certificate": s.file.to_string_lossy(),
        "serial": s.serial,
        "key_id": s.key_id,
        "principals": s.principals,
        "valid_after": s.valid_after,
        "valid_before": s.valid_before,
        "valid_after_iso": ssh_cert::iso(s.valid_after),
        "valid_before_iso": ssh_cert::iso(s.valid_before),
        "valid_seconds": s.valid_before - s.valid_after,
        "signer": s.signer,
        "agent_key": s.agent_key,
    })
}

fn run_sign(parsed: &Parsed, lang: Lang) -> ExitCode {
    let Cmd::Sign {
        key,
        principals,
        valid,
        identity,
        out,
    } = &parsed.cmd
    else {
        return ExitCode::from(E_USAGE);
    };
    // everything about the request is checked first; the passphrase is asked last
    let request = (|| -> Result<SignRequest, String> {
        check_principals(principals, lang)?;
        let valid_secs = match valid {
            Some(v) => parse_duration(v, lang)?,
            None => DEFAULT_VALID_SECS,
        };
        Ok(SignRequest {
            agent_key: PathBuf::from(key),
            principals: principals.clone(),
            valid_secs,
            identity: identity.clone().unwrap_or_else(|| "admin".to_owned()),
            out: out.as_ref().map(PathBuf::from),
        })
    })();
    let request = match request {
        Ok(r) => r,
        Err(e) => {
            print_error(parsed.json, &fail(E_USAGE, e));
            return ExitCode::from(E_USAGE);
        }
    };
    if let Some(code) = needs_a_person(parsed.json, "admin sign", lang) {
        return code;
    }
    let get = |k: &str| std::env::var(k).ok();
    let (paths, _) = match Paths::resolve(crate::agent::dirs::Os::current(), &get) {
        Ok(p) => p,
        Err(e) => {
            print_error(parsed.json, &fail(E_FAILED, e));
            return ExitCode::from(E_FAILED);
        }
    };
    match sign(&SystemKeygen, &paths, now(), &request, lang) {
        Ok(s) if parsed.json => {
            println!("{}", sign_json(&s));
            ExitCode::SUCCESS
        }
        Ok(s) => {
            print!("{}", sign_text(&s, lang));
            ExitCode::SUCCESS
        }
        Err(f) => {
            print_error(parsed.json, &f);
            ExitCode::from(f.code)
        }
    }
}

/// The server commands on a machine `sys`: the gate (Linux, root) first, then the command. Prints to `out` and `err`; returns the exit code.
#[allow(clippy::too_many_arguments)]
pub fn run_server(
    parsed: &Parsed,
    os: &Os,
    sys: &dyn Sys,
    read_file: &dyn Fn(&str) -> Result<String, String>,
    lang: Lang,
    now: u64,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> u8 {
    let schema = match parsed.cmd {
        Cmd::Trust { .. } => admin_server::TRUST_SCHEMA,
        Cmd::Untrust { .. } => admin_server::UNTRUST_SCHEMA,
        Cmd::List => admin_server::LIST_SCHEMA,
        _ => admin_server::REVOKE_CERT_SCHEMA,
    };
    let mut gate_out = Vec::new();
    if let Some(code) = platform::gate(os, parsed.json, Some(schema), lang, &mut gate_out) {
        let _ = out.write_all(&gate_out);
        return code;
    }
    let report = |err: &mut dyn Write, f: &Failure| {
        if parsed.json {
            let _ = writeln!(
                err,
                "{}",
                json!({"schema": "stonewave.error/1", "error": "admin_failed", "exit_code": f.code, "message": f.msg})
            );
        } else {
            let _ = writeln!(err, "stonewave: {}", f.msg);
        }
        f.code
    };
    if sys.euid() != 0 {
        return report(
            err,
            &fail(
                E_NOT_HERE,
                lang.pick(
                    "das braucht root: starte es mit sudo (der Admin-Schlüssel wird am Server eingetragen, nicht auf dem PC)",
                    "this needs root: run it with sudo (the admin key is entered on the server, not on the PC)",
                ),
            ),
        );
    }
    let result: Result<admin_server::Done, String> = match &parsed.cmd {
        Cmd::Trust { file } => read_file(file)
            .and_then(|t| admin_server::parse_public_key(&t, lang))
            .and_then(|k| admin_server::trust(sys, parsed.dry_run, &k, now, lang)),
        Cmd::Untrust { what } => {
            let fp = if ssh_cert::is_fingerprint(what) {
                Ok(what.clone())
            } else {
                read_file(what)
                    .and_then(|t| admin_server::parse_public_key(&t, lang))
                    .map(|k| admin_server::fingerprint_of(&k))
            };
            fp.and_then(|fp| {
                admin_server::untrust(sys, parsed.dry_run, &Which::Fingerprint(fp), now, lang)
            })
        }
        Cmd::RevokeCert { serial, key } => match serial.parse::<u64>() {
            Ok(n) => admin_server::revoke_cert(sys, parsed.dry_run, n, key, now, lang),
            Err(_) => Err(lang
                .pick(
                    format!("{serial:?} ist keine Seriennummer (eine ganze Zahl)"),
                    format!("{serial:?} is not a serial number (a whole number)"),
                )
                .to_owned()),
        },
        Cmd::List => {
            let l = admin_server::list(sys);
            let _ = if parsed.json {
                writeln!(out, "{}", admin_server::list_json(&l, now))
            } else {
                write!(out, "{}", admin_server::list_text(&l, lang))
            };
            return 0;
        }
        _ => return E_USAGE,
    };
    match result {
        Ok(done) => {
            let _ = if parsed.json {
                writeln!(out, "{}", done.to_json())
            } else {
                write!(out, "{}", admin_server::done_text(&done, lang))
            };
            done.exit_code()
        }
        Err(msg) => report(err, &fail(E_FAILED, msg)),
    }
}

fn read_file_limited(path: &str) -> Result<String, String> {
    read_small(Path::new(path), "the file", Lang::En).map_err(|f| f.msg)
}

/// `stonewave admin ...`: `raw` are the words after `admin`.
pub fn main(raw: &[String], lang: Lang) -> ExitCode {
    let parsed = match parse(raw, lang) {
        Ok(Line::Help(sub)) => {
            print!("{}", help_text(sub, lang));
            return ExitCode::SUCCESS;
        }
        Ok(Line::Run(p)) => p,
        Err(e) => {
            eprintln!("stonewave: {e}\n{}", crate::try_help(lang));
            return ExitCode::from(E_USAGE);
        }
    };
    match parsed.cmd {
        Cmd::Init => run_init(&parsed, lang),
        Cmd::Sign { .. } => run_sign(&parsed, lang),
        _ => ExitCode::from(run_server(
            &parsed,
            &Os::current(),
            &crate::realsys::RealSys,
            &read_file_limited,
            lang,
            now(),
            &mut std::io::stdout().lock(),
            &mut std::io::stderr().lock(),
        )),
    }
}

#[cfg(test)]
mod tests;
