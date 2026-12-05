//! The background part of a Windows PC ("PC mode"): what `connect` sets up and what the daemon keeps there.
//!
//! The daemon of a PC is one process of the signed-in user. A scheduled task starts it at logon, without administrator rights and
//! without elevation; a small PowerShell wrapper (the same idea as the wake service of the agents, `agent/winproc.rs`) starts
//! `stonewave daemon`, waits 20 seconds after it ended and starts it again. The wrapper keeps a record of its own process id and of the
//! daemon's (id and start time, no secret), so that `revoke` can end exactly those two and nothing else.
//!
//! What lives where (all under `%LOCALAPPDATA%\stonewave\`, never `%APPDATA%`, which roams to other machines):
//!
//! | file | what |
//! |---|---|
//! | `server\server.key`, `server\server.json` | the key and the identity (written by `connect`) |
//! | `server\tunnel.json`, `server\health.json` | the state of the line and the last health report (written by the daemon) |
//! | `server\revoked` | the marker: Wave cut this PC off; nothing starts again until `connect` is run anew |
//! | `server\stonewave-pc.ps1`, `.task.xml`, `.pids.json` | the wrapper, the task definition, the record of the process ids |
//! | `logs\stonewaved.log` (and `.old`) | the log of the daemon; about 1 MB, then it is moved to `.old` once |
//!
//! Both folders are private to the current user (`icacls`, see `agent/key.rs`). The log never holds keys, tokens or signed headers.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::agent::exec::Exec;
use crate::agent::key::{Acl, atomic_write, check_text, ensure_private_dir, plain_path, scrub};
use crate::agent::state::ServiceRec;
use crate::agent::station::{run_ok, schtasks_create_args, utf16le_with_bom, windows_task_xml};
use crate::agent::winproc::{self, ps_quote};
use crate::lang::Lang;

/// The name of the scheduled task. Only this task is ever created, started, stopped or deleted by the PC part.
pub const TASK_NAME: &str = "Stonewave-PC";
/// The marker: Wave cut this PC off (the daemon ended with 78, revoked twice).
pub const REVOKED_FILE: &str = "revoked";
pub const HEALTH_FILE: &str = "health.json";
pub const TUNNEL_FILE: &str = "tunnel.json";
pub const SCRIPT_FILE: &str = "stonewave-pc.ps1";
pub const TASK_XML_FILE: &str = "stonewave-pc.task.xml";
pub const LOG_FILE: &str = "stonewaved.log";
/// The log is moved to `.old` once it is this big.
pub const LOG_MAX: u64 = 1024 * 1024;
/// The wrapper waits this long after the daemon ended (not after 78) before it starts it again.
pub const RESTART_WAIT_S: u32 = 20;
/// `connect` waits this long for the line to Wave to come up before it says "still connecting".
pub const WAIT_ONLINE: Duration = Duration::from_secs(15);

// ------------------------------------------------------------------ where things are

/// The two folders of a PC: the private server folder (key, identity, state) and the private log folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    pub server: PathBuf,
    pub logs: PathBuf,
}

impl Layout {
    /// Under a `%LOCALAPPDATA%`: `<local>\stonewave\server` (the same folder as [`crate::relay::Paths::pc_in`]) and `<local>\stonewave\logs`.
    pub fn in_local(local: &Path) -> Layout {
        Layout {
            server: crate::relay::Paths::pc_in(local).dir,
            logs: local.join("stonewave").join("logs"),
        }
    }

    /// For the current user; `None` when `LOCALAPPDATA` is not set to an absolute path.
    pub fn current() -> Option<Layout> {
        let local = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
        local.is_absolute().then(|| Layout::in_local(&local))
    }

    pub fn paths(&self) -> crate::relay::Paths {
        crate::relay::Paths {
            dir: self.server.clone(),
        }
    }
    pub fn health(&self) -> PathBuf {
        self.server.join(HEALTH_FILE)
    }
    pub fn tunnel(&self) -> PathBuf {
        self.server.join(TUNNEL_FILE)
    }
    pub fn revoked(&self) -> PathBuf {
        self.server.join(REVOKED_FILE)
    }
    pub fn script(&self) -> PathBuf {
        self.server.join(SCRIPT_FILE)
    }
    pub fn task_xml(&self) -> PathBuf {
        self.server.join(TASK_XML_FILE)
    }
    /// The record of the process ids, next to the wrapper (`winproc::pid_file_of`).
    pub fn pids(&self) -> PathBuf {
        PathBuf::from(winproc::pid_file_of(&self.script().to_string_lossy()))
    }
    pub fn log(&self) -> PathBuf {
        self.logs.join(LOG_FILE)
    }
}

// ------------------------------------------------------------------ the marker

/// Whether Wave cut this PC off (the marker is there). Nothing starts again while it is.
pub fn is_revoked(layout: &Layout) -> bool {
    layout.revoked().exists()
}

/// Writes the marker. Only the daemon does this, when it ends with 78; `connect` removes it when the PC is connected anew.
pub fn mark_revoked(layout: &Layout, now: u64) -> io::Result<()> {
    fs::create_dir_all(&layout.server)?;
    fs::write(
        layout.revoked(),
        format!(
            "Wave cut this PC off at {now} (unix time). Run `stonewave connect` to connect it again.\n"
        ),
    )
}

/// What the marker says when the user cut this PC off with `stonewave revoke` (not Wave): `connect` then reuses the key.
pub const LOCAL_MARKER_PREFIX: &str = "Stopped by you";

/// Writes the marker of a revoke by the user. It is the same file as Wave's marker (the wrapper stops on either), but it says who
/// did it, so that `status` can say "von dir getrennt" and `connect` knows the key is still good.
pub fn mark_stopped_by_user(layout: &Layout, now: u64) -> io::Result<()> {
    fs::create_dir_all(&layout.server)?;
    fs::write(
        layout.revoked(),
        format!(
            "{LOCAL_MARKER_PREFIX} (stonewave revoke) at {now} (unix time). Run `stonewave connect` to connect it again.
"
        ),
    )
}

/// Whether the marker is there and was written by `revoke` of the user (not by the daemon after Wave cut the PC off).
pub fn is_stopped_by_user(layout: &Layout) -> bool {
    fs::read_to_string(layout.revoked()).is_ok_and(|t| t.starts_with(LOCAL_MARKER_PREFIX))
}

/// Whether Wave cut the PC in the server folder `server` off: its marker is there (and is not the user's own), or `tunnel.json` says
/// `revoked` (the daemon got 78 but could not write the marker). The key is dead then: `connect` must enrol anew.
pub fn wave_cut_off_in(server: &Path) -> bool {
    let marker = server.join(REVOKED_FILE);
    if marker.exists()
        && !fs::read_to_string(&marker).is_ok_and(|t| t.starts_with(LOCAL_MARKER_PREFIX))
    {
        return true;
    }
    fs::read_to_string(server.join(TUNNEL_FILE))
        .ok()
        .and_then(|t| TunnelNote::parse(&t))
        .is_some_and(|n| n.state == "revoked")
}

/// [`wave_cut_off_in`] for the folders of a PC.
pub fn wave_cut_off(layout: &Layout) -> bool {
    wave_cut_off_in(&layout.server)
}

/// The reason the state file carries after `stonewave revoke`.
pub const REASON_REVOKED_LOCAL: &str = "revoked_local";

/// Writes `tunnel.json` as `revoke` leaves it: the line is stopped, by the user. Written whole and atomically (the daemon is ended
/// before this is called, so nobody writes it at the same time).
pub fn write_stopped_by_user(layout: &Layout, now: u64) -> io::Result<()> {
    fs::create_dir_all(&layout.server)?;
    let v = serde_json::json!({
        "state": STATE_STOPPED,
        "reason": REASON_REVOKED_LOCAL,
        "detail": "stopped by you with `stonewave revoke`",
        "ts": now,
    });
    atomic_write(
        &layout.tunnel(),
        (v.to_string()
            + "
")
        .as_bytes(),
        0o600,
    )
}

/// Writes `tunnel.json` as a fresh start: the line is "connecting", as the daemon says it before it has a line. A new enrolment does this so
/// that a state of the old key (`revoked`) cannot survive when the daemon never starts. Written whole and atomically.
pub fn write_connecting(layout: &Layout, now: u64) -> io::Result<()> {
    fs::create_dir_all(&layout.server)?;
    let v = serde_json::json!({ "state": "connecting", "detail": "", "ts": now });
    atomic_write(&layout.tunnel(), (v.to_string() + "\n").as_bytes(), 0o600)
}

/// Removes the marker (a new `connect` makes a new key, so the old cut-off does not apply any more).
pub fn clear_revoked(layout: &Layout) -> io::Result<()> {
    match fs::remove_file(layout.revoked()) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

// ------------------------------------------------------------------ the log

/// The log file of the daemon. When it passes [`LOG_MAX`] it is moved to `<name>.old` (one older file, the previous `.old` is replaced)
/// and a new one is started. The file is created for the owner only; the folder it is in is private as well.
pub struct PcLog {
    path: PathBuf,
    old: PathBuf,
    max: u64,
    file: Option<fs::File>,
    size: u64,
}

impl PcLog {
    pub fn open(path: &Path, max: u64) -> io::Result<PcLog> {
        let mut old = path.as_os_str().to_owned();
        old.push(".old");
        let mut log = PcLog {
            path: path.to_path_buf(),
            old: PathBuf::from(old),
            max,
            file: None,
            size: 0,
        };
        log.reopen()?;
        if log.size > log.max {
            log.rotate()?;
        }
        Ok(log)
    }

    fn reopen(&mut self) -> io::Result<()> {
        let mut o = fs::OpenOptions::new();
        o.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        let f = o.open(&self.path)?;
        self.size = f.metadata()?.len();
        self.file = Some(f);
        Ok(())
    }

    fn rotate(&mut self) -> io::Result<()> {
        // the file must be closed before it can be moved on Windows
        self.file = None;
        let _ = fs::remove_file(&self.old);
        fs::rename(&self.path, &self.old)?;
        self.reopen()
    }

    /// Appends one line (a newline is added).
    pub fn write_line(&mut self, line: &str) -> io::Result<()> {
        let bytes = line.len() as u64 + 1;
        if self.size > 0 && self.size + bytes > self.max {
            self.rotate()?;
        }
        if self.file.is_none() {
            self.reopen()?;
        }
        let f = self.file.as_mut().expect("opened above");
        f.write_all(line.as_bytes())?;
        f.write_all(b"\n")?;
        self.size += bytes;
        Ok(())
    }
}

// ------------------------------------------------------------------ the words about a refused line

/// What is said when Wave answers the stream with 403 `relay_not_enabled`: the company has no server connections switched on. One calm
/// sentence, no code. The PC stays enrolled and keeps asking.
pub fn relay_not_enabled_line(lang: Lang) -> &'static str {
    lang.pick(
        "Deine Firma hat Server-Verbindungen bei Wave noch nicht eingeschaltet. Der PC bleibt eingetragen und versucht es weiter; frag bitte bei Stonewave nach.",
        "Your company does not have server connections switched on at Wave yet. The PC stays enrolled and keeps trying; please ask Stonewave.",
    )
}

/// The state the daemon writes when it stopped for a reason of this PC (not because Wave cut it off): no marker, but the wrapper ends.
pub const STATE_STOPPED: &str = "stopped";

/// The state of the line as the daemon wrote it into `tunnel.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TunnelNote {
    pub state: String,
    pub detail: String,
    pub ts: u64,
    /// Why the line is stopped, when the writer said so (`revoked_local`); empty otherwise.
    pub reason: String,
}

impl TunnelNote {
    pub fn parse(text: &str) -> Option<TunnelNote> {
        let v: Value = serde_json::from_str(text).ok()?;
        Some(TunnelNote {
            state: v.get("state")?.as_str()?.to_owned(),
            detail: v
                .get("detail")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            ts: v.get("ts").and_then(Value::as_u64).unwrap_or(0),
            reason: v
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
        })
    }

    /// The user ended the line with `stonewave revoke`.
    pub fn is_stopped_by_user(&self) -> bool {
        self.is_stopped() && self.reason == REASON_REVOKED_LOCAL
    }

    /// The daemon ended for good because of the settings of this PC (an unusable relay address); `connect` sets it up again.
    pub fn is_stopped(&self) -> bool {
        self.state == STATE_STOPPED
    }

    /// Wave refused the stream because the company has no relay switched on.
    pub fn is_not_enabled(&self) -> bool {
        self.detail.contains(crate::flow::RELAY_NOT_ENABLED)
    }
}

/// How the line to Wave looks after the task was started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Line {
    Up,
    NotYet,
    NotEnabled,
}

/// What a state written at or after `since` says. An older state belongs to an earlier run of the daemon.
pub fn line_of(note: Option<&TunnelNote>, since: u64) -> Line {
    match note {
        Some(n) if n.ts >= since && n.state == "connected" => Line::Up,
        Some(n) if n.ts >= since && n.is_not_enabled() => Line::NotEnabled,
        _ => Line::NotYet,
    }
}

// ------------------------------------------------------------------ the wrapper and the task

/// What the wrapper script needs: absolute paths, as text.
pub struct Unit<'a> {
    pub exe: &'a str,
    pub revoked: &'a str,
    pub log: &'a str,
    pub pid_file: &'a str,
}

/// The wrapper: starts `stonewave daemon` with a hidden window and keeps the record of the process ids (the same record format as the
/// wake service, see `winproc::parse_pid_file`). Ends for good when the daemon exits with 78, when it exits with 0 after the marker was
/// written, and whenever the marker is there. Otherwise it waits 20 seconds and starts the daemon again. It kills nothing.
pub fn wrapper_script(u: &Unit<'_>) -> String {
    let lines = [
        "# Background part of this PC, made by stonewave. Runs at logon of this user; the daemon writes its own log.".to_owned(),
        "$ErrorActionPreference = 'Stop'".to_owned(),
        "$ProgressPreference = 'SilentlyContinue'".to_owned(),
        format!("$exe = {}", ps_quote(u.exe)),
        format!("$revoked = {}", ps_quote(u.revoked)),
        format!("$log = {}", ps_quote(u.log)),
        format!("$pidFile = {}", ps_quote(u.pid_file)),
        String::new(),
        "# who is running: this wrapper, and the daemon it started (ids and start times, no secrets)".to_owned(),
        "# (a failing write of the ledger never ends the wrapper: the daemon matters more than its bookkeeping)".to_owned(),
        "function Save-State($child) {".to_owned(),
        "  try {".to_owned(),
        "    $me = Get-Process -Id $PID".to_owned(),
        "    $o = [ordered]@{ version = 1; wrapper = [ordered]@{ pid = $PID; start = $me.StartTime.ToFileTimeUtc(); image = $me.ProcessName }; child = $child }".to_owned(),
        "    $tmp = $pidFile + '.tmp'".to_owned(),
        "    [IO.File]::WriteAllText($tmp, ($o | ConvertTo-Json -Compress -Depth 4))".to_owned(),
        "    Move-Item -Force -LiteralPath $tmp -Destination $pidFile".to_owned(),
        "  } catch { }".to_owned(),
        "}".to_owned(),
        String::new(),
        "Save-State $null".to_owned(),
        "while ($true) {".to_owned(),
        "  # Wave cut this PC off: nothing starts again (`stonewave connect` clears the marker)".to_owned(),
        "  if (Test-Path -LiteralPath $revoked) { break }".to_owned(),
        "  $code = $null".to_owned(),
        "  try {".to_owned(),
        "    $psi = New-Object System.Diagnostics.ProcessStartInfo".to_owned(),
        "    $psi.FileName = $exe".to_owned(),
        "    $psi.Arguments = 'daemon'".to_owned(),
        "    $psi.UseShellExecute = $false".to_owned(),
        "    $psi.CreateNoWindow = $true".to_owned(),
        "    $p = [System.Diagnostics.Process]::Start($psi)".to_owned(),
        "    Save-State ([ordered]@{ pid = $p.Id; start = $p.StartTime.ToFileTimeUtc(); image = $p.ProcessName })".to_owned(),
        "    $p.WaitForExit()".to_owned(),
        "    $code = $p.ExitCode".to_owned(),
        "  } catch {".to_owned(),
        "    try { [IO.File]::AppendAllText($log, (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ') + ' stonewaved: the background task cannot start the program: ' + $_.Exception.Message + [Environment]::NewLine) } catch { }".to_owned(),
        "  } finally {".to_owned(),
        "    Save-State $null".to_owned(),
        "  }".to_owned(),
        format!("  if ($code -eq {}) {{ break }}", crate::tunnel::EXIT_REVOKED),
        "  if ($code -eq 0 -and (Test-Path -LiteralPath $revoked)) { break }".to_owned(),
        format!("  Start-Sleep -Seconds {RESTART_WAIT_S}"),
        "}".to_owned(),
    ];
    let mut s = lines.join("\r\n");
    s.push_str("\r\n");
    s
}

/// The program name `Get-Process` shows for the daemon: the name of the installed file without `.exe`.
pub fn child_image(exe: &Path) -> String {
    exe.file_stem().map_or_else(
        || "stonewave".to_owned(),
        |s| s.to_string_lossy().into_owned(),
    )
}

/// What the task is made of: where the program is, where the files go, whose task it is.
pub struct Request<'a> {
    /// The absolute path of the installed `stonewave.exe` (`current_exe`).
    pub exe: &'a Path,
    pub layout: &'a Layout,
    /// `DOMAIN\user` of the signed-in user: the task runs as this user, at this user's logon.
    pub user: &'a str,
    /// The task name ([`TASK_NAME`]; a test of the real `schtasks` may use a name of its own).
    pub task: &'a str,
    pub exec: &'a dyn Exec,
    pub lang: Lang,
}

/// Writes the wrapper and the task definition, ends a daemon that runs from an earlier `connect` (by the ids it recorded, after checking
/// them), creates the task for this user and starts it. Returns what is worth telling (a stale process id that was left alone), or why
/// it did not work. The key stays, whatever happens.
pub fn install(r: &Request<'_>, acl: &Acl<'_>) -> Result<Vec<String>, String> {
    let lang = r.lang;
    if !r.exe.is_absolute() {
        return Err(lang
            .pick(
                "Der Pfad des Programms ist nicht absolut",
                "the path of the program is not absolute",
            )
            .to_owned());
    }
    if r.user.is_empty() {
        return Err(lang
            .pick(
                "Unter welchem Windows-Konto die Aufgabe laufen soll, ist nicht bekannt",
                "cannot tell which Windows account to run the task as",
            )
            .into());
    }
    check_text("account name", r.user, lang)?;
    let l = r.layout;
    let (script, task_xml, pids, revoked, log) =
        (l.script(), l.task_xml(), l.pids(), l.revoked(), l.log());
    for p in [r.exe, &script, &task_xml, &pids, &revoked, &log] {
        plain_path(p, lang)?;
    }
    let io_problem = |what: &str, e: &io::Error| {
        lang.pick(
            format!("{what} lässt sich nicht anlegen: {}", scrub(&e.to_string())),
            format!("cannot make {what}: {}", scrub(&e.to_string())),
        )
    };
    ensure_private_dir(&l.server, acl).map_err(|e| io_problem("der Ordner des PCs", &e))?;
    ensure_private_dir(&l.logs, acl).map_err(|e| io_problem("der Log-Ordner", &e))?;
    let text = |p: &Path| p.to_string_lossy().into_owned();
    let wrapper = wrapper_script(&Unit {
        exe: &text(r.exe),
        revoked: &text(&revoked),
        log: &text(&log),
        pid_file: &text(&pids),
    });
    let write = |path: &Path, bytes: &[u8]| {
        atomic_write(path, bytes, 0o600).map_err(|e| {
            lang.pick(
                format!(
                    "{} lässt sich nicht schreiben: {}",
                    path.display(),
                    scrub(&e.to_string())
                ),
                format!("cannot write {}: {}", path.display(), scrub(&e.to_string())),
            )
        })
    };
    write(&script, &winproc::script_bytes(&wrapper))?;
    write(
        &task_xml,
        &utf16le_with_bom(&windows_task_xml(r.user, &text(&script))),
    )?;
    // a daemon that runs from an earlier connect is ended first: the ids it recorded, each checked (start time and program name)
    let rec = ServiceRec {
        kind: "schtasks".into(),
        name: r.task.to_owned(),
        files: vec![text(&script), text(&task_xml)],
    };
    let stopped = winproc::stop_as(&rec, r.exec, lang, &child_image(r.exe));
    if let Some(p) = stopped.problems.into_iter().next() {
        return Err(p);
    }
    let create = r
        .exec
        .run("schtasks", &schtasks_create_args(r.task, &text(&task_xml)))
        .map_err(|e| {
            lang.pick(
                format!(
                    "schtasks lässt sich nicht starten: {}",
                    scrub(&e.to_string())
                ),
                format!("cannot run schtasks: {}", scrub(&e.to_string())),
            )
        })?;
    if !create.ok {
        return Err(lang.pick(
            format!(
                "`schtasks /Create` ist fehlgeschlagen: {}",
                scrub(&create.problem())
            ),
            format!("`schtasks /Create` failed: {}", scrub(&create.problem())),
        ));
    }
    run_ok(r.exec, "schtasks", &["/Run", "/TN", r.task], lang)?;
    Ok(stopped.notes)
}

// ------------------------------------------------------------------ what `connect` uses

/// What `connect` does about the background part of a PC. The real one (below) uses the scheduled tasks of Windows; a test puts a made-up
/// one in its place.
pub trait Background {
    /// Sets the task up and starts it. `Err` is a calm sentence about what failed; the key stays either way.
    fn install(&self, lang: Lang) -> Result<Vec<String>, String>;
    /// Waits up to a while for the line to Wave to come up, as the daemon says it in `tunnel.json`. `since` is the time before the task was
    /// started (an older state belongs to an earlier run).
    fn wait_online(&self, since: u64) -> Line;
    /// The marker is removed (a new `connect` made a new key).
    fn clear_revoked(&self) -> io::Result<()>;
    /// A new enrolment starts the line afresh: `tunnel.json` says "connecting", whatever the old key left in it. (A PC that is only
    /// connected again keeps its state: the daemon writes the next one.)
    fn reset_line(&self, _now: u64) -> io::Result<()> {
        Ok(())
    }
    /// One line of the audit log of this PC. A log that cannot be written never stops a connect.
    fn audit(&self, _event: &str, _result: crate::pc_audit::Verdict, _detail: &str) {}
}

/// The real background part: the scheduled task of this user.
pub struct RealBackground<'a> {
    pub layout: Layout,
    pub exe: PathBuf,
    pub user: String,
    pub exec: &'a dyn Exec,
    pub wait: Duration,
}

impl Background for RealBackground<'_> {
    fn install(&self, lang: Lang) -> Result<Vec<String>, String> {
        install(
            &Request {
                exe: &self.exe,
                layout: &self.layout,
                user: &self.user,
                task: TASK_NAME,
                exec: self.exec,
                lang,
            },
            &Acl {
                exec: self.exec,
                user: &self.user,
            },
        )
    }

    fn wait_online(&self, since: u64) -> Line {
        let end = Instant::now() + self.wait;
        loop {
            let note = fs::read_to_string(self.layout.tunnel())
                .ok()
                .and_then(|t| TunnelNote::parse(&t));
            match line_of(note.as_ref(), since) {
                Line::NotYet if Instant::now() < end => {
                    std::thread::sleep(Duration::from_millis(300));
                }
                other => return other,
            }
        }
    }

    fn clear_revoked(&self) -> io::Result<()> {
        clear_revoked(&self.layout)
    }

    fn reset_line(&self, now: u64) -> io::Result<()> {
        write_connecting(&self.layout, now)
    }

    fn audit(&self, event: &str, result: crate::pc_audit::Verdict, detail: &str) {
        let _ = crate::pc_audit::Audit::new(&self.layout).append(
            crate::daemon::now_secs(),
            event,
            result,
            detail,
        );
    }
}

// ------------------------------------------------------------------ tests

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::exec::fake::{Fake, failed};
    use crate::agent::key::testdir::TempDir;

    fn layout(dir: &TempDir) -> Layout {
        Layout::in_local(dir.path())
    }

    #[test]
    fn the_marker_of_the_user_and_the_marker_of_wave_are_told_apart() {
        let dir = TempDir::new("marker-kinds");
        let l = layout(&dir);
        assert!(!is_stopped_by_user(&l));
        mark_revoked(&l, 1).unwrap();
        assert!(is_revoked(&l) && !is_stopped_by_user(&l));
        mark_stopped_by_user(&l, 2).unwrap();
        assert!(is_revoked(&l) && is_stopped_by_user(&l));
        clear_revoked(&l).unwrap();
        assert!(!is_revoked(&l));
        write_stopped_by_user(&l, 3).unwrap();
        let note = TunnelNote::parse(&fs::read_to_string(l.tunnel()).unwrap()).unwrap();
        assert!(note.is_stopped() && note.is_stopped_by_user());
        assert_eq!(note.ts, 3);
        // the daemon's own "stopped" (unusable address) is not the user's
        let other = TunnelNote::parse(r#"{"state":"stopped","detail":"x","ts":1}"#).unwrap();
        assert!(other.is_stopped() && !other.is_stopped_by_user());
    }

    #[test]
    fn the_real_background_part_writes_audit_lines_of_connect() {
        let dir = TempDir::new("bg-audit");
        let bg = RealBackground {
            layout: layout(&dir),
            exe: PathBuf::from("C:\\x\\stonewave.exe"),
            user: "ada".into(),
            exec: &Fake::new(&[]),
            wait: Duration::ZERO,
        };
        bg.audit("connect.start", crate::pc_audit::Verdict::Ok, "");
        bg.audit(
            "connect.line",
            crate::pc_audit::Verdict::Attention,
            "not up yet",
        );
        let text = fs::read_to_string(layout(&dir).logs.join("audit.jsonl")).unwrap();
        assert_eq!(text.lines().count(), 2, "{text}");
        assert!(text.contains("connect.line") && text.contains("not up yet"));
    }

    #[test]
    fn the_folders_are_under_local_app_data_and_nowhere_else() {
        let l = Layout::in_local(Path::new("C:\\Users\\ada\\AppData\\Local"));
        assert!(l.server.ends_with(Path::new("stonewave").join("server")));
        assert!(l.logs.ends_with(Path::new("stonewave").join("logs")));
        assert!(l.log().ends_with(LOG_FILE));
        assert_eq!(l.paths().dir, l.server);
        assert!(
            l.pids()
                .to_string_lossy()
                .ends_with("stonewave-pc.pids.json")
        );
        assert!(!l.server.to_string_lossy().contains("Roaming"));
    }

    fn unit_text() -> String {
        wrapper_script(&Unit {
            exe: "C:\\Users\\it's me\\bin\\stonewave.exe",
            revoked: "C:\\L\\server\\revoked",
            log: "C:\\L\\logs\\stonewaved.log",
            pid_file: "C:\\L\\server\\stonewave-pc.pids.json",
        })
    }

    #[test]
    fn the_wrapper_restarts_after_20_seconds_and_stops_for_good_when_it_should() {
        let s = unit_text();
        assert!(s.contains("$exe = 'C:\\Users\\it''s me\\bin\\stonewave.exe'\r\n"));
        assert!(s.contains("$revoked = 'C:\\L\\server\\revoked'\r\n"));
        assert!(s.contains("$psi.Arguments = 'daemon'"));
        assert!(s.contains("CreateNoWindow = $true"));
        assert!(s.contains("Start-Sleep -Seconds 20"), "the restart loop");
        // the three ways out of the loop
        assert!(s.contains("if (Test-Path -LiteralPath $revoked) { break }"));
        assert!(s.contains("if ($code -eq 78) { break }"));
        assert!(s.contains("if ($code -eq 0 -and (Test-Path -LiteralPath $revoked)) { break }"));
        // the check at the top comes before the daemon is started, the sleep comes after the exits
        let at = |t: &str| s.find(t).unwrap_or_else(|| panic!("{t}"));
        assert!(at("Test-Path -LiteralPath $revoked) { break }") < at("Process]::Start"));
        assert!(at("-eq 78") < at("Start-Sleep"));
        // the record of the ids is the one the wake service writes
        assert!(s.contains("$pidFile = 'C:\\L\\server\\stonewave-pc.pids.json'"));
        assert!(s.contains("version = 1; wrapper = ") && s.contains("child = $child"));
        assert!(!s.replace("\r\n", "").contains('\n'), "only CRLF line ends");
        // it holds no secret and kills nothing
        for bad in [
            "Stop-Process",
            "taskkill",
            "Kill(",
            "-Force -Recurse",
            "key",
            "token",
        ] {
            assert!(!s.contains(bad), "{bad}");
        }
    }

    #[test]
    fn the_record_the_wrapper_writes_is_read_by_the_stop_code() {
        // the shape `Save-State` produces, for the daemon `stonewave`
        let text = r#"{"version":1,"wrapper":{"pid":4242,"start":133000000000000000,"image":"powershell"},"child":{"pid":4343,"start":133000000000000001,"image":"stonewave"}}"#;
        let f = winproc::parse_pid_file(text).expect("a record");
        assert_eq!(f.wrapper.pid, 4242);
        assert_eq!(f.child.expect("child").pid, 4343);
    }

    #[test]
    fn the_task_runs_at_logon_without_elevation() {
        let l = Layout::in_local(Path::new("C:\\L"));
        let xml = windows_task_xml("PC\\ada", &l.script().to_string_lossy());
        for must in [
            "<LogonTrigger>",
            "<UserId>PC\\ada</UserId>",
            "<RunLevel>LeastPrivilege</RunLevel>",
            "<LogonType>InteractiveToken</LogonType>",
            "<Command>powershell.exe</Command>",
            "-WindowStyle Hidden",
            "stonewave-pc.ps1",
            "<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>",
        ] {
            assert!(xml.contains(must), "{must}: {xml}");
        }
        assert!(!xml.contains("HighestAvailable"));
        assert!(!xml.contains("SYSTEM"));
    }

    fn request<'a>(
        dir: &'a TempDir,
        l: &'a Layout,
        exec: &'a Fake,
        user: &'a str,
        exe: &'a Path,
    ) -> Request<'a> {
        let _ = dir;
        Request {
            exe,
            layout: l,
            user,
            task: TASK_NAME,
            exec,
            lang: Lang::En,
        }
    }

    fn exe() -> PathBuf {
        let local = std::env::temp_dir();
        local.join("Stonewave Tools").join("stonewave.exe")
    }

    #[test]
    fn install_writes_the_files_creates_the_task_and_starts_it() {
        let dir = TempDir::new("pc-service-install");
        let l = layout(&dir);
        let exec = Fake::new(&[]);
        let acl = Acl {
            exec: &exec,
            user: "PC\\ada",
        };
        let exe = exe();
        let notes = install(&request(&dir, &l, &exec, "PC\\ada", &exe), &acl).unwrap();
        assert!(notes.is_empty());
        // the wrapper holds the absolute path of the installed program, and the task xml is UTF-16 with a byte order mark
        let wrapper = fs::read(l.script()).unwrap();
        assert_eq!(&wrapper[..3], &[0xEF, 0xBB, 0xBF]);
        let wrapper = String::from_utf8_lossy(&wrapper).into_owned();
        assert!(wrapper.contains(&exe.to_string_lossy().into_owned()));
        let xml = fs::read(l.task_xml()).unwrap();
        assert_eq!(&xml[..2], &[0xFF, 0xFE]);
        // the calls: lock the folders, then create, then run: and only under the name of this task
        let lines = exec.lines();
        let schtasks: Vec<&String> = lines.iter().filter(|c| c.starts_with("schtasks")).collect();
        assert_eq!(schtasks.len(), 2, "{lines:?}");
        assert_eq!(
            *schtasks[0],
            format!(
                "schtasks /Create /TN Stonewave-PC /XML {} /F",
                l.task_xml().display()
            )
        );
        assert_eq!(*schtasks[1], "schtasks /Run /TN Stonewave-PC");
        assert!(
            lines
                .iter()
                .all(|c| !c.contains("taskkill") && !c.contains("/IM") && !c.contains("/Delete")),
            "{lines:?}"
        );
        // never as administrator
        assert!(!lines.iter().any(|c| c.contains("runas")));
    }

    #[test]
    fn a_task_that_cannot_be_made_is_an_error_and_the_key_stays() {
        let dir = TempDir::new("pc-service-fail");
        let l = layout(&dir);
        fs::create_dir_all(&l.server).unwrap();
        fs::write(l.paths().seed(), "seed").unwrap();
        let exec = Fake::new(&[]).with(|p, a| {
            (p == "schtasks" && a[0] == "/Create").then(|| failed("Access is denied."))
        });
        let acl = Acl {
            exec: &exec,
            user: "PC\\ada",
        };
        let exe = exe();
        let e = install(&request(&dir, &l, &exec, "PC\\ada", &exe), &acl).unwrap_err();
        assert!(
            e.contains("schtasks /Create") && e.contains("Access is denied"),
            "{e}"
        );
        assert!(l.paths().seed().exists(), "the key is not touched");
        assert!(
            !exec.lines().iter().any(|c| c.starts_with("schtasks /Run")),
            "no start after a failed create"
        );
    }

    #[test]
    fn install_refuses_what_it_cannot_write_safely() {
        let dir = TempDir::new("pc-service-refuse");
        let l = layout(&dir);
        let exec = Fake::new(&[]);
        let acl = Acl {
            exec: &exec,
            user: "PC\\ada",
        };
        let exe = exe();
        // no user
        assert!(install(&request(&dir, &l, &exec, "", &exe), &acl).is_err());
        // a user name with a quote in it
        assert!(install(&request(&dir, &l, &exec, "PC\\a\"da", &exe), &acl).is_err());
        // a path that is not absolute
        let rel = Path::new("stonewave.exe");
        assert!(install(&request(&dir, &l, &exec, "PC\\ada", rel), &acl).is_err());
        assert!(
            exec.lines().iter().all(|c| !c.starts_with("schtasks")),
            "nothing was asked of schtasks"
        );
    }

    #[test]
    fn a_daemon_of_an_earlier_connect_is_ended_by_its_recorded_ids_only() {
        use crate::agent::exec::ProcInfo;
        let dir = TempDir::new("pc-service-restart");
        let l = layout(&dir);
        fs::create_dir_all(&l.server).unwrap();
        fs::write(
            l.pids(),
            r#"{"version":1,"wrapper":{"pid":4242,"start":100,"image":"powershell"},"child":{"pid":4343,"start":200,"image":"stonewave"}}"#,
        )
        .unwrap();
        let exec = Fake::new(&[]);
        exec.procs.borrow_mut().extend([
            (
                4242,
                ProcInfo {
                    start: 100,
                    image: "powershell".into(),
                },
            ),
            (
                4343,
                ProcInfo {
                    start: 200,
                    image: "stonewave".into(),
                },
            ),
            // somebody else's program with a similar name: never touched
            (
                5000,
                ProcInfo {
                    start: 1,
                    image: "stonewave".into(),
                },
            ),
        ]);
        let acl = Acl {
            exec: &exec,
            user: "PC\\ada",
        };
        let exe = exe();
        install(&request(&dir, &l, &exec, "PC\\ada", &exe), &acl).unwrap();
        assert_eq!(
            *exec.ended.borrow(),
            vec![4343, 4242],
            "daemon first, then the wrapper"
        );
        assert!(exec.procs.borrow().iter().any(|(p, _)| *p == 5000));
    }

    #[test]
    fn the_marker_is_written_found_and_cleared() {
        let dir = TempDir::new("pc-service-marker");
        let l = layout(&dir);
        assert!(!is_revoked(&l));
        mark_revoked(&l, 1_700_000_000).unwrap();
        assert!(is_revoked(&l));
        let text = fs::read_to_string(l.revoked()).unwrap();
        assert!(text.contains("stonewave connect"), "{text}");
        clear_revoked(&l).unwrap();
        assert!(!is_revoked(&l));
        // nothing to clear is fine
        clear_revoked(&l).unwrap();
    }

    #[test]
    fn the_log_is_cut_once_at_the_size_and_keeps_one_old_file() {
        let dir = TempDir::new("pc-service-log");
        let path = dir.path().join("stonewaved.log");
        let old = dir.path().join("stonewaved.log.old");
        let mut log = PcLog::open(&path, 200).unwrap();
        for i in 0..40 {
            log.write_line(&format!("line {i:03} xxxxxxxxxx")).unwrap();
        }
        let now = fs::read_to_string(&path).unwrap();
        let before = fs::read_to_string(&old).unwrap();
        assert!(
            now.len() <= 200 && before.len() <= 200,
            "{} {}",
            now.len(),
            before.len()
        );
        assert!(
            now.ends_with("line 039 xxxxxxxxxx\n"),
            "the newest line is in the new file"
        );
        assert!(!before.is_empty());
        // only the two files are there
        let names: Vec<String> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names.len(), 2, "{names:?}");
        // a file that is too big when the daemon starts is moved first
        drop(log);
        fs::write(&path, "x".repeat(500)).unwrap();
        let mut log = PcLog::open(&path, 200).unwrap();
        log.write_line("fresh").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "fresh\n");
        assert_eq!(fs::read_to_string(&old).unwrap().len(), 500);
    }

    #[test]
    fn the_tunnel_state_decides_what_connect_says() {
        let note = |state: &str, detail: &str, ts: u64| {
            TunnelNote::parse(&format!(
                r#"{{"state":"{state}","detail":"{detail}","ts":{ts}}}"#
            ))
        };
        assert_eq!(line_of(note("connected", "", 100).as_ref(), 100), Line::Up);
        // a state of an earlier run does not count
        assert_eq!(
            line_of(note("connected", "", 99).as_ref(), 100),
            Line::NotYet
        );
        assert_eq!(
            line_of(note("connecting", "", 150).as_ref(), 100),
            Line::NotYet
        );
        assert_eq!(
            line_of(
                note("reconnecting", "refused: relay_not_enabled", 150).as_ref(),
                100
            ),
            Line::NotEnabled
        );
        assert_eq!(line_of(None, 0), Line::NotYet);
        assert!(TunnelNote::parse("not json").is_none());
    }

    #[test]
    fn the_calm_sentence_has_no_code_and_both_languages() {
        for lang in [Lang::De, Lang::En] {
            let t = relay_not_enabled_line(lang);
            assert!(
                !t.contains("relay_not_enabled") && !t.contains("403"),
                "{t}"
            );
        }
        assert!(relay_not_enabled_line(Lang::De).starts_with("Deine Firma"));
        assert!(relay_not_enabled_line(Lang::En).starts_with("Your company"));
    }

    #[test]
    fn the_image_name_is_the_file_name_without_exe() {
        assert_eq!(child_image(Path::new("stonewave.exe")), "stonewave");
        assert_eq!(child_image(Path::new("sw-0.6.exe")), "sw-0.6");
    }

    // ---- the wrapper in a real PowerShell (Windows only). It starts a made-up program (a `.cmd` file), never the real daemon, and never
    // makes a scheduled task.

    #[cfg(windows)]
    mod real_powershell {
        use super::*;
        use std::process::{Command, Stdio};

        fn write_wrapper(dir: &TempDir, exe: &Path) -> (Layout, PathBuf) {
            let l = layout(dir);
            fs::create_dir_all(&l.server).unwrap();
            fs::create_dir_all(&l.logs).unwrap();
            let text = |p: &Path| p.to_string_lossy().into_owned();
            let w = wrapper_script(&Unit {
                exe: &text(exe),
                revoked: &text(&l.revoked()),
                log: &text(&l.log()),
                pid_file: &text(&l.pids()),
            });
            fs::write(l.script(), winproc::script_bytes(&w)).unwrap();
            let script = l.script();
            (l, script)
        }

        /// Runs the wrapper as the task would (hidden, no profile) and waits for it; kills only its own child when it takes too long.
        fn run_wrapper(script: &Path, within: Duration) -> Option<i32> {
            let mut child = Command::new("powershell")
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-ExecutionPolicy",
                    "Bypass",
                    "-File",
                ])
                .arg(script)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("powershell starts");
            let end = Instant::now() + within;
            loop {
                if let Some(st) = child.try_wait().unwrap() {
                    return st.code();
                }
                if Instant::now() > end {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }

        /// A program that counts its starts in a file and exits with `first` the first time and with `then` every time after that.
        fn fake_daemon(dir: &TempDir, first: i32, then: i32) -> (PathBuf, PathBuf) {
            let counter = dir.path().join("starts.txt");
            let flag = dir.path().join("started-once.flag");
            let body = format!(
                "@echo off
echo %* >> \"{c}\"
if exist \"{f}\" exit /b {then}
echo x > \"{f}\"
exit /b {first}
",
                c = counter.display(),
                f = flag.display()
            );
            let exe = dir.path().join("fake-stonewave.cmd");
            fs::write(&exe, body).unwrap();
            (exe, counter)
        }

        fn starts(counter: &Path) -> usize {
            fs::read_to_string(counter).map_or(0, |t| t.lines().count())
        }

        #[test]
        fn the_wrapper_is_valid_powershell() {
            let dir = TempDir::new("pc-wrapper-parse");
            let (_, script) = write_wrapper(&dir, Path::new("C:\\x\\stonewave.exe"));
            let out = Command::new("powershell")
                .args(["-NoProfile", "-NonInteractive", "-Command"])
                .arg(format!(
                    "$e = $null; [void][System.Management.Automation.Language.Parser]::ParseFile('{}', [ref]$null, [ref]$e); if ($e.Count -eq 0) {{ 'ok' }} else {{ $e | ForEach-Object {{ $_.Message }} }}",
                    script.display()
                ))
                .output()
                .unwrap();
            assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "ok");
        }

        #[test]
        fn exit_78_ends_the_wrapper_and_the_ledger_names_the_daemon() {
            let dir = TempDir::new("pc-wrapper-78");
            let (exe, counter) = fake_daemon(&dir, 78, 78);
            let (l, script) = write_wrapper(&dir, &exe);
            let code = run_wrapper(&script, Duration::from_secs(60));
            assert_eq!(code, Some(0), "the wrapper ended by itself");
            assert_eq!(starts(&counter), 1, "started once, not again");
            let text = fs::read_to_string(counter).unwrap();
            assert_eq!(text.trim(), "daemon", "the only argument is `daemon`");
            // the ledger has the wrapper (powershell); the daemon is cleared again when it has ended
            let rec = winproc::parse_pid_file(&fs::read_to_string(l.pids()).unwrap()).unwrap();
            assert!(rec.wrapper.pid > 4);
            assert!(rec.child.is_none());
        }

        #[test]
        fn a_ledger_that_cannot_be_written_does_not_end_the_wrapper() {
            let dir = TempDir::new("pc-wrapper-ledger");
            let (exe, counter) = fake_daemon(&dir, 78, 78);
            let (l, script) = write_wrapper(&dir, &exe);
            // a folder where the ledger's temporary file should be: every write of the ledger fails
            fs::create_dir_all(format!("{}.tmp", l.pids().display())).unwrap();
            let code = run_wrapper(&script, Duration::from_secs(60));
            assert_eq!(code, Some(0), "the wrapper ran to its own end");
            assert_eq!(starts(&counter), 1, "the daemon was started all the same");
            assert!(!l.pids().exists(), "and no ledger was written");
        }

        #[test]
        fn the_marker_keeps_the_wrapper_from_starting_the_daemon_at_all() {
            let dir = TempDir::new("pc-wrapper-marker");
            let (exe, counter) = fake_daemon(&dir, 1, 1);
            let (l, script) = write_wrapper(&dir, &exe);
            mark_revoked(&l, 1).unwrap();
            let code = run_wrapper(&script, Duration::from_secs(60));
            assert_eq!(code, Some(0));
            assert_eq!(starts(&counter), 0);
        }

        #[test]
        fn any_other_exit_is_started_again_after_20_seconds_and_exit_0_after_the_marker_stops() {
            let dir = TempDir::new("pc-wrapper-restart");
            // first run: fails (1); second run: the daemon "writes the marker" is simulated by the test below, so it exits 78 here
            let (exe, counter) = fake_daemon(&dir, 1, 78);
            let (_, script) = write_wrapper(&dir, &exe);
            let began = Instant::now();
            let code = run_wrapper(&script, Duration::from_secs(90));
            assert_eq!(code, Some(0));
            assert_eq!(starts(&counter), 2);
            assert!(
                began.elapsed() >= Duration::from_secs(20),
                "waited {:?}",
                began.elapsed()
            );
            assert!(
                began.elapsed() < Duration::from_secs(60),
                "waited {:?}",
                began.elapsed()
            );
        }

        #[test]
        fn exit_0_with_the_marker_there_stops_the_wrapper() {
            let dir = TempDir::new("pc-wrapper-exit0");
            let counter = dir.path().join("starts.txt");
            let l = layout(&dir);
            // a program that writes the marker the way the daemon does and exits 0
            let exe = dir.path().join("fake-stonewave.cmd");
            fs::write(
                &exe,
                format!(
                    "@echo off\r\necho x >> \"{}\"\r\necho gone > \"{}\"\r\nexit /b 0\r\n",
                    counter.display(),
                    l.revoked().display()
                ),
            )
            .unwrap();
            let (_, script) = write_wrapper(&dir, &exe);
            let code = run_wrapper(&script, Duration::from_secs(60));
            assert_eq!(code, Some(0));
            assert_eq!(starts(&counter), 1);
        }
    }

    /// The one test that makes a real scheduled task: under a name of its own (never `Stonewave-PC`), with a stand-in program that only
    /// counts its start and exits 78, and the task is deleted again at the end, also when the test fails. Run by hand:
    /// `cargo test --bin=stonewave windows_real_task_round_trip -- --ignored`.
    #[cfg(windows)]
    #[test]
    #[ignore = "creates a scheduled task under a unique test name on this machine (and removes it again)"]
    fn windows_real_task_round_trip() {
        use crate::agent::exec::System;

        struct Cleanup(String);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = System.run(
                    "schtasks",
                    &[
                        "/Delete".to_owned(),
                        "/TN".to_owned(),
                        self.0.clone(),
                        "/F".to_owned(),
                    ],
                );
            }
        }

        let name = format!("StonewaveTest-PC-{}", std::process::id());
        assert_ne!(name, TASK_NAME);
        let _cleanup = Cleanup(name.clone());
        let dir = TempDir::new("pc-real-task");
        let l = layout(&dir);
        let counter = dir.path().join("starts.txt");
        let exe = dir.path().join("fake-stonewave.cmd");
        fs::write(
            &exe,
            format!(
                "@echo off
echo %* >> \"{}\"
exit /b 78
",
                counter.display()
            ),
        )
        .unwrap();
        let user = crate::agent::dirs::Dirs::system().unwrap().win_user;
        let exec = System;
        let acl = Acl {
            exec: &exec,
            user: &user,
        };
        let req = Request {
            exe: &exe,
            layout: &l,
            user: &user,
            task: &name,
            exec: &exec,
            lang: Lang::En,
        };
        install(&req, &acl)
            .expect("a task of this user can be made and started without administrator rights");
        let end = Instant::now() + Duration::from_secs(30);
        while !counter.exists() {
            assert!(Instant::now() < end, "the task did not start the program");
            std::thread::sleep(Duration::from_millis(200));
        }
        assert_eq!(fs::read_to_string(&counter).unwrap().trim(), "daemon");
        let q = exec
            .run(
                "schtasks",
                &["/Query".to_owned(), "/TN".to_owned(), name.clone()],
            )
            .unwrap();
        assert!(q.ok, "{}", q.problem());
        // installing again over the same task is fine (the record of the ids is read first)
        install(&req, &acl).expect("a second install works");
    }
}
