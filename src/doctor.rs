//! `stonewave doctor`: can this server be connected?
//!
//! Read only. It reads files under `/etc`, `/proc` and `/run`, runs a few
//! commands that only report (`uname -m`, `sshd -V`, `timedatectl show`,
//! `df`) and opens one TCP connection to the Stonewave account service on
//! port 443 (no data is sent). It changes nothing.
//!
//! Everything it reads goes through [`Probe`], so the checks can be tested
//! against made-up servers.

use std::io::Read;
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use crate::lang::Lang;
use crate::style::{ColorMode, pal};
use crate::term::{Result, Term, json_escape};
use crate::ui::{DETAIL, INDENT, pulse_dot};

/// Host the daemon will talk to; doctor only checks that port 443 answers.
pub const OUTBOUND_HOST: &str = "account.stonewavetech.com";
const COMMAND_TIMEOUT: Duration = Duration::from_secs(3);
const SLOW_COMMAND_TIMEOUT: Duration = Duration::from_secs(20);
const NETWORK_TIMEOUT: Duration = Duration::from_secs(3);
/// OpenSSH from this version has everything the agent SSH needs
/// (certificates, `ExposeAuthInfo`, principals files, KRLs).
const MIN_OPENSSH: (u32, u32) = (8, 2);
pub(crate) const MIN_FREE_MB: u64 = 500;
const SSHD: &str = "/usr/sbin/sshd";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Level {
    Ok,
    /// Works, but worth a look.
    Warn,
    /// Setup would not work.
    Fail,
    /// Just so you know.
    Info,
}

impl Level {
    fn as_str(self) -> &'static str {
        match self {
            Level::Ok => "ok",
            Level::Warn => "warn",
            Level::Fail => "fail",
            Level::Info => "info",
        }
    }
}

/// One check and what it found. `label` and `detail` are the English words (they are what `--json` and the setup show, in every
/// language); `label_de` and `detail_de` say the same for the German text of `stonewave doctor`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    pub id: &'static str,
    pub label: &'static str,
    pub label_de: &'static str,
    pub level: Level,
    pub detail: String,
    pub detail_de: String,
}

impl Check {
    fn label_in(&self, lang: Lang) -> &str {
        lang.pick(self.label_de, self.label)
    }

    fn detail_in(&self, lang: Lang) -> &str {
        lang.pick(&self.detail_de, &self.detail)
    }
}

/// What [`Probe::presence`] found out about a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Presence {
    /// There is something at the path (a link counts, also a dangling one: reading it is a different question).
    Present,
    /// The system says there is no such path.
    Absent,
    /// It could not be looked at (permission denied on the way, or another error): not "absent".
    Unknown,
}

/// What a command printed, kept apart, with how it ended (`None`: killed or not a normal exit).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ran {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// What doctor reads from the machine.
pub trait Probe: Sync {
    fn read(&self, path: &str) -> Option<String>;
    fn exists(&self, path: &str) -> bool;
    /// Like `exists`, but tells "there is no such path" from "this could not be looked at" (no right to enter a folder on the way).
    /// `exists` is false in both cases. A made-up server without its own answer gives `Present` or `Absent` from `exists`.
    fn presence(&self, path: &str) -> Presence {
        if self.exists(path) {
            Presence::Present
        } else {
            Presence::Absent
        }
    }
    /// Output (stdout, else stderr) of a command, or None if it could not run in time.
    fn run(&self, cmd: &str, args: &[&str]) -> Option<String>;
    /// Like `run`, for commands that may take longer (a package list, a disk that has to answer).
    /// Same rules: no shell, no input, killed when the time is up.
    fn run_slow(&self, cmd: &str, args: &[&str]) -> Option<String> {
        self.run(cmd, args)
    }
    /// Like `run_slow`, but stdout, stderr and the exit code stay apart (the log reader must tell "no right" from "no entries").
    /// Same rules: no shell, no input, killed when the time is up. A made-up server without its own answer gives the text of `run_slow`.
    fn run_checked(&self, cmd: &str, args: &[&str]) -> Option<Ran> {
        self.run_slow(cmd, args).map(|stdout| Ran {
            code: Some(0),
            stdout,
            stderr: String::new(),
        })
    }
    /// Like `run_checked`, for the read-only probes whose answer decides what an apply does next (`stat`, `systemctl`, `dpkg-query`, `ufw`):
    /// on a real Linux machine the program is looked up in a fixed list of folders and runs with a cleared environment (a fixed `PATH`,
    /// `LC_ALL=C`, `LANG=C`), the way the changing commands do, so the caller's `PATH` does not choose the program and its locale does not
    /// change the wording that is parsed. A made-up server answers `run_checked`.
    fn run_fixed(&self, cmd: &str, args: &[&str]) -> Option<Ran> {
        self.run_checked(cmd, args)
    }
    /// `gpg --show-keys --with-colons <file>`: what the keys in a key file are (it does not import them). The real machine runs it with a
    /// throw-away `GNUPGHOME`, so that reading a key never creates or changes `~/.gnupg`; a made-up server answers `run_checked("gpg", ..)`.
    fn key_colons(&self, file: &str) -> Option<Ran> {
        self.run_checked("gpg", &["--show-keys", "--with-colons", file])
    }
    /// Opens and closes a TCP connection; returns how long it took.
    fn connect(&self, host: &str, port: u16) -> std::result::Result<Duration, String>;
    fn env(&self, name: &str) -> Option<String>;

    // What the checks of a Windows PC ("PC mode", `pc_doctor.rs`) read. The Linux checks never ask for them. A made-up machine answers
    // what the test needs; the defaults say "not known".

    /// Windows version and build, as `RtlGetVersion` says it; `None` when it cannot be read (and on every system but Windows).
    fn windows_version(&self) -> Option<crate::pc_doctor::WinVersion> {
        None
    }
    /// The CPU architecture this program was built for (`std::env::consts::ARCH`).
    fn cpu_arch(&self) -> String {
        std::env::consts::ARCH.to_owned()
    }
    /// Whether `name` is a file in the Windows system folder; `None` when that folder is not known.
    fn system_file_exists(&self, _name: &str) -> Option<bool> {
        None
    }
    /// Free megabytes for the caller on the drive of `path`; `None` when they cannot be read.
    fn free_mb(&self, _path: &str) -> Option<u64> {
        None
    }
    /// Total megabytes of the drive of `path`; `None` when they cannot be read.
    fn total_mb(&self, _path: &str) -> Option<u64> {
        None
    }
    /// Available and total physical memory in megabytes; `None` when they cannot be read.
    fn memory_mb(&self) -> Option<(u64, u64)> {
        None
    }
    /// Seconds since the system started; `None` when not known.
    fn uptime_s(&self) -> Option<u64> {
        None
    }
    /// Whether Windows waits for a restart (the two registry keys of Windows Update and servicing); `None` when it cannot be read.
    fn reboot_pending(&self) -> Option<bool> {
        None
    }
    /// The time now, in seconds since 1970.
    fn now_secs(&self) -> u64 {
        crate::daemon::now_secs()
    }
}

/// The real machine.
pub struct System;

/// The real machine, for threads that may outlive the screen (Ctrl-C).
pub static SYSTEM: System = System;

impl Probe for System {
    fn read(&self, path: &str) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }

    fn exists(&self, path: &str) -> bool {
        std::path::Path::new(path).exists()
    }

    fn presence(&self, path: &str) -> Presence {
        match std::fs::symlink_metadata(path) {
            Ok(_) => Presence::Present,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Presence::Absent,
            Err(_) => Presence::Unknown,
        }
    }

    fn run(&self, cmd: &str, args: &[&str]) -> Option<String> {
        run_with_timeout(cmd, args, COMMAND_TIMEOUT)
    }

    fn run_slow(&self, cmd: &str, args: &[&str]) -> Option<String> {
        run_with_timeout(cmd, args, SLOW_COMMAND_TIMEOUT)
    }

    fn run_checked(&self, cmd: &str, args: &[&str]) -> Option<Ran> {
        run_with_timeout_split(cmd, args, SLOW_COMMAND_TIMEOUT)
    }

    #[cfg(unix)]
    fn run_fixed(&self, cmd: &str, args: &[&str]) -> Option<Ran> {
        let bin = resolve_bin(cmd)?;
        run_clean(&bin, args, &[("PATH", FIXED_PATH)], SLOW_COMMAND_TIMEOUT)
    }

    fn key_colons(&self, file: &str) -> Option<Ran> {
        key_colons_in_throwaway_home(file)
    }

    fn connect(&self, host: &str, port: u16) -> std::result::Result<Duration, String> {
        let started = Instant::now();
        // The system resolver has no timeout of its own; ask it on a side thread.
        let (tx, rx) = mpsc::channel::<Vec<SocketAddr>>();
        let name = host.to_owned();
        std::thread::spawn(move || {
            let addrs = (name.as_str(), port)
                .to_socket_addrs()
                .map(Iterator::collect)
                .unwrap_or_default();
            let _ = tx.send(addrs);
        });
        let addrs = match rx.recv_timeout(NETWORK_TIMEOUT) {
            Ok(a) if !a.is_empty() => a,
            Ok(_) => return Err("name not resolved".into()),
            Err(_) => return Err("name lookup timed out".into()),
        };
        let mut last = "no address".to_owned();
        for addr in addrs {
            let left = NETWORK_TIMEOUT
                .saturating_sub(started.elapsed())
                .max(Duration::from_millis(500));
            match TcpStream::connect_timeout(&addr, left) {
                Ok(_) => return Ok(started.elapsed()),
                Err(e) => last = e.kind().to_string(),
            }
        }
        Err(last)
    }

    fn env(&self, name: &str) -> Option<String> {
        std::env::var(name).ok().filter(|v| !v.is_empty())
    }

    fn windows_version(&self) -> Option<crate::pc_doctor::WinVersion> {
        crate::pc_doctor::sys::windows_version()
    }

    fn system_file_exists(&self, name: &str) -> Option<bool> {
        crate::pc_doctor::sys::system_file_exists(name)
    }

    fn free_mb(&self, path: &str) -> Option<u64> {
        crate::pc_doctor::sys::free_mb(path)
    }

    fn total_mb(&self, path: &str) -> Option<u64> {
        crate::pc_doctor::sys::total_mb(path)
    }

    fn memory_mb(&self) -> Option<(u64, u64)> {
        crate::pc_doctor::sys::memory_mb()
    }

    fn uptime_s(&self) -> Option<u64> {
        crate::pc_doctor::sys::uptime_s()
    }

    fn reboot_pending(&self) -> Option<bool> {
        crate::pc_doctor::sys::reboot_pending()
    }
}

/// Where the programs of a module (the changing commands of `apply.rs` and the read-only probes of a check) are looked for: fixed, so the
/// caller's `PATH` cannot choose the program.
#[cfg(unix)]
const BIN_DIRS: &[&str] = &[
    "/usr/local/sbin",
    "/usr/local/bin",
    "/usr/sbin",
    "/usr/bin",
    "/sbin",
    "/bin",
];

/// The `PATH` those programs run with (the folders of [`BIN_DIRS`], in the same order).
#[cfg(unix)]
pub(crate) const FIXED_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// The full path of `cmd` in the first folder of [`BIN_DIRS`] that has it.
#[cfg(unix)]
pub(crate) fn resolve_bin(cmd: &str) -> Option<String> {
    BIN_DIRS
        .iter()
        .map(|d| format!("{d}/{cmd}"))
        .find(|p| std::path::Path::new(p).is_file())
}

/// `gpg --show-keys` with a new, empty `GNUPGHOME` (mode 0700, removed afterwards), so that it leaves nothing in the caller's home.
#[cfg(unix)]
fn key_colons_in_throwaway_home(file: &str) -> Option<Ran> {
    use std::os::unix::fs::DirBuilderExt;
    let gpg = resolve_bin("gpg")?;
    let mut rnd = [0u8; 8];
    getrandom::getrandom(&mut rnd).ok()?;
    let name: String = rnd.iter().map(|b| format!("{b:02x}")).collect();
    let home = format!("/tmp/stonewave-gpg-{name}");
    std::fs::DirBuilder::new().mode(0o700).create(&home).ok()?;
    let out = run_clean(
        &gpg,
        &["--batch", "--no-tty", "--show-keys", "--with-colons", file],
        &[("PATH", FIXED_PATH), ("GNUPGHOME", home.as_str())],
        SLOW_COMMAND_TIMEOUT,
    );
    let _ = std::fs::remove_dir_all(&home);
    out
}

#[cfg(not(unix))]
fn key_colons_in_throwaway_home(file: &str) -> Option<Ran> {
    run_with_timeout_split(
        "gpg",
        &["--show-keys", "--with-colons", file],
        SLOW_COMMAND_TIMEOUT,
    )
}

/// The most output of one command that is kept (the rest is read and thrown away, so the command never blocks).
const MAX_OUTPUT: usize = 2 * 1024 * 1024;

/// What one reader has read so far, and a channel that fires when its pipe has ended.
struct Reader {
    kept: Arc<Mutex<Vec<u8>>>,
    done: mpsc::Receiver<()>,
}

impl Reader {
    /// Waits until the pipe has ended or `deadline` has passed, then returns what was read (a grandchild
    /// that keeps the pipe open must not hold us up).
    fn finish(self, deadline: Instant) -> String {
        let left = deadline.saturating_duration_since(Instant::now());
        let _ = self.done.recv_timeout(left);
        let kept = self.kept.lock().map(|k| k.clone()).unwrap_or_default();
        String::from_utf8_lossy(&kept).into_owned()
    }
}

/// Reads a pipe to its end on its own thread, so a command with long output (a list of packages) cannot
/// fill the pipe and wait for us.
fn drain<R: Read + Send + 'static>(mut pipe: R) -> Reader {
    let kept = Arc::new(Mutex::new(Vec::new()));
    let (tx, done) = mpsc::channel();
    let shared = Arc::clone(&kept);
    std::thread::spawn(move || {
        let mut chunk = [0u8; 8192];
        loop {
            match pipe.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if let Ok(mut k) = shared.lock() {
                        let room = MAX_OUTPUT.saturating_sub(k.len());
                        k.extend_from_slice(&chunk[..n.min(room)]);
                    }
                }
            }
        }
        let _ = tx.send(());
    });
    Reader { kept, done }
}

/// Runs a command without a shell and without input; it is killed when `timeout` is up.
/// Result: its output (stdout, and stderr when stdout is empty), or None if it could not run in time.
/// The readers get the same deadline: when a grandchild keeps a pipe open after the command ended, what
/// was read so far is returned instead of waiting for ever.
fn run_with_timeout(cmd: &str, args: &[&str], timeout: Duration) -> Option<String> {
    let ran = run_with_timeout_split(cmd, args, timeout)?;
    let text = if ran.stdout.trim().is_empty() {
        ran.stderr
    } else {
        ran.stdout
    };
    Some(text.trim().to_owned())
}

/// The same, with stdout, stderr and the exit code kept apart.
fn run_with_timeout_split(cmd: &str, args: &[&str], timeout: Duration) -> Option<Ran> {
    run_with_env(cmd, args, &[], timeout)
}

/// [`run_with_timeout_split`] with extra environment variables (`apply.rs` runs its changing commands through it).
pub(crate) fn run_with_env(
    cmd: &str,
    args: &[&str],
    env: &[(&str, &str)],
    timeout: Duration,
) -> Option<Ran> {
    spawn_and_wait(cmd, args, env, timeout, false)
}

/// Like [`run_with_env`], but the environment is only what is given here plus `LC_ALL=C` and `LANG=C`: nothing of the caller's (a proxy, a
/// `HOME`, `APT_CONFIG`, `CURL_*`) reaches the command. The changing commands of `apply.rs` run this way.
#[cfg(unix)]
pub(crate) fn run_clean(
    cmd: &str,
    args: &[&str],
    env: &[(&str, &str)],
    timeout: Duration,
) -> Option<Ran> {
    spawn_and_wait(cmd, args, env, timeout, true)
}

fn spawn_and_wait(
    cmd: &str,
    args: &[&str],
    env: &[(&str, &str)],
    timeout: Duration,
    clean: bool,
) -> Option<Ran> {
    let mut command = Command::new(cmd);
    if clean {
        command.env_clear().env("LANG", "C");
    }
    let mut child = command
        .args(args)
        .env("LC_ALL", "C")
        .envs(env.iter().copied())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    let out = drain(child.stdout.take()?);
    let err = drain(child.stderr.take()?);
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < timeout => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => {
                // The readers end when the pipes close; they are left to finish on their own.
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    let deadline = started + timeout;
    Some(Ran {
        code: status.code(),
        stdout: out.finish(deadline),
        stderr: err.finish(deadline),
    })
}

// ---------------------------------------------------------------- parsers

/// A field of an os-release or simple `KEY=value` file, quotes removed.
pub fn os_release_field(text: &str, key: &str) -> Option<String> {
    text.lines()
        .find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
        .map(|v| v.trim().trim_matches('"').to_owned())
        .filter(|v| !v.is_empty())
}

/// `OpenSSH_9.6p1 Ubuntu-3ubuntu13, OpenSSL …` → (9, 6). Also finds it inside
/// the usage text that older sshd versions print for `-V`.
pub fn parse_openssh(text: &str) -> Option<(u32, u32)> {
    let rest = &text[text.find("OpenSSH_")? + "OpenSSH_".len()..];
    let mut nums = rest
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty());
    let major = nums.next()?.parse().ok()?;
    let minor = nums.next()?.parse().ok()?;
    Some((major, minor))
}

/// Effective user id from `/proc/self/status` (`Uid: real effective saved fs`).
pub fn parse_euid(status: &str) -> Option<u32> {
    let line = status.lines().find(|l| l.starts_with("Uid:"))?;
    line.split_whitespace().nth(2)?.parse().ok()
}

/// Free megabytes from `df -Pk <path>` output.
pub fn parse_df_free_mb(text: &str) -> Option<u64> {
    let line = text.lines().nth(1)?;
    let kb: u64 = line.split_whitespace().nth(3)?.parse().ok()?;
    Some(kb / 1024)
}

// ---------------------------------------------------------------- checks

/// What one check found: its level and a short detail, in English and in German.
pub(crate) type Finding = (Level, String, String);

pub(crate) fn found(level: Level, en: impl Into<String>, de: impl Into<String>) -> Finding {
    (level, en.into(), de.into())
}

const SUPPORTED: [(&str, &str); 5] = [
    ("ubuntu", "22.04"),
    ("ubuntu", "24.04"),
    ("ubuntu", "26.04"),
    ("debian", "12"),
    ("debian", "13"),
];

fn os(p: &dyn Probe) -> Finding {
    let Some(text) = p.read("/etc/os-release") else {
        return found(
            Level::Fail,
            "no /etc/os-release: not a Linux server",
            "/etc/os-release fehlt: kein Linux-Server",
        );
    };
    let id = os_release_field(&text, "ID").unwrap_or_default();
    let version = os_release_field(&text, "VERSION_ID").unwrap_or_default();
    let name = os_release_field(&text, "PRETTY_NAME").unwrap_or_else(|| format!("{id} {version}"));
    if SUPPORTED.iter().any(|&(i, v)| i == id && v == version) {
        found(Level::Ok, name.clone(), name)
    } else {
        found(
            Level::Warn,
            format!("{name} · not tested yet (Ubuntu 22.04–26.04, Debian 12–13)"),
            format!("{name} · noch nicht getestet (Ubuntu 22.04–26.04, Debian 12–13)"),
        )
    }
}

/// A name that did not resolve is often a cached "no such name" from before a new DNS record existed: say so.
fn with_dns_hint(why: &str) -> String {
    if why == "name not resolved" {
        format!("{why}; DNS cache? try again in a few minutes")
    } else {
        why.to_owned()
    }
}

/// [`with_dns_hint`] in German. `why` comes from the connection attempt in English; a reason that is not known here is not repeated in
/// English (that would be a mixed sentence), it is just "failed".
fn with_dns_hint_de(why: &str) -> String {
    match why {
        "name not resolved" => {
            "Name nicht gefunden; vielleicht ein alter DNS-Eintrag im Zwischenspeicher? In ein paar Minuten noch einmal versuchen".to_owned()
        }
        "name lookup timed out" => "Namenssuche zu langsam".to_owned(),
        "timed out" => "keine Antwort in der Zeit".to_owned(),
        "connection refused" => "Verbindung abgelehnt".to_owned(),
        "network unreachable" => "Netz nicht erreichbar".to_owned(),
        "host unreachable" => "Rechner nicht erreichbar".to_owned(),
        "connection reset" => "Verbindung zurückgesetzt".to_owned(),
        "permission denied" => "nicht erlaubt".to_owned(),
        "no address" => "keine Adresse".to_owned(),
        _ => "fehlgeschlagen".to_owned(),
    }
}

fn arch(p: &dyn Probe) -> Finding {
    match p.run("uname", &["-m"]).as_deref() {
        Some(a @ ("x86_64" | "aarch64")) => found(Level::Ok, a, a),
        // macOS (and some BSDs) call the same architecture arm64
        Some("arm64") => found(
            Level::Ok,
            "aarch64 (reported as arm64)",
            "aarch64 (als arm64 gemeldet)",
        ),
        Some(other) => found(
            Level::Fail,
            format!("{other} · only x86_64 and aarch64"),
            format!("{other} · nur x86_64 und aarch64"),
        ),
        None => found(
            Level::Warn,
            "unknown (uname failed)",
            "unbekannt (uname ist fehlgeschlagen)",
        ),
    }
}

fn root(p: &dyn Probe) -> Finding {
    match p.read("/proc/self/status").as_deref().and_then(parse_euid) {
        Some(0) => found(
            Level::Ok,
            "yes · needed once, for setup",
            "ja · wird einmal für die Einrichtung gebraucht",
        ),
        Some(_) => found(
            Level::Info,
            "no · doctor works, setup needs sudo once",
            "nein · doctor geht auch so, die Einrichtung braucht einmal sudo",
        ),
        None => found(Level::Info, "unknown", "unbekannt"),
    }
}

fn systemd(p: &dyn Probe) -> Finding {
    if p.exists("/run/systemd/system") {
        found(Level::Ok, "running", "läuft")
    } else {
        found(
            Level::Fail,
            "not running · the daemon needs systemd",
            "läuft nicht · der Stonewave-Dienst braucht systemd",
        )
    }
}

/// The server's sshd is what checks certificates, so its version counts, not the client's.
fn openssh(p: &dyn Probe) -> Finding {
    if !p.exists(SSHD) {
        return found(
            Level::Warn,
            "no sshd · setup would install openssh-server",
            "kein sshd · die Einrichtung würde openssh-server installieren",
        );
    }
    match p.run(SSHD, &["-V"]).as_deref().and_then(parse_openssh) {
        Some(v) if v < MIN_OPENSSH => found(
            Level::Fail,
            format!(
                "sshd {}.{} · needs {}.{} or newer",
                v.0, v.1, MIN_OPENSSH.0, MIN_OPENSSH.1
            ),
            format!(
                "sshd {}.{} · braucht {}.{} oder neuer",
                v.0, v.1, MIN_OPENSSH.0, MIN_OPENSSH.1
            ),
        ),
        Some(v) => found(
            Level::Ok,
            format!("sshd {}.{} · certificates supported", v.0, v.1),
            format!("sshd {}.{} · Zertifikate werden unterstützt", v.0, v.1),
        ),
        None => found(
            Level::Warn,
            "sshd found, version unknown",
            "sshd gefunden, Version unbekannt",
        ),
    }
}

fn clock(p: &dyn Probe) -> Finding {
    match p
        .run("timedatectl", &["show", "-p", "NTPSynchronized", "--value"])
        .as_deref()
    {
        Some("yes") => found(Level::Ok, "synchronized", "synchron"),
        Some("no") => found(
            Level::Warn,
            "not synchronized · certificates depend on the time",
            "nicht synchron · Zertifikate hängen von der Uhrzeit ab",
        ),
        _ => found(
            Level::Warn,
            "unknown (timedatectl not available)",
            "unbekannt (timedatectl nicht verfügbar)",
        ),
    }
}

/// `https://host[:port]` as host and port.
pub(crate) fn host_port(base: &str) -> (String, u16) {
    let rest = base.split_once("://").map_or(base, |x| x.1);
    let rest = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    match rest.rsplit_once(':') {
        Some((h, port)) if port.parse::<u16>().is_ok() => {
            (h.to_owned(), port.parse().unwrap_or(443))
        }
        _ => (rest.to_owned(), 443),
    }
}

/// `STONEWAVE_ACCOUNT_URL` or `STONEWAVE_RELAY_URL` as host and port, when it is set (the same variables `connect` reads; the tests point
/// them at a made-up address on this machine so that no check reaches a live host). `None` when it is not set or has no host.
pub(crate) fn env_endpoint(p: &dyn Probe, name: &str) -> Option<(String, u16)> {
    let (host, port) = host_port(&p.env(name)?);
    (!host.is_empty()).then_some((host, port))
}

/// Where the sign-in of this program connects: the account service, or the address `STONEWAVE_ACCOUNT_URL` names.
pub(crate) fn account_endpoint(p: &dyn Probe) -> (String, u16) {
    env_endpoint(p, "STONEWAVE_ACCOUNT_URL").unwrap_or_else(|| (OUTBOUND_HOST.to_owned(), 443))
}

/// Where the daemon of this server connects: the address `STONEWAVE_RELAY_URL` names, else the relay it was set up with, else the default one.
fn relay_endpoint(p: &dyn Probe) -> (String, u16) {
    if let Some(e) = env_endpoint(p, "STONEWAVE_RELAY_URL") {
        return e;
    }
    let path = format!("{}/{}", crate::setup::VAR_LIB, crate::relay::IDENTITY_FILE);
    let base = p
        .read(&path)
        .and_then(|t| crate::relay::Identity::parse(&t))
        .map_or_else(|| crate::connect::DEFAULT_RELAY.to_owned(), |i| i.relay);
    host_port(&base)
}

fn outbound(p: &dyn Probe) -> Finding {
    outbound_to(p, Some(relay_endpoint(p)), Who::Server)
}

/// Whose background part the outbound check talks about: the daemon of a Linux server, or what runs on a Windows PC. The texts say what
/// is true for each (a PC has no daemon of that kind: its background part is a task of the signed-in user).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Who {
    Server,
    Pc,
}

/// The outbound check. `relay` is where the daemon of this server connects; `None` on a PC that is not connected yet: then only the account
/// is looked at.
pub(crate) fn outbound_to(p: &dyn Probe, relay: Option<(String, u16)>, who: Who) -> Finding {
    let (account_host, account_port) = account_endpoint(p);
    // what is said about the part that keeps the line to Wave
    let (needs_en, needs_de, uses_en, uses_de, only_en, only_de) = match who {
        Who::Server => (
            "the daemon needs it",
            "der Stonewave-Dienst braucht es",
            "the daemon must use it",
            "der Stonewave-Dienst muss ihn nutzen",
            "the daemon only connects outbound",
            "der Stonewave-Dienst baut die Verbindung nur nach außen auf",
        ),
        Who::Pc => (
            "the background part of this PC needs it",
            "der Hintergrundteil dieses PCs braucht es",
            "the background part of this PC must use it",
            "der Hintergrundteil dieses PCs muss ihn nutzen",
            "the background part of this PC only connects outbound",
            "der Hintergrundteil dieses PCs baut die Verbindung nur nach außen auf",
        ),
    };
    match p.connect(&account_host, account_port) {
        Ok(d) => {
            // The sign-in goes to the account, the daemon lives on the relay: both must be reachable. The relay is
            // only a warning, because it may not be switched on yet.
            let Some((host, port)) = relay else {
                return found(
                    Level::Ok,
                    format!("account {} ms (port {account_port})", d.as_millis()),
                    format!("Stonewave-Konto {} ms (Port {account_port})", d.as_millis()),
                );
            };
            match p.connect(&host, port) {
                Ok(r) => found(
                    Level::Ok,
                    format!(
                        "account {} ms · relay {} ms (port {port})",
                        d.as_millis(),
                        r.as_millis()
                    ),
                    format!(
                        "Stonewave-Konto {} ms · Leitung zu Wave {} ms (Port {port})",
                        d.as_millis(),
                        r.as_millis()
                    ),
                ),
                Err(why) => found(
                    Level::Warn,
                    format!(
                        "account reachable ({} ms) · relay {host}:{port} not reachable ({}): {needs_en}",
                        d.as_millis(),
                        with_dns_hint(&why)
                    ),
                    format!(
                        "Konto erreichbar ({} ms) · Leitung zu Wave {host}:{port} nicht erreichbar ({}): {needs_de}",
                        d.as_millis(),
                        with_dns_hint_de(&why)
                    ),
                ),
            }
        }
        Err(why) => {
            let proxy = ["https_proxy", "HTTPS_PROXY", "all_proxy", "ALL_PROXY"]
                .iter()
                .any(|v| p.env(v).is_some());
            if proxy {
                // Direct traffic is blocked but a proxy is configured: setup can
                // still work once the daemon speaks through proxies.
                found(
                    Level::Warn,
                    format!("no direct connection ({why}) · a proxy is set; {uses_en}"),
                    format!(
                        "keine direkte Verbindung ({}) · ein Proxy ist gesetzt; {uses_de}",
                        with_dns_hint_de(&why)
                    ),
                )
            } else {
                found(
                    Level::Fail,
                    format!(
                        "{account_host}:{account_port} not reachable ({}) · {only_en}",
                        with_dns_hint(&why)
                    ),
                    format!(
                        "{account_host}:{account_port} nicht erreichbar ({}) · {only_de}",
                        with_dns_hint_de(&why)
                    ),
                )
            }
        }
    }
}

fn disk(p: &dyn Probe) -> Finding {
    match p
        .run("df", &["-Pk", "/var"])
        .as_deref()
        .and_then(parse_df_free_mb)
    {
        Some(mb) if mb >= MIN_FREE_MB => found(
            Level::Ok,
            format!("{mb} MB free on /var"),
            format!("{mb} MB frei auf /var"),
        ),
        Some(mb) => found(
            Level::Warn,
            format!("only {mb} MB free on /var"),
            format!("nur {mb} MB frei auf /var"),
        ),
        None => found(
            Level::Warn,
            "unknown (df failed)",
            "unbekannt (df ist fehlgeschlagen)",
        ),
    }
}

/// ufw's service is active on Ubuntu even when the firewall is off, so the
/// switch in ufw.conf decides (readable without root).
fn firewall(p: &dyn Probe) -> Finding {
    match p
        .read("/etc/ufw/ufw.conf")
        .as_deref()
        .and_then(|t| os_release_field(t, "ENABLED"))
    {
        Some(v) if v.eq_ignore_ascii_case("yes") => found(
            Level::Info,
            "ufw on · setup keeps it as it is",
            "ufw ist an · die Einrichtung lässt es, wie es ist",
        ),
        Some(_) => found(
            Level::Info,
            "ufw installed but off · setup would propose basics, you confirm",
            "ufw ist installiert, aber aus · die Einrichtung schlägt Grundregeln vor, du bestätigst",
        ),
        None => found(
            Level::Info,
            "no ufw · setup would propose basics, you confirm",
            "kein ufw · die Einrichtung schlägt Grundregeln vor, du bestätigst",
        ),
    }
}

fn existing(p: &dyn Probe) -> Finding {
    if p.exists("/etc/stonewave") {
        found(
            Level::Info,
            "already set up · setup checks and keeps it",
            "schon eingerichtet · die Einrichtung prüft es und lässt es, wie es ist",
        )
    } else {
        found(Level::Info, "not set up yet", "noch nicht eingerichtet")
    }
}

type CheckFn = fn(&dyn Probe) -> Finding;

/// One row of a check list: id, English label, German label, check.
pub(crate) type Def = (&'static str, &'static str, &'static str, CheckFn);

/// All checks, in the order they are shown: id, English label, German label, check.
pub const CHECKS: [Def; 10] = [
    ("os", "System", "System", os),
    ("arch", "CPU", "CPU", arch),
    ("root", "Root", "Root-Rechte", root),
    ("systemd", "systemd", "systemd", systemd),
    ("openssh", "OpenSSH", "OpenSSH", openssh),
    ("clock", "Clock", "Uhr", clock),
    ("outbound", "Outbound", "Verbindung zu Stonewave", outbound),
    ("disk", "Disk", "Festplatte", disk),
    ("firewall", "Firewall", "Firewall", firewall),
    ("existing", "Stonewave", "Stonewave", existing),
];

fn to_check(
    id: &'static str,
    label: &'static str,
    label_de: &'static str,
    (level, detail, detail_de): Finding,
) -> Check {
    Check {
        id,
        label,
        label_de,
        level,
        detail,
        detail_de,
    }
}

pub fn run_all(p: &dyn Probe) -> Vec<Check> {
    run_defs(p, &CHECKS)
}

/// Runs the checks of one list, in its order.
pub(crate) fn run_defs(p: &dyn Probe, defs: &[Def]) -> Vec<Check> {
    defs.iter()
        .map(|&(id, label, label_de, f)| to_check(id, label, label_de, f(p)))
        .collect()
}

/// The English sentence of a check (what the daemon reports in its health report) as the German `stonewave status` says it, or `None` when
/// the sentence is not one of this file's. `status` then shows it after a German lead-in instead of mixing the languages. The guard test
/// `status_knows_every_sentence_of_every_check` runs every made-up server through it and compares with what [`run_all`] says in German.
pub fn detail_de(id: &str, en: &str) -> Option<String> {
    let exact = |pairs: &[(&str, &str)]| {
        pairs
            .iter()
            .find(|(e, _)| *e == en)
            .map(|(_, d)| (*d).to_owned())
    };
    match id {
        "os" => exact(&[(
            "no /etc/os-release: not a Linux server",
            "/etc/os-release fehlt: kein Linux-Server",
        )])
        .or_else(|| {
            let name = en.strip_suffix(" · not tested yet (Ubuntu 22.04–26.04, Debian 12–13)")?;
            Some(format!(
                "{name} · noch nicht getestet (Ubuntu 22.04–26.04, Debian 12–13)"
            ))
        }),
        "arch" => exact(&[
            (
                "aarch64 (reported as arm64)",
                "aarch64 (als arm64 gemeldet)",
            ),
            (
                "unknown (uname failed)",
                "unbekannt (uname ist fehlgeschlagen)",
            ),
        ])
        .or_else(|| {
            let other = en.strip_suffix(" · only x86_64 and aarch64")?;
            Some(format!("{other} · nur x86_64 und aarch64"))
        }),
        "root" => exact(&[
            (
                "yes · needed once, for setup",
                "ja · wird einmal für die Einrichtung gebraucht",
            ),
            (
                "no · doctor works, setup needs sudo once",
                "nein · doctor geht auch so, die Einrichtung braucht einmal sudo",
            ),
            ("unknown", "unbekannt"),
        ]),
        "systemd" => exact(&[
            ("running", "läuft"),
            (
                "not running · the daemon needs systemd",
                "läuft nicht · der Stonewave-Dienst braucht systemd",
            ),
        ]),
        "openssh" => exact(&[
            (
                "no sshd · setup would install openssh-server",
                "kein sshd · die Einrichtung würde openssh-server installieren",
            ),
            (
                "sshd found, version unknown",
                "sshd gefunden, Version unbekannt",
            ),
        ])
        .or_else(|| {
            let v = en.strip_prefix("sshd ")?;
            if let Some(v) = v.strip_suffix(" or newer") {
                let (have, need) = v.split_once(" · needs ")?;
                return Some(format!("sshd {have} · braucht {need} oder neuer"));
            }
            let have = v.strip_suffix(" · certificates supported")?;
            Some(format!("sshd {have} · Zertifikate werden unterstützt"))
        }),
        "clock" => exact(&[
            ("synchronized", "synchron"),
            (
                "not synchronized · certificates depend on the time",
                "nicht synchron · Zertifikate hängen von der Uhrzeit ab",
            ),
            (
                "unknown (timedatectl not available)",
                "unbekannt (timedatectl nicht verfügbar)",
            ),
        ]),
        "outbound" => outbound_de(en),
        "disk" => {
            exact(&[("unknown (df failed)", "unbekannt (df ist fehlgeschlagen)")]).or_else(|| {
                if let Some(mb) = en
                    .strip_prefix("only ")
                    .and_then(|r| r.strip_suffix(" MB free on /var"))
                {
                    return Some(format!("nur {mb} MB frei auf /var"));
                }
                let mb = en.strip_suffix(" MB free on /var")?;
                Some(format!("{mb} MB frei auf /var"))
            })
        }
        "firewall" => exact(&[
            (
                "ufw on · setup keeps it as it is",
                "ufw ist an · die Einrichtung lässt es, wie es ist",
            ),
            (
                "ufw installed but off · setup would propose basics, you confirm",
                "ufw ist installiert, aber aus · die Einrichtung schlägt Grundregeln vor, du bestätigst",
            ),
            (
                "no ufw · setup would propose basics, you confirm",
                "kein ufw · die Einrichtung schlägt Grundregeln vor, du bestätigst",
            ),
        ]),
        "existing" => exact(&[
            (
                "already set up · setup checks and keeps it",
                "schon eingerichtet · die Einrichtung prüft es und lässt es, wie es ist",
            ),
            ("not set up yet", "noch nicht eingerichtet"),
        ]),
        _ => None,
    }
}

/// The reason of a failed connection as `with_dns_hint` wrote it, without the hint.
fn why_of(with_hint: &str) -> &str {
    with_hint
        .strip_suffix("; DNS cache? try again in a few minutes")
        .unwrap_or(with_hint)
}

fn outbound_de(en: &str) -> Option<String> {
    if let Some(r) = en.strip_prefix("account reachable (") {
        let (ms, r) = r.split_once(" ms) · relay ")?;
        let (addr, r) = r.split_once(" not reachable (")?;
        let why = r.strip_suffix("): the daemon needs it")?;
        return Some(format!(
            "Konto erreichbar ({ms} ms) · Leitung zu Wave {addr} nicht erreichbar ({}): der Stonewave-Dienst braucht es",
            with_dns_hint_de(why_of(why))
        ));
    }
    if let Some(r) = en.strip_prefix("no direct connection (") {
        let why = r.strip_suffix(") · a proxy is set; the daemon must use it")?;
        return Some(format!(
            "keine direkte Verbindung ({}) · ein Proxy ist gesetzt; der Stonewave-Dienst muss ihn nutzen",
            with_dns_hint_de(why_of(why))
        ));
    }
    // "<host>:<port> not reachable (<why>) · the daemon only connects outbound"
    if let Some((addr, r)) = en.split_once(" not reachable (")
        && !addr.contains(' ')
        && addr.contains(':')
    {
        let why = r.strip_suffix(") · the daemon only connects outbound")?;
        return Some(format!(
            "{addr} nicht erreichbar ({}) · der Stonewave-Dienst baut die Verbindung nur nach außen auf",
            with_dns_hint_de(why_of(why))
        ));
    }
    let r = en.strip_prefix("account ")?;
    let (d, r) = r.split_once(" ms · relay ")?;
    let (rt, port) = r.split_once(" ms (port ")?;
    let port = port.strip_suffix(')')?;
    Some(format!(
        "Stonewave-Konto {d} ms · Leitung zu Wave {rt} ms (Port {port})"
    ))
}

/// Whether setup could go ahead: no check failed.
pub fn passed(checks: &[Check]) -> bool {
    checks.iter().all(|c| c.level != Level::Fail)
}

// ---------------------------------------------------------------- output

fn icon(m: ColorMode, level: Level) -> String {
    match level {
        Level::Ok => m.fg_bold(pal::GREEN, "✓"),
        Level::Warn => m.fg_bold(pal::AMBER, "◆"),
        Level::Fail => m.fg_bold(pal::RED, "✗"),
        Level::Info => m.fg(pal::GREY, "·"),
    }
}

fn pad(label: &str, label_w: usize) -> String {
    " ".repeat(label_w.saturating_sub(label.chars().count()) + 2)
}

fn row(m: ColorMode, c: &Check, label_w: usize, lang: Lang) -> String {
    let text = c.detail_in(lang);
    let detail = match c.level {
        Level::Fail => m.fg(pal::RED, text),
        Level::Warn => m.fg(pal::AMBER, text),
        _ => m.fg(pal::GREY, text),
    };
    let label = c.label_in(lang);
    format!(
        "{DETAIL}{} {label}{}{detail}",
        icon(m, c.level),
        pad(label, label_w)
    )
}

fn running_row(m: ColorMode, label: &str, label_w: usize, t: f32, lang: Lang) -> String {
    format!(
        "{DETAIL}{} {}{}{}",
        pulse_dot(m, t),
        m.bold(label),
        pad(label, label_w),
        m.fg(pal::CYAN, lang.pick("prüft", "checking"))
    )
}

fn waiting_row(m: ColorMode, label: &str) -> String {
    format!("{DETAIL}{} {}", m.fg(pal::DIM, "○"), m.fg(pal::DIM, label))
}

/// Machine-readable result for agents: one JSON object.
pub fn to_json(host: &str, checks: &[Check]) -> String {
    json_with(host, checks, "")
}

/// The JSON of the PC checks: the same object as [`to_json`] (same fields, in the same order), with `"os":"windows"` after `applicable`.
pub fn to_json_pc(host: &str, checks: &[Check]) -> String {
    json_with(host, checks, r#","os":"windows""#)
}

/// The schema name of `doctor --json` (`doctor --health --json` is `stonewave.health/1`, a different report).
pub const SCHEMA: &str = "stonewave.doctor/1";

fn json_with(host: &str, checks: &[Check], tail: &str) -> String {
    let items: Vec<String> = checks
        .iter()
        .map(|c| {
            format!(
                r#"{{"id":"{}","level":"{}","detail":"{}"}}"#,
                c.id,
                c.level.as_str(),
                json_escape(&c.detail)
            )
        })
        .collect();
    format!(
        r#"{{"schema":"{SCHEMA}","host":"{}","passed":{},"checks":[{}],"applicable":true{tail}}}"#,
        json_escape(host),
        passed(checks),
        items.join(",")
    )
}

/// Which list of checks a screen shows: those of a Linux server, or those of a Windows PC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Server,
    Pc,
}

impl Kind {
    /// The list for this system: the PC checks on Windows, else the checks of a server.
    pub fn of(os: &crate::platform::Os) -> Kind {
        if crate::platform::has_pc_doctor(os) {
            Kind::Pc
        } else {
            Kind::Server
        }
    }

    pub(crate) fn defs(self) -> &'static [Def] {
        match self {
            Kind::Server => &CHECKS,
            Kind::Pc => &crate::pc_doctor::PC_CHECKS,
        }
    }

    /// The JSON of finished checks.
    pub fn json(self, host: &str, checks: &[Check]) -> String {
        match self {
            Kind::Server => to_json(host, checks),
            Kind::Pc => to_json_pc(host, checks),
        }
    }
}

/// Runs the checks one after another and shows them as they finish.
///
/// Each check runs on its own detached thread, so the screen keeps moving
/// while one waits and Ctrl-C stops at once (a check still running is simply
/// left behind when the program ends).
pub fn show(
    term: &mut Term,
    host: &str,
    p: &'static dyn Probe,
    lang: Lang,
    kind: Kind,
) -> Result<Vec<Check>> {
    let m = term.mode();
    let defs = kind.defs();
    let label_w = label_width(defs, lang);
    term.blank();
    for l in head_lines(m, host, lang, kind) {
        term.line(&l);
    }
    term.blank();

    let mut done: Vec<Check> = Vec::with_capacity(defs.len());
    if !term.caps.live {
        for c in run_defs(p, defs) {
            term.line(&row(m, &c, label_w, lang));
            done.push(c);
        }
        term.flush()?;
        return Ok(done);
    }

    term.hide_cursor();
    let mark = term.mark();
    let t0 = Instant::now();
    for (i, &(id, label, label_de, f)) in defs.iter().enumerate() {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(f(p));
        });
        let finding = loop {
            let t = if term.caps.animate {
                t0.elapsed().as_secs_f32()
            } else {
                0.0
            };
            let mut lines: Vec<String> = done.iter().map(|c| row(m, c, label_w, lang)).collect();
            lines.push(running_row(m, lang.pick(label_de, label), label_w, t, lang));
            lines.extend(
                defs[i + 1..]
                    .iter()
                    .map(|&(_, l, l_de, _)| waiting_row(m, lang.pick(l_de, l))),
            );
            term.repaint(mark, &lines);
            match rx.try_recv() {
                Ok(finding) => break finding,
                // A check that panicked counts as unknown instead of taking the screen down.
                Err(mpsc::TryRecvError::Disconnected) => {
                    break found(Level::Warn, "check crashed", "Prüfung abgestürzt");
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
            term.wait(Duration::from_millis(40))?;
        };
        done.push(to_check(id, label, label_de, finding));
    }
    let lines: Vec<String> = done.iter().map(|c| row(m, c, label_w, lang)).collect();
    term.repaint(mark, &lines);
    term.flush()?;
    Ok(done)
}

/// The widest label, so the details line up.
fn label_width(defs: &[Def], lang: Lang) -> usize {
    defs.iter()
        .map(|&(_, l, l_de, _)| lang.pick(l_de, l).chars().count())
        .max()
        .unwrap_or(0)
}

/// The heading of the screen and its promise.
fn head_lines(m: ColorMode, host: &str, lang: Lang, kind: Kind) -> [String; 2] {
    let title = match (kind, lang) {
        (Kind::Server, Lang::De) => format!("Prüfe {host}"),
        (Kind::Server, Lang::En) => format!("Checking {host}"),
        // the machine's name is in the banner above; this says which kind of machine the list is for
        (Kind::Pc, Lang::De) => "Dieser Rechner · Windows-PC".to_owned(),
        (Kind::Pc, Lang::En) => "This computer · Windows PC".to_owned(),
    };
    [
        format!("{INDENT}{} {}", m.fg(pal::CYAN, "●"), m.bold(&title)),
        format!(
            "{DETAIL}{}",
            m.fg(
                pal::GREY,
                lang.pick(
                    "Nur lesen: Auf diesem Computer wird nichts geändert.",
                    "Read only: nothing on this machine is changed."
                )
            )
        ),
    ]
}

/// The closing line: what the result means.
fn verdict_line(m: ColorMode, checks: &[Check], lang: Lang, kind: Kind) -> String {
    let fails = checks.iter().filter(|c| c.level == Level::Fail).count();
    let warns = checks.iter().filter(|c| c.level == Level::Warn).count();
    if fails == 0 {
        let extra = match (warns, lang) {
            (0, _) => String::new(),
            (n, Lang::De) => format!(" · {n} zum Ansehen"),
            (n, Lang::En) => format!(" · {n} to look at"),
        };
        format!(
            "{INDENT}{} {}{}",
            m.fg_bold(pal::GREEN, "✓"),
            m.bold(match kind {
                Kind::Server => lang.pick("Bereit zum Verbinden", "Ready to connect"),
                Kind::Pc => lang.pick("Alles in Ordnung", "All good"),
            }),
            m.fg(pal::GREY, &extra)
        )
    } else {
        let text = match (fails, lang) {
            (1, Lang::De) => "Nicht bereit · 1 Prüfung fehlgeschlagen".to_owned(),
            (n, Lang::De) => format!("Nicht bereit · {n} Prüfungen fehlgeschlagen"),
            (1, Lang::En) => "Not ready · 1 check failed".to_owned(),
            (n, Lang::En) => format!("Not ready · {n} checks failed"),
        };
        format!("{INDENT}{} {}", m.fg_bold(pal::RED, "✗"), m.bold(&text))
    }
}

/// The closing lines: what the result means.
pub fn verdict(term: &mut Term, checks: &[Check], lang: Lang, kind: Kind) -> Result<()> {
    let m = term.mode();
    term.blank();
    term.line(&verdict_line(m, checks, lang, kind));
    term.flush()?;
    Ok(())
}

/// The whole text of `stonewave doctor` for finished checks, without colour: what the screen shows at the end (not the banner above it).
#[cfg(test)]
fn plain_screen(host: &str, checks: &[Check], lang: Lang) -> String {
    plain_screen_kind(host, checks, lang, Kind::Server)
}

#[cfg(test)]
pub(crate) fn plain_screen_kind(host: &str, checks: &[Check], lang: Lang, kind: Kind) -> String {
    let m = ColorMode::None;
    let label_w = label_width(kind.defs(), lang);
    let mut out = String::new();
    out.push('\n');
    for l in head_lines(m, host, lang, kind) {
        out.push_str(&l);
        out.push('\n');
    }
    out.push('\n');
    for c in checks {
        out.push_str(&row(m, c, label_w, lang));
        out.push('\n');
    }
    out.push('\n');
    out.push_str(&verdict_line(m, checks, lang, kind));
    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_fixed_probe_runs_with_a_cleared_environment_and_a_fixed_path() {
        let r = SYSTEM.run_fixed("env", &[]).expect("env runs");
        assert_eq!(r.code, Some(0));
        let mut lines: Vec<&str> = r.stdout.lines().collect();
        lines.sort_unstable();
        let path = format!("PATH={FIXED_PATH}");
        assert_eq!(lines, ["LANG=C", "LC_ALL=C", path.as_str()]);
        // a program that is in none of the fixed folders is not found, whatever the caller's PATH says
        assert!(SYSTEM.run_fixed("stonewave-no-such-program", &[]).is_none());
    }
    use std::collections::HashMap;

    #[cfg(windows)]
    fn big_output_command() -> (&'static str, Vec<&'static str>) {
        (
            "powershell",
            vec![
                "-NoProfile",
                "-Command",
                "[Console]::Out.Write('x' * 3000000)",
            ],
        )
    }

    #[cfg(not(windows))]
    fn big_output_command() -> (&'static str, Vec<&'static str>) {
        ("head", vec!["-c", "3000000", "/dev/zero"])
    }

    #[test]
    fn the_real_system_caps_long_output_and_returns_in_time() {
        let (cmd, args) = big_output_command();
        let started = Instant::now();
        let out = run_with_timeout(cmd, &args, Duration::from_secs(30)).expect("the command runs");
        assert!(started.elapsed() < Duration::from_secs(30));
        assert!(
            out.len() > 64 * 1024,
            "more than a pipe holds: {}",
            out.len()
        );
        assert!(out.len() <= MAX_OUTPUT, "capped: {}", out.len());
    }

    #[cfg(unix)]
    #[test]
    fn a_grandchild_that_keeps_the_pipe_open_does_not_hold_us_up() {
        let started = Instant::now();
        // the background `sleep` inherits stdout and outlives the shell
        let out = run_with_timeout("sh", &["-c", "sleep 20 & echo hi"], Duration::from_secs(2));
        assert_eq!(out.as_deref(), Some("hi"));
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    /// A made-up server.
    #[derive(Default)]
    struct Fake {
        files: HashMap<&'static str, &'static str>,
        cmds: HashMap<&'static str, &'static str>,
        env: HashMap<&'static str, &'static str>,
        reachable: bool,
    }

    impl Probe for Fake {
        fn read(&self, path: &str) -> Option<String> {
            self.files.get(path).map(|s| (*s).to_owned())
        }
        fn exists(&self, path: &str) -> bool {
            self.files.contains_key(path)
        }
        fn run(&self, cmd: &str, args: &[&str]) -> Option<String> {
            let key = format!("{cmd} {}", args.join(" "));
            self.cmds.get(key.as_str()).map(|s| (*s).to_owned())
        }
        fn connect(&self, _: &str, _: u16) -> std::result::Result<Duration, String> {
            if self.reachable {
                Ok(Duration::from_millis(23))
            } else {
                Err("timed out".into())
            }
        }
        fn env(&self, name: &str) -> Option<String> {
            self.env.get(name).map(|s| (*s).to_owned())
        }
    }

    fn good_server() -> Fake {
        Fake {
            files: HashMap::from([
                (
                    "/etc/os-release",
                    "PRETTY_NAME=\"Ubuntu 24.04.1 LTS\"\nID=ubuntu\nVERSION_ID=\"24.04\"\n",
                ),
                ("/proc/self/status", "Name:\tstonewave\nUid:\t0\t0\t0\t0\n"),
                ("/run/systemd/system", ""),
                ("/usr/sbin/sshd", ""),
                (
                    "/etc/ufw/ufw.conf",
                    "# comment\nENABLED=yes\nLOGLEVEL=low\n",
                ),
            ]),
            cmds: HashMap::from([
                ("uname -m", "x86_64"),
                (
                    "/usr/sbin/sshd -V",
                    "OpenSSH_9.6p1 Ubuntu-3ubuntu13.5, OpenSSL 3.0.13 30 Jan 2024",
                ),
                ("timedatectl show -p NTPSynchronized --value", "yes"),
                (
                    "df -Pk /var",
                    "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/sda1 40000000 10000000 30000000 25% /\n",
                ),
            ]),
            env: HashMap::new(),
            reachable: true,
        }
    }

    fn get<'a>(checks: &'a [Check], id: &str) -> &'a Check {
        checks.iter().find(|c| c.id == id).unwrap()
    }

    fn level(checks: &[Check], id: &str) -> Level {
        get(checks, id).level
    }

    #[test]
    fn a_good_server_passes() {
        let checks = run_all(&good_server());
        assert!(passed(&checks), "{checks:#?}");
        for id in [
            "os", "arch", "root", "systemd", "openssh", "clock", "outbound", "disk",
        ] {
            assert_eq!(level(&checks, id), Level::Ok, "{id}");
        }
        assert!(get(&checks, "firewall").detail.starts_with("ufw on"));
    }

    #[test]
    fn failures_are_named() {
        let mut s = good_server();
        s.files.remove("/run/systemd/system");
        s.reachable = false;
        // Old sshd: -V is unknown, the version is in the usage text.
        s.cmds.insert(
            "/usr/sbin/sshd -V",
            "unknown option -- V\nOpenSSH_7.4p1, OpenSSL 1.0.2k-fips\nusage: sshd [-46DdeiqTt]",
        );
        let checks = run_all(&s);
        assert!(!passed(&checks));
        assert_eq!(level(&checks, "systemd"), Level::Fail);
        assert_eq!(level(&checks, "outbound"), Level::Fail);
        assert_eq!(level(&checks, "openssh"), Level::Fail);
    }

    #[test]
    fn macos_calls_aarch64_arm64() {
        let mut s = good_server();
        s.cmds.insert("uname -m", "arm64");
        let checks = run_all(&s);
        let c = get(&checks, "arch");
        assert_eq!(c.level, Level::Ok, "{c:?}");
        assert!(c.detail.contains("aarch64"), "{}", c.detail);
        s.cmds.insert("uname -m", "riscv64");
        assert_eq!(get(&run_all(&s), "arch").level, Level::Fail);
    }

    #[test]
    fn an_unresolved_name_suggests_a_dns_cache_and_other_errors_do_not() {
        assert!(
            with_dns_hint("name not resolved").contains("DNS cache? try again in a few minutes")
        );
        assert_eq!(with_dns_hint("timed out"), "timed out");
    }

    #[test]
    fn soft_problems_only_warn() {
        let mut s = good_server();
        s.files.insert(
            "/etc/os-release",
            "ID=fedora\nVERSION_ID=41\nPRETTY_NAME=\"Fedora 41\"\n",
        );
        s.files
            .insert("/proc/self/status", "Uid:\t1000\t1000\t1000\t1000\n");
        s.files.remove("/usr/sbin/sshd");
        s.cmds
            .insert("timedatectl show -p NTPSynchronized --value", "no");
        s.cmds.remove("df -Pk /var");
        let checks = run_all(&s);
        assert!(passed(&checks), "{checks:#?}");
        assert_eq!(level(&checks, "os"), Level::Warn);
        assert_eq!(level(&checks, "root"), Level::Info);
        assert_eq!(level(&checks, "openssh"), Level::Warn);
        assert_eq!(level(&checks, "clock"), Level::Warn);
        assert_eq!(level(&checks, "disk"), Level::Warn);
    }

    #[test]
    fn ufw_service_alone_does_not_mean_on() {
        let mut s = good_server();
        s.files.insert("/etc/ufw/ufw.conf", "ENABLED=no\n");
        assert!(
            get(&run_all(&s), "firewall")
                .detail
                .starts_with("ufw installed but off")
        );
        s.files.remove("/etc/ufw/ufw.conf");
        assert!(get(&run_all(&s), "firewall").detail.starts_with("no ufw"));
    }

    #[test]
    fn a_proxy_turns_blocked_outbound_into_a_warning() {
        let mut s = good_server();
        s.reachable = false;
        s.env.insert("https_proxy", "http://proxy.example:3128");
        let checks = run_all(&s);
        assert_eq!(level(&checks, "outbound"), Level::Warn);
        assert!(passed(&checks));
    }

    #[test]
    fn not_linux_fails_cleanly() {
        let checks = run_all(&Fake::default());
        assert!(!passed(&checks));
        assert_eq!(level(&checks, "os"), Level::Fail);
        assert_eq!(checks.len(), CHECKS.len());
    }

    #[test]
    fn parsers() {
        assert_eq!(
            parse_openssh("OpenSSH_10.2p1 Ubuntu-2ubuntu3.8, OpenSSL 3.5.5"),
            Some((10, 2))
        );
        assert_eq!(parse_openssh("OpenSSH_8.2p1"), Some((8, 2)));
        assert_eq!(parse_openssh("ssh: command not found"), None);
        assert_eq!(parse_euid("Uid:\t1000\t0\t0\t0\n"), Some(0));
        assert_eq!(parse_euid("Name: x\n"), None);
        assert_eq!(parse_df_free_mb("h\n/dev/x 100 50 2048 50% /\n"), Some(2));
        assert_eq!(parse_df_free_mb("h\n"), None);
    }

    #[test]
    fn the_schema_is_the_same_for_a_server_and_a_pc_and_not_the_health_schema() {
        let checks = run_all(&good_server());
        for j in [to_json("h", &checks), to_json_pc("h", &checks)] {
            let v: serde_json::Value = serde_json::from_str(&j).unwrap();
            assert_eq!(v["schema"], "stonewave.doctor/1");
        }
        assert_eq!(SCHEMA, "stonewave.doctor/1");
        assert_ne!(SCHEMA, crate::health_checks::SCHEMA);
    }

    #[test]
    fn json_is_one_object() {
        let checks = run_all(&good_server());
        let j = to_json("srv \"1\"", &checks);
        assert!(
            j.starts_with(r#"{"schema":"stonewave.doctor/1","host":"srv \"1\"","passed":true,"checks":[{"id":"os","level":"ok""#),
            "{j}"
        );
        assert_eq!(j.matches(r#""id":"#).count(), CHECKS.len());
        assert!(j.ends_with(r#""applicable":true}"#), "{j}");
    }

    #[test]
    fn host_and_port_of_the_relay_address() {
        assert_eq!(
            host_port("https://relay.example"),
            ("relay.example".to_owned(), 443)
        );
        assert_eq!(
            host_port("http://127.0.0.1:18095"),
            ("127.0.0.1".to_owned(), 18095)
        );
        assert_eq!(
            host_port("https://relay.example:8443"),
            ("relay.example".to_owned(), 8443)
        );
    }

    /// Words that mark an English sentence; none of them may appear in the German screen.
    const ENGLISH: [&str; 14] = [
        "not ",
        " free",
        "unknown",
        "needs",
        "synchronized",
        "running",
        "reachable",
        "checks failed",
        "Read only",
        "Checking",
        "setup would",
        "certificates",
        "proxy is set",
        "daemon",
    ];

    /// The servers whose screens are compared: a good one, a failing one, one with soft problems, and one behind a proxy.
    fn servers() -> Vec<Fake> {
        let mut failing = good_server();
        failing.files.remove("/run/systemd/system");
        failing.reachable = false;
        failing.cmds.insert("uname -m", "riscv64");
        failing.cmds.insert(
            "/usr/sbin/sshd -V",
            "OpenSSH_7.4p1, OpenSSL 1.0.2k-fips
usage: sshd",
        );
        let mut soft = good_server();
        soft.files.insert(
            "/etc/os-release",
            "ID=fedora
VERSION_ID=41
PRETTY_NAME=\"Fedora 41\"
",
        );
        soft.files.insert(
            "/proc/self/status",
            "Uid:	1000	1000	1000	1000
",
        );
        soft.files.remove("/usr/sbin/sshd");
        soft.files.remove("/etc/ufw/ufw.conf");
        soft.cmds
            .insert("timedatectl show -p NTPSynchronized --value", "no");
        soft.cmds.remove("df -Pk /var");
        let mut proxy = good_server();
        proxy.reachable = false;
        proxy.env.insert("https_proxy", "http://proxy.example:3128");
        let mut tiny = good_server();
        tiny.cmds.insert(
            "df -Pk /var",
            "h
/dev/sda1 4000 1000 300000 25% /
",
        );
        vec![good_server(), failing, soft, proxy, tiny, Fake::default()]
    }

    #[test]
    fn the_screen_is_german_by_default_and_english_on_request() {
        for (n, s) in servers().iter().enumerate() {
            let checks = run_all(s);
            let de = plain_screen("web-01", &checks, Lang::De);
            let en = plain_screen("web-01", &checks, Lang::En);
            for bad in ENGLISH {
                assert!(
                    !de.contains(bad),
                    "server {n}: `{bad}` in the German screen
{de}"
                );
            }
            assert!(
                de.contains("Prüfe web-01") && de.contains("Nur lesen: Auf diesem Computer"),
                "{de}"
            );
            assert!(
                en.contains("Checking web-01") && en.contains("Read only: nothing on this machine"),
                "{en}"
            );
            // one line per check in both, and the German one is not the English one
            assert_eq!(de.lines().count(), en.lines().count());
            assert_ne!(de, en);
            if n == 0 {
                println!(
                    "--- doctor, de
{de}--- doctor, en
{en}"
                );
            }
        }
    }

    #[test]
    fn the_verdict_names_what_it_means_in_both_languages() {
        let m = ColorMode::None;
        let good = run_all(&good_server());
        assert_eq!(
            verdict_line(m, &good, Lang::De, Kind::Server).trim(),
            "✓ Bereit zum Verbinden"
        );
        assert_eq!(
            verdict_line(m, &good, Lang::En, Kind::Server).trim(),
            "✓ Ready to connect"
        );
        let soft = run_all(&servers()[2]);
        assert_eq!(
            verdict_line(m, &soft, Lang::De, Kind::Server).trim(),
            "✓ Bereit zum Verbinden · 4 zum Ansehen"
        );
        assert_eq!(
            verdict_line(m, &soft, Lang::En, Kind::Server).trim(),
            "✓ Ready to connect · 4 to look at"
        );
        let failing = run_all(&servers()[1]);
        assert_eq!(
            verdict_line(m, &failing, Lang::De, Kind::Server).trim(),
            "✗ Nicht bereit · 4 Prüfungen fehlgeschlagen"
        );
        assert_eq!(
            verdict_line(m, &failing, Lang::En, Kind::Server).trim(),
            "✗ Not ready · 4 checks failed"
        );
        let mut one = good_server();
        one.files.remove("/run/systemd/system");
        let one = run_all(&one);
        assert_eq!(
            verdict_line(m, &one, Lang::De, Kind::Server).trim(),
            "✗ Nicht bereit · 1 Prüfung fehlgeschlagen"
        );
        assert_eq!(
            verdict_line(m, &one, Lang::En, Kind::Server).trim(),
            "✗ Not ready · 1 check failed"
        );
    }

    #[test]
    fn the_json_is_the_same_whatever_the_screen_says() {
        // the English `detail` stays what it was; the German words are other fields that the JSON does not carry
        for s in servers() {
            let checks = run_all(&s);
            let j = to_json("h", &checks);
            assert!(
                !j.contains("Prüf") && !j.contains("läuft") && !j.contains("frei"),
                "{j}"
            );
            for c in &checks {
                assert!(j.contains(&json_escape(&c.detail)));
                assert_ne!(c.detail_de, "", "{}", c.id);
            }
        }
    }

    #[test]
    fn a_connection_error_is_said_in_german_or_left_out_never_half_english() {
        assert!(with_dns_hint_de("name not resolved").starts_with("Name nicht gefunden"));
        assert_eq!(with_dns_hint_de("timed out"), "keine Antwort in der Zeit");
        assert_eq!(with_dns_hint_de("some other kind"), "fehlgeschlagen");
    }
    /// A server that only differs in the way the network fails.
    struct Net {
        account: Option<&'static str>,
        relay: Option<&'static str>,
        proxy: bool,
    }

    impl Probe for Net {
        fn read(&self, _: &str) -> Option<String> {
            None
        }
        fn exists(&self, _: &str) -> bool {
            false
        }
        fn run(&self, _: &str, _: &[&str]) -> Option<String> {
            None
        }
        fn connect(&self, host: &str, _: u16) -> std::result::Result<Duration, String> {
            let err = if host == OUTBOUND_HOST {
                self.account
            } else {
                self.relay
            };
            err.map_or(Ok(Duration::from_millis(7)), |e| Err(e.to_owned()))
        }
        fn env(&self, name: &str) -> Option<String> {
            (self.proxy && name == "https_proxy").then(|| "http://p:1".to_owned())
        }
    }

    /// A machine that records where the outbound check connects.
    struct Recorder {
        env: HashMap<&'static str, &'static str>,
        asked: Mutex<Vec<(String, u16)>>,
    }

    impl Probe for Recorder {
        fn read(&self, _: &str) -> Option<String> {
            None
        }
        fn exists(&self, _: &str) -> bool {
            false
        }
        fn run(&self, _: &str, _: &[&str]) -> Option<String> {
            None
        }
        fn connect(&self, host: &str, port: u16) -> std::result::Result<Duration, String> {
            self.asked.lock().unwrap().push((host.to_owned(), port));
            Ok(Duration::from_millis(1))
        }
        fn env(&self, name: &str) -> Option<String> {
            self.env.get(name).map(|s| (*s).to_owned())
        }
    }

    #[test]
    fn the_outbound_check_goes_where_the_address_variables_say() {
        let ask = |env: &[(&'static str, &'static str)]| {
            let r = Recorder {
                env: env.iter().copied().collect(),
                asked: Mutex::new(Vec::new()),
            };
            let f = outbound(&r);
            let asked = r.asked.lock().unwrap().clone();
            (f, asked)
        };
        // not set: the live hosts, as before
        let (f, asked) = ask(&[]);
        assert_eq!(f.0, Level::Ok);
        assert_eq!(
            asked,
            [
                ("account.stonewavetech.com".to_owned(), 443),
                ("relay.stonewavetech.com".to_owned(), 443)
            ]
        );
        // set (the way the test helper sets them): host and port of those addresses, nothing live
        let (f, asked) = ask(&[
            ("STONEWAVE_ACCOUNT_URL", "http://127.0.0.1:9"),
            ("STONEWAVE_RELAY_URL", "http://127.0.0.1:19/some/path"),
        ]);
        assert_eq!(f.0, Level::Ok);
        assert_eq!(
            asked,
            [("127.0.0.1".to_owned(), 9), ("127.0.0.1".to_owned(), 19)]
        );
        assert!(f.1.contains("(port 19)"), "{}", f.1);
        // only the account redirected
        let (_, asked) = ask(&[("STONEWAVE_ACCOUNT_URL", "https://account.example.test:8443")]);
        assert_eq!(asked[0], ("account.example.test".to_owned(), 8443));
        // an address without a host is ignored
        let (_, asked) = ask(&[("STONEWAVE_ACCOUNT_URL", "https://")]);
        assert_eq!(asked[0], ("account.stonewavetech.com".to_owned(), 443));
        // the same for a PC (account only while it is not connected, plus the relay when named)
        let r = Recorder {
            env: HashMap::from([("STONEWAVE_ACCOUNT_URL", "http://127.0.0.1:9")]),
            asked: Mutex::new(Vec::new()),
        };
        let _ = crate::pc_doctor::PC_CHECKS[3].3(&r);
        assert_eq!(*r.asked.lock().unwrap(), [("127.0.0.1".to_owned(), 9)]);
    }

    #[test]
    fn a_failed_outbound_check_names_the_address_it_tried() {
        struct Refuse;
        impl Probe for Refuse {
            fn read(&self, _: &str) -> Option<String> {
                None
            }
            fn exists(&self, _: &str) -> bool {
                false
            }
            fn run(&self, _: &str, _: &[&str]) -> Option<String> {
                None
            }
            fn connect(&self, _: &str, _: u16) -> std::result::Result<Duration, String> {
                Err("connection refused".into())
            }
            fn env(&self, name: &str) -> Option<String> {
                (name == "STONEWAVE_ACCOUNT_URL").then(|| "http://127.0.0.1:9".to_owned())
            }
        }
        let f = outbound(&Refuse);
        assert_eq!(f.0, Level::Fail);
        assert!(f.1.starts_with("127.0.0.1:9 not reachable"), "{}", f.1);
        // the German line for `status` still knows it
        assert!(
            detail_de("outbound", &f.1)
                .is_some_and(|d| d.starts_with("127.0.0.1:9 nicht erreichbar"))
        );
    }

    /// The guard of `stonewave status`: it says the daemon's sentences in German by this table, so every sentence a check can report (every
    /// warn and fail of every made-up server, every way the network can fail) must map to exactly the German `run_all` says.
    #[test]
    fn status_knows_every_sentence_of_every_check() {
        let mut probes: Vec<Box<dyn Probe>> = servers()
            .into_iter()
            .map(|s| Box::new(s) as Box<dyn Probe>)
            .collect();
        for why in [
            "name not resolved",
            "name lookup timed out",
            "timed out",
            "connection refused",
            "network unreachable",
            "host unreachable",
            "connection reset",
            "permission denied",
            "no address",
            "something the system said",
        ] {
            probes.push(Box::new(Net {
                account: None,
                relay: Some(why),
                proxy: false,
            }));
            probes.push(Box::new(Net {
                account: Some(why),
                relay: Some(why),
                proxy: false,
            }));
            probes.push(Box::new(Net {
                account: Some(why),
                relay: Some(why),
                proxy: true,
            }));
        }
        let mut seen = 0;
        for p in &probes {
            // `status` shows what is not fine; a plain `ok` sentence (the name of the system, the architecture) is never mapped
            for c in run_all(p.as_ref())
                .into_iter()
                .filter(|c| matches!(c.level, Level::Warn | Level::Fail | Level::Info))
            {
                let said = detail_de(c.id, &c.detail);
                assert_eq!(
                    said.as_deref(),
                    Some(c.detail_de.as_str()),
                    "{}: {}",
                    c.id,
                    c.detail
                );
                seen += 1;
            }
        }
        assert!(seen > 100, "{seen}");
        // a sentence from the future is not guessed at
        assert_eq!(detail_de("disk", "only 2 GB left"), None);
        assert_eq!(detail_de("nothing", "running"), None);
    }

    #[test]
    fn the_german_screens_say_no_relay_and_no_bare_line() {
        for p in servers() {
            for c in run_all(&p) {
                assert!(!c.detail_de.contains("Relay"), "{}", c.detail_de);
            }
        }
        let net = Net {
            account: None,
            relay: Some("timed out"),
            proxy: false,
        };
        let out = run_all(&net);
        let t = out.iter().find(|c| c.id == "outbound").unwrap();
        assert!(t.detail_de.contains("Leitung zu Wave"), "{}", t.detail_de);
        assert!(
            t.detail.contains("relay"),
            "the English words stay: {}",
            t.detail
        );
    }
}
