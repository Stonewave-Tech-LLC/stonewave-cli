//! `stonewave doctor` on a Windows PC ("PC mode"): its own short list of checks next to the checks of a Linux server.
//!
//! A PC has no systemd, no root and no OpenSSH of ours, so the Linux checks (`doctor.rs`) are not bent to fit: this list says what is true
//! for a PC and nothing else. It has the same shape (id, level, detail, screen, JSON) and reads the machine through the same
//! [`Probe`](crate::doctor::Probe), so every check is tested against a made-up PC on every system. Read only: nothing is changed, nothing
//! but one TCP connection to the account service on port 443 leaves the machine, and no data is sent.
//!
//! The values come from a few Windows functions called directly (see [`sys`]), not from the output of commands: that output is in the
//! language of the PC and changes between versions.

use crate::doctor::{Def, Finding, Level, MIN_FREE_MB, Probe, found, outbound_to};

/// `curl.exe` ships with Windows 10 from this build on (version 1803); the sign-in of this program needs it.
pub const MIN_CURL_BUILD: u32 = 17063;
/// The first build of Windows 11.
const WINDOWS_11_BUILD: u32 = 22000;

/// What `RtlGetVersion` says. (`GetVersionEx` says Windows 8 to a program without a manifest.)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WinVersion {
    pub major: u32,
    pub minor: u32,
    pub build: u32,
}

impl WinVersion {
    /// "Windows 11", "Windows 10", or the plain number of an older one.
    fn name(self) -> String {
        match (self.major, self.minor) {
            (10.., _) if self.build >= WINDOWS_11_BUILD => "Windows 11".to_owned(),
            (10, _) => "Windows 10".to_owned(),
            (major, minor) => format!("Windows {major}.{minor}"),
        }
    }

    /// "Windows 11 (26300)": how this PC names its system to Wave (the host rows and the enrolment).
    pub fn label(self) -> String {
        format!("{} ({})", self.name(), self.build)
    }

    /// Windows 11 and Windows 10 from build 17063 on.
    fn has_curl(self) -> bool {
        self.major > 10 || (self.major == 10 && self.build >= MIN_CURL_BUILD)
    }
}

fn os(p: &dyn Probe) -> Finding {
    let Some(v) = p.windows_version() else {
        return found(
            Level::Warn,
            "unknown (the Windows version could not be read)",
            "unbekannt (die Windows-Version ließ sich nicht lesen)",
        );
    };
    let name = v.name();
    if v.has_curl() {
        found(
            Level::Ok,
            format!("{name} · build {}", v.build),
            format!("{name} · Build {}", v.build),
        )
    } else {
        found(
            Level::Warn,
            format!(
                "{name} · build {} · curl.exe comes with build {MIN_CURL_BUILD} and newer",
                v.build
            ),
            format!(
                "{name} · Build {} · curl.exe gibt es ab Build {MIN_CURL_BUILD}",
                v.build
            ),
        )
    }
}

fn arch(p: &dyn Probe) -> Finding {
    match p.cpu_arch().as_str() {
        a @ "x86_64" => found(Level::Ok, a, a),
        other => found(
            Level::Warn,
            format!("{other} · no release build for this yet"),
            format!("{other} · dafür gibt es noch keine fertige Version"),
        ),
    }
}

fn curl(p: &dyn Probe) -> Finding {
    match p.system_file_exists("curl.exe") {
        Some(true) => found(Level::Ok, "curl.exe found", "curl.exe ist da"),
        Some(false) => found(
            Level::Fail,
            "curl.exe not found in the Windows folder · the sign-in needs it",
            "curl.exe fehlt im Windows-Ordner · die Anmeldung braucht es",
        ),
        None => found(
            Level::Warn,
            "unknown (the Windows folder could not be read)",
            "unbekannt (der Windows-Ordner ließ sich nicht lesen)",
        ),
    }
}

/// The account, and the relay once this PC is connected (its `server.json` says where) or `STONEWAVE_RELAY_URL` names one.
fn outbound(p: &dyn Probe) -> Finding {
    outbound_to(p, relay_endpoint(p), crate::doctor::Who::Pc)
}

/// Where the background part of this PC connects: the address `STONEWAVE_RELAY_URL` names, else the relay in its `server.json`; `None` when the
/// PC is not connected yet.
fn relay_endpoint(p: &dyn Probe) -> Option<(String, u16)> {
    if let Some(e) = crate::doctor::env_endpoint(p, "STONEWAVE_RELAY_URL") {
        return Some(e);
    }
    let id = crate::relay::Identity::parse(&p.read(&identity_path(p)?)?)?;
    Some(crate::doctor::host_port(&id.relay))
}

/// The profile folder of the user, where Stonewave keeps what it needs on a PC (never `%APPDATA%`, which roams).
fn local_app_data(p: &dyn Probe) -> Option<String> {
    p.env("LOCALAPPDATA")
}

/// `C:` of `C:\Users\…`.
fn drive_of(path: &str) -> Option<&str> {
    let b = path.as_bytes();
    (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':').then(|| &path[..2])
}

fn disk(p: &dyn Probe) -> Finding {
    let path = local_app_data(p);
    let free = path.as_deref().and_then(|d| p.free_mb(d));
    let on = path
        .as_deref()
        .and_then(drive_of)
        .map(|d| (format!(" on {d}"), format!(" auf {d}")))
        .unwrap_or_default();
    match free {
        Some(mb) if mb >= MIN_FREE_MB => found(
            Level::Ok,
            format!("{mb} MB free{}", on.0),
            format!("{mb} MB frei{}", on.1),
        ),
        Some(mb) => found(
            Level::Warn,
            format!("only {mb} MB free{}", on.0),
            format!("nur {mb} MB frei{}", on.1),
        ),
        None => found(
            Level::Warn,
            "unknown (the free space could not be read)",
            "unbekannt (der freie Platz ließ sich nicht lesen)",
        ),
    }
}

/// Where the PC part will keep what it knows about its connection to Wave (`server.json` is written by a later step).
pub fn identity_path(p: &dyn Probe) -> Option<String> {
    local_app_data(p).map(|d| format!("{d}\\stonewave\\server\\server.json"))
}

fn connected(p: &dyn Probe) -> Finding {
    if identity_path(p).is_some_and(|f| p.exists(&f)) {
        found(Level::Info, "connected", "verbunden")
    } else {
        found(Level::Info, "not connected yet", "noch nicht verbunden")
    }
}

/// A path in the server folder of this PC (`<LOCALAPPDATA>\stonewave\server\<file>`), as text.
fn server_file(p: &dyn Probe, file: &str) -> Option<String> {
    local_app_data(p).map(|d| format!("{d}\\stonewave\\server\\{file}"))
}

/// A state is fresh when it was written at most this long ago. The daemon reports once a minute.
pub(crate) const FRESH_S: u64 = 150;

/// Whether the background task exists, and whether it keeps the line to Wave (`task`). Windows tells whether a task exists, but not in
/// words that are the same on every PC, so "it runs" is what the daemon itself shows: its report is fresh, or its line says connected.
fn task(p: &dyn Probe) -> Finding {
    use crate::pc_service::{HEALTH_FILE, REVOKED_FILE, TASK_NAME, TUNNEL_FILE, TunnelNote};
    let enrolled = identity_path(p).is_some_and(|f| p.exists(&f));
    if !enrolled {
        return found(
            Level::Info,
            "not needed yet · this PC is not connected",
            "noch nicht nötig · dieser PC ist nicht verbunden",
        );
    }
    if let Some(marker) = server_file(p, REVOKED_FILE).filter(|f| p.exists(f)) {
        if p.read(&marker)
            .is_some_and(|t| t.starts_with(crate::pc_service::LOCAL_MARKER_PREFIX))
        {
            return found(
                Level::Info,
                "stopped · you disconnected this PC with `stonewave revoke`; `stonewave connect` connects it again",
                "angehalten · du hast diesen PC mit `stonewave revoke` getrennt; `stonewave connect` verbindet ihn wieder",
            );
        }
        return found(
            Level::Info,
            "stopped · Wave cut this PC off; `stonewave connect` connects it again",
            "angehalten · Wave hat diesen PC getrennt; `stonewave connect` verbindet ihn wieder",
        );
    }
    let Some(ran) = p.run_checked("schtasks", &["/Query", "/TN", TASK_NAME]) else {
        return found(
            Level::Info,
            "unknown (Windows did not answer about the background task)",
            "unbekannt (Windows hat zur Hintergrundaufgabe nicht geantwortet)",
        );
    };
    if ran.code != Some(0) {
        return found(
            Level::Warn,
            "the background task is missing · run `stonewave connect` to set it up again",
            "die Hintergrundaufgabe fehlt · starte `stonewave connect`, um sie neu einzurichten",
        );
    }
    let now = p.now_secs();
    let fresh = |ts: u64| now.saturating_sub(ts) <= FRESH_S;
    let report_ts = server_file(p, HEALTH_FILE)
        .and_then(|f| p.read(&f))
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v.get("ts")?.as_u64());
    let note = server_file(p, TUNNEL_FILE)
        .and_then(|f| p.read(&f))
        .and_then(|t| TunnelNote::parse(&t));
    // A stop shows at once: the last health report can still be fresh for a couple of minutes after the line stopped.
    if note.as_ref().is_some_and(TunnelNote::is_stopped) {
        return found(
            Level::Warn,
            "the line to Wave has stopped (the address of Wave saved on this PC is not usable) · run `stonewave connect` to set it up again",
            "die Verbindung zu Wave ist angehalten (die auf diesem PC gespeicherte Adresse von Wave ist nicht nutzbar) · starte `stonewave connect`, um sie neu einzurichten",
        );
    }
    let up = report_ts.is_some_and(fresh)
        || note
            .as_ref()
            .is_some_and(|n| n.state == "connected" && fresh(n.ts));
    if up {
        return found(
            Level::Ok,
            "the background task runs · the line to Wave is up",
            "die Hintergrundaufgabe läuft · die Verbindung zu Wave steht",
        );
    }
    match note {
        Some(n) if n.is_not_enabled() => found(
            Level::Warn,
            crate::pc_service::relay_not_enabled_line(crate::lang::Lang::En),
            crate::pc_service::relay_not_enabled_line(crate::lang::Lang::De),
        ),
        Some(n) if matches!(n.state.as_str(), "connecting" | "connected") && fresh(n.ts) => found(
            Level::Info,
            "the background task is there · it is connecting to Wave",
            "die Hintergrundaufgabe ist da · sie verbindet sich gerade mit Wave",
        ),
        Some(n) => found(
            Level::Warn,
            format!(
                "the background task is there, but the line to Wave is not up ({})",
                crate::connect::tame(&n.detail, 80)
            ),
            "die Hintergrundaufgabe ist da, aber die Verbindung zu Wave steht nicht",
        ),
        None => found(
            Level::Info,
            "the background task is there · no report from it yet (it starts when you sign in to Windows)",
            "die Hintergrundaufgabe ist da · noch kein Bericht von ihr (sie startet, wenn du dich in Windows anmeldest)",
        ),
    }
}

/// "Restart needed": Windows Update or the component store waits for a restart. Only in the health report (`pc_health.rs`).
fn reboot_required(p: &dyn Probe) -> Finding {
    match p.reboot_pending() {
        Some(true) => found(
            Level::Warn,
            "a restart is needed to finish updates",
            "ein Neustart ist nötig, um Updates abzuschließen",
        ),
        Some(false) => found(Level::Ok, "no restart needed", "kein Neustart nötig"),
        None => found(
            Level::Info,
            "unknown (Windows did not say whether a restart is needed)",
            "unbekannt (Windows hat nicht gesagt, ob ein Neustart nötig ist)",
        ),
    }
}

/// The German label of a check of a PC (`stonewave status` says it for the checks the daemon reported); the id itself when it is not one of
/// ours.
pub fn label_de(id: &str) -> &str {
    PC_CHECKS
        .iter()
        .chain(HEALTH_EXTRA.iter())
        .find(|c| c.0 == id)
        .map_or(id, |c| c.2)
}

/// The German of a sentence of a check of a PC, which the daemon reported in English (`health.json`). The daemon's report format is not
/// touched: the sentences are mapped here by their pattern, and a test builds every one of them to see that none is missed. `None` for
/// a sentence that is not known, so that the caller can show it after a German lead-in instead of in the middle of a German sentence.
pub fn detail_de(id: &str, en: &str) -> Option<String> {
    let exact = |pairs: &[(&str, &str)]| {
        pairs
            .iter()
            .find(|(e, _)| *e == en)
            .map(|(_, d)| (*d).to_owned())
    };
    match id {
        "os" => exact(&[(
            "unknown (the Windows version could not be read)",
            "unbekannt (die Windows-Version ließ sich nicht lesen)",
        )])
        .or_else(|| {
            // "<name> · build <n>" and "<name> · build <n> · curl.exe comes with build <m> and newer"
            let (name, rest) = en.split_once(" · build ")?;
            match rest.split_once(" · curl.exe comes with build ") {
                Some((n, m)) => {
                    let m = m.strip_suffix(" and newer")?;
                    Some(format!("{name} · Build {n} · curl.exe gibt es ab Build {m}"))
                }
                None => Some(format!("{name} · Build {rest}")),
            }
        }),
        "arch" => en
            .strip_suffix(" · no release build for this yet")
            .map(|a| format!("{a} · dafür gibt es noch keine fertige Version"))
            .or_else(|| (!en.contains(' ')).then(|| en.to_owned())),
        "curl" => exact(&[
            ("curl.exe found", "curl.exe ist da"),
            (
                "curl.exe not found in the Windows folder · the sign-in needs it",
                "curl.exe fehlt im Windows-Ordner · die Anmeldung braucht es",
            ),
            (
                "unknown (the Windows folder could not be read)",
                "unbekannt (der Windows-Ordner ließ sich nicht lesen)",
            ),
        ]),
        "outbound" => {
            // the sentences of a PC say "the background part of this PC"; the table of the Linux checks says "the daemon"
            let pairs = [
                (
                    "the background part of this PC needs it",
                    "the daemon needs it",
                    "der Hintergrundteil dieses PCs braucht es",
                    "der Stonewave-Dienst braucht es",
                ),
                (
                    "the background part of this PC must use it",
                    "the daemon must use it",
                    "der Hintergrundteil dieses PCs muss ihn nutzen",
                    "der Stonewave-Dienst muss ihn nutzen",
                ),
                (
                    "the background part of this PC only connects outbound",
                    "the daemon only connects outbound",
                    "der Hintergrundteil dieses PCs baut die Verbindung nur nach außen auf",
                    "der Stonewave-Dienst baut die Verbindung nur nach außen auf",
                ),
            ];
            let mut linux = en.to_owned();
            for (pc_en, linux_en, ..) in pairs {
                linux = linux.replace(pc_en, linux_en);
            }
            // a PC that is not connected yet looks at the account only: "account <n> ms (port <p>)"
            let account_only = || {
                let (ms, port) = en.strip_prefix("account ")?.split_once(" ms (port ")?;
                Some(format!(
                    "Stonewave-Konto {ms} ms (Port {})",
                    port.strip_suffix(')')?
                ))
            };
            let mut de = crate::doctor::detail_de("outbound", &linux).or_else(account_only)?;
            for (_, _, pc_de, linux_de) in pairs {
                de = de.replace(linux_de, pc_de);
            }
            Some(de)
        }
        "disk" => exact(&[(
            "unknown (the free space could not be read)",
            "unbekannt (der freie Platz ließ sich nicht lesen)",
        )])
        .or_else(|| {
            let (head, on) = match en.split_once(" MB free on ") {
                Some((h, d)) => (h, format!(" auf {d}")),
                None => (en.strip_suffix(" MB free")?, String::new()),
            };
            Some(match head.strip_prefix("only ") {
                Some(mb) => format!("nur {mb} MB frei{on}"),
                None => format!("{head} MB frei{on}"),
            })
        }),
        "connected" => exact(&[
            ("connected", "verbunden"),
            ("not connected yet", "noch nicht verbunden"),
        ]),
        "task" => exact(&[
            (
                "not needed yet · this PC is not connected",
                "noch nicht nötig · dieser PC ist nicht verbunden",
            ),
            (
                "stopped · Wave cut this PC off; `stonewave connect` connects it again",
                "angehalten · Wave hat diesen PC getrennt; `stonewave connect` verbindet ihn wieder",
            ),
            (
                "unknown (Windows did not answer about the background task)",
                "unbekannt (Windows hat zur Hintergrundaufgabe nicht geantwortet)",
            ),
            (
                "the background task is missing · run `stonewave connect` to set it up again",
                "die Hintergrundaufgabe fehlt · starte `stonewave connect`, um sie neu einzurichten",
            ),
            (
                "the background task runs · the line to Wave is up",
                "die Hintergrundaufgabe läuft · die Verbindung zu Wave steht",
            ),
            (
                "the line to Wave has stopped (the address of Wave saved on this PC is not usable) · run `stonewave connect` to set it up again",
                "die Verbindung zu Wave ist angehalten (die auf diesem PC gespeicherte Adresse von Wave ist nicht nutzbar) · starte `stonewave connect`, um sie neu einzurichten",
            ),
            (
                "the background task is there · it is connecting to Wave",
                "die Hintergrundaufgabe ist da · sie verbindet sich gerade mit Wave",
            ),
            (
                "the background task is there · no report from it yet (it starts when you sign in to Windows)",
                "die Hintergrundaufgabe ist da · noch kein Bericht von ihr (sie startet, wenn du dich in Windows anmeldest)",
            ),
            (
                crate::pc_service::relay_not_enabled_line(crate::lang::Lang::En),
                crate::pc_service::relay_not_enabled_line(crate::lang::Lang::De),
            ),
        ])
        .or_else(|| {
            // "the background task is there, but the line to Wave is not up (<why>)": the German does not carry the why
            en.starts_with("the background task is there, but the line to Wave is not up")
                .then(|| {
                    "die Hintergrundaufgabe ist da, aber die Verbindung zu Wave steht nicht"
                        .to_owned()
                })
        }),
        "reboot_required" => exact(&[
            (
                "a restart is needed to finish updates",
                "ein Neustart ist nötig, um Updates abzuschließen",
            ),
            ("no restart needed", "kein Neustart nötig"),
            (
                "unknown (Windows did not say whether a restart is needed)",
                "unbekannt (Windows hat nicht gesagt, ob ein Neustart nötig ist)",
            ),
        ]),
        _ => None,
    }
}

/// The checks the health report has on top of the doctor's list.
pub const HEALTH_EXTRA: [Def; 1] = [("reboot_required", "Restart", "Neustart", reboot_required)];

/// All checks of a PC, in the order they are shown: id, English label, German label, check. No root, systemd, OpenSSH, clock or firewall
/// check: they do not mean anything on a PC.
pub const PC_CHECKS: [Def; 7] = [
    ("os", "System", "System", os),
    ("arch", "CPU", "CPU", arch),
    ("curl", "curl", "curl", curl),
    ("outbound", "Outbound", "Verbindung zu Stonewave", outbound),
    ("disk", "Disk", "Festplatte", disk),
    ("connected", "Connected", "Verbunden", connected),
    ("task", "Task", "Aufgabe", task),
];

/// The few Windows functions the checks stand on. On every other system they know nothing (`None`), and the tests use made-up values.
pub(crate) mod sys {
    use super::WinVersion;

    #[cfg(windows)]
    mod win {
        /// `OSVERSIONINFOW`.
        #[repr(C)]
        pub struct OsVersionInfo {
            pub size: u32,
            pub major: u32,
            pub minor: u32,
            pub build: u32,
            pub platform: u32,
            pub csd: [u16; 128],
        }

        #[link(name = "ntdll")]
        unsafe extern "system" {
            pub fn RtlGetVersion(info: *mut OsVersionInfo) -> i32;
        }

        unsafe extern "system" {
            pub fn GetDiskFreeSpaceExW(
                directory: *const u16,
                free_to_caller: *mut u64,
                total: *mut u64,
                total_free: *mut u64,
            ) -> i32;
            pub fn GlobalMemoryStatusEx(buffer: *mut MemoryStatusEx) -> i32;
            pub fn GetTickCount64() -> u64;
        }

        /// `MEMORYSTATUSEX`.
        #[repr(C)]
        pub struct MemoryStatusEx {
            pub length: u32,
            pub memory_load: u32,
            pub total_phys: u64,
            pub avail_phys: u64,
            pub total_page_file: u64,
            pub avail_page_file: u64,
            pub total_virtual: u64,
            pub avail_virtual: u64,
            pub avail_extended_virtual: u64,
        }

        /// `HKEY_LOCAL_MACHINE` (a predefined handle: the sign-extended `0x80000002`).
        pub const HKEY_LOCAL_MACHINE: isize = 0x8000_0002_u32 as i32 as isize;
        /// `KEY_READ`: read only.
        pub const KEY_READ: u32 = 0x0002_0019;
        pub const ERROR_SUCCESS: i32 = 0;
        pub const ERROR_FILE_NOT_FOUND: i32 = 2;

        #[link(name = "advapi32")]
        unsafe extern "system" {
            pub fn RegOpenKeyExW(
                key: isize,
                sub_key: *const u16,
                options: u32,
                desired: u32,
                result: *mut isize,
            ) -> i32;
            pub fn RegCloseKey(key: isize) -> i32;
        }
    }

    #[cfg(windows)]
    pub fn windows_version() -> Option<WinVersion> {
        let mut info = win::OsVersionInfo {
            size: std::mem::size_of::<win::OsVersionInfo>() as u32,
            major: 0,
            minor: 0,
            build: 0,
            platform: 0,
            csd: [0; 128],
        };
        // SAFETY: `info` is a live OSVERSIONINFOW with its size set; the function only fills it in.
        let status = unsafe { win::RtlGetVersion(&mut info) };
        (status >= 0).then_some(WinVersion {
            major: info.major,
            minor: info.minor,
            build: info.build,
        })
    }

    #[cfg(not(windows))]
    pub fn windows_version() -> Option<WinVersion> {
        None
    }

    #[cfg(windows)]
    pub fn system_file_exists(name: &str) -> Option<bool> {
        crate::update::system_directory().map(|dir| dir.join(name).is_file())
    }

    #[cfg(not(windows))]
    pub fn system_file_exists(_name: &str) -> Option<bool> {
        None
    }

    /// Free (for the caller) and total megabytes of the drive of `path`.
    #[cfg(windows)]
    fn disk_mb(path: &str) -> Option<(u64, u64)> {
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<u16> = std::ffi::OsStr::new(path)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut free_to_caller = 0u64;
        let (mut total, mut total_free) = (0u64, 0u64);
        // SAFETY: `wide` is a NUL-terminated string that outlives the call, and the three out values are live `u64`s.
        let ok = unsafe {
            win::GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &mut free_to_caller,
                &mut total,
                &mut total_free,
            )
        };
        (ok != 0).then_some((free_to_caller / (1024 * 1024), total / (1024 * 1024)))
    }

    #[cfg(windows)]
    pub fn free_mb(path: &str) -> Option<u64> {
        disk_mb(path).map(|d| d.0)
    }

    #[cfg(windows)]
    pub fn total_mb(path: &str) -> Option<u64> {
        disk_mb(path).map(|d| d.1)
    }

    #[cfg(not(windows))]
    pub fn total_mb(_path: &str) -> Option<u64> {
        None
    }

    /// Available and total physical memory in megabytes (`GlobalMemoryStatusEx`).
    #[cfg(windows)]
    pub fn memory_mb() -> Option<(u64, u64)> {
        let mut m = win::MemoryStatusEx {
            length: std::mem::size_of::<win::MemoryStatusEx>() as u32,
            memory_load: 0,
            total_phys: 0,
            avail_phys: 0,
            total_page_file: 0,
            avail_page_file: 0,
            total_virtual: 0,
            avail_virtual: 0,
            avail_extended_virtual: 0,
        };
        // SAFETY: `m` is a live MEMORYSTATUSEX with its length set; the function only fills it in.
        let ok = unsafe { win::GlobalMemoryStatusEx(&mut m) };
        (ok != 0).then_some((m.avail_phys / (1024 * 1024), m.total_phys / (1024 * 1024)))
    }

    #[cfg(not(windows))]
    pub fn memory_mb() -> Option<(u64, u64)> {
        None
    }

    /// Seconds since the system started (`GetTickCount64`).
    #[cfg(windows)]
    pub fn uptime_s() -> Option<u64> {
        // SAFETY: GetTickCount64 has no arguments and cannot fail.
        Some(unsafe { win::GetTickCount64() } / 1000)
    }

    #[cfg(not(windows))]
    pub fn uptime_s() -> Option<u64> {
        None
    }

    /// Whether a key under `HKEY_LOCAL_MACHINE` is there: `Some(true)` / `Some(false)`, or `None` when the registry did not say
    /// (no right to look, or an error). Read only: the key is opened with `KEY_READ` and closed again.
    #[cfg(windows)]
    fn hklm_key_exists(sub_key: &str) -> Option<bool> {
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<u16> = std::ffi::OsStr::new(sub_key)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut handle: isize = 0;
        // SAFETY: `wide` is a NUL-terminated string that outlives the call, and `handle` is a live out value.
        let status = unsafe {
            win::RegOpenKeyExW(
                win::HKEY_LOCAL_MACHINE,
                wide.as_ptr(),
                0,
                win::KEY_READ,
                &mut handle,
            )
        };
        match status {
            win::ERROR_SUCCESS => {
                // SAFETY: `handle` was just opened by RegOpenKeyExW and is closed exactly once.
                unsafe { win::RegCloseKey(handle) };
                Some(true)
            }
            win::ERROR_FILE_NOT_FOUND => Some(false),
            _ => None,
        }
    }

    /// "Restart needed": one of the two keys Windows Update and the component store create when they wait for a restart.
    #[cfg(windows)]
    pub fn reboot_pending() -> Option<bool> {
        let keys = [
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\WindowsUpdate\Auto Update\RebootRequired",
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\Component Based Servicing\RebootPending",
        ];
        let answers = keys.map(hklm_key_exists);
        if answers.contains(&Some(true)) {
            Some(true)
        } else if answers.iter().all(|a| *a == Some(false)) {
            Some(false)
        } else {
            None
        }
    }

    #[cfg(not(windows))]
    pub fn reboot_pending() -> Option<bool> {
        None
    }

    #[cfg(not(windows))]
    pub fn free_mb(_path: &str) -> Option<u64> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doctor::{self, Check, Kind};
    use crate::lang::Lang;
    use std::collections::HashMap;
    use std::time::Duration;

    /// A made-up PC.
    struct Pc {
        version: Option<WinVersion>,
        arch: &'static str,
        curl: Option<bool>,
        free: Option<u64>,
        reachable: bool,
        env: HashMap<&'static str, &'static str>,
        files: Vec<&'static str>,
    }

    impl Probe for Pc {
        fn read(&self, _: &str) -> Option<String> {
            None
        }
        fn exists(&self, path: &str) -> bool {
            self.files.contains(&path)
        }
        fn run(&self, _: &str, _: &[&str]) -> Option<String> {
            panic!("a PC check must not run a command");
        }
        /// The only command a PC check asks: whether the background task is there.
        fn run_checked(&self, cmd: &str, args: &[&str]) -> Option<doctor::Ran> {
            assert_eq!(
                (cmd, args),
                ("schtasks", &["/Query", "/TN", "Stonewave-PC"][..])
            );
            Some(doctor::Ran {
                code: Some(0),
                stdout: String::new(),
                stderr: String::new(),
            })
        }
        fn connect(&self, host: &str, port: u16) -> Result<Duration, String> {
            assert_eq!(
                (host, port),
                (doctor::OUTBOUND_HOST, 443),
                "the account only"
            );
            if self.reachable {
                Ok(Duration::from_millis(31))
            } else {
                Err("timed out".into())
            }
        }
        fn env(&self, name: &str) -> Option<String> {
            self.env.get(name).map(|s| (*s).to_owned())
        }
        fn windows_version(&self) -> Option<WinVersion> {
            self.version
        }
        fn cpu_arch(&self) -> String {
            self.arch.to_owned()
        }
        fn system_file_exists(&self, name: &str) -> Option<bool> {
            assert_eq!(name, "curl.exe");
            self.curl
        }
        fn free_mb(&self, path: &str) -> Option<u64> {
            assert!(path.starts_with("C:\\Users\\"), "{path}");
            self.free
        }
    }

    fn win11() -> WinVersion {
        WinVersion {
            major: 10,
            minor: 0,
            build: 26200,
        }
    }

    fn good_pc() -> Pc {
        Pc {
            version: Some(win11()),
            arch: "x86_64",
            curl: Some(true),
            free: Some(120_000),
            reachable: true,
            env: HashMap::from([("LOCALAPPDATA", "C:\\Users\\someone\\AppData\\Local")]),
            files: vec![],
        }
    }

    fn run(p: &Pc) -> Vec<Check> {
        doctor::run_defs(p, &PC_CHECKS)
    }

    fn get<'a>(checks: &'a [Check], id: &str) -> &'a Check {
        checks.iter().find(|c| c.id == id).unwrap()
    }

    #[test]
    fn a_good_pc_passes_and_has_exactly_these_checks() {
        let checks = run(&good_pc());
        let ids: Vec<_> = checks.iter().map(|c| c.id).collect();
        assert_eq!(
            ids,
            [
                "os",
                "arch",
                "curl",
                "outbound",
                "disk",
                "connected",
                "task"
            ]
        );
        assert!(doctor::passed(&checks));
        for id in ["os", "arch", "curl", "outbound", "disk"] {
            assert_eq!(get(&checks, id).level, Level::Ok, "{id}");
        }
        assert_eq!(get(&checks, "connected").level, Level::Info);
        // not connected: no task is needed, and none is looked for
        assert_eq!(get(&checks, "task").level, Level::Info);
        assert_eq!(get(&checks, "os").detail, "Windows 11 · build 26200");
        assert_eq!(get(&checks, "os").detail_de, "Windows 11 · Build 26200");
        assert_eq!(get(&checks, "disk").detail, "120000 MB free on C:");
        assert_eq!(get(&checks, "disk").detail_de, "120000 MB frei auf C:");
    }

    #[test]
    fn no_linux_check_is_in_the_pc_list() {
        for id in [
            "root", "systemd", "openssh", "clock", "firewall", "existing",
        ] {
            assert!(PC_CHECKS.iter().all(|c| c.0 != id), "{id}");
        }
    }

    #[test]
    fn the_windows_version_decides_os() {
        let at = |major, minor, build| {
            let mut p = good_pc();
            p.version = Some(WinVersion {
                major,
                minor,
                build,
            });
            run(&p)
        };
        let win10_new = at(10, 0, 19045);
        assert_eq!(get(&win10_new, "os").level, Level::Ok);
        assert!(get(&win10_new, "os").detail.starts_with("Windows 10 ·"));
        assert_eq!(
            get(&at(10, 0, 17063), "os").level,
            Level::Ok,
            "the first build with curl"
        );
        assert_eq!(
            get(&at(10, 0, 22000), "os").detail,
            "Windows 11 · build 22000"
        );
        let old = at(10, 0, 17062);
        assert_eq!(get(&old, "os").level, Level::Warn);
        assert!(
            get(&old, "os")
                .detail
                .contains("curl.exe comes with build 17063")
        );
        assert!(
            get(&old, "os")
                .detail_de
                .contains("curl.exe gibt es ab Build 17063")
        );
        let ancient = at(6, 3, 9600);
        assert_eq!(get(&ancient, "os").level, Level::Warn);
        assert!(get(&ancient, "os").detail.starts_with("Windows 6.3 ·"));
        assert!(doctor::passed(&ancient), "a warning is not a failure");
    }

    #[test]
    fn the_label_for_wave_is_short_and_readable() {
        assert_eq!(win11().label(), "Windows 11 (26200)");
        let w10 = WinVersion {
            major: 10,
            minor: 0,
            build: 19045,
        };
        assert_eq!(w10.label(), "Windows 10 (19045)");
        let old = WinVersion {
            major: 6,
            minor: 3,
            build: 9600,
        };
        assert_eq!(old.label(), "Windows 6.3 (9600)");
    }

    #[test]
    fn an_unreadable_version_is_a_warning() {
        let mut p = good_pc();
        p.version = None;
        let checks = run(&p);
        assert_eq!(get(&checks, "os").level, Level::Warn);
        assert!(doctor::passed(&checks));
    }

    #[test]
    fn only_x86_64_is_ok() {
        let mut p = good_pc();
        p.arch = "aarch64";
        let checks = run(&p);
        assert_eq!(get(&checks, "arch").level, Level::Warn);
        assert_eq!(
            get(&checks, "arch").detail,
            "aarch64 · no release build for this yet"
        );
        assert_eq!(
            get(&checks, "arch").detail_de,
            "aarch64 · dafür gibt es noch keine fertige Version"
        );
        assert!(doctor::passed(&checks));
    }

    #[test]
    fn curl_missing_fails_and_unknown_warns() {
        let mut p = good_pc();
        p.curl = Some(false);
        let checks = run(&p);
        assert_eq!(get(&checks, "curl").level, Level::Fail);
        assert!(!doctor::passed(&checks));
        p.curl = None;
        let checks = run(&p);
        assert_eq!(get(&checks, "curl").level, Level::Warn);
        assert!(doctor::passed(&checks));
    }

    #[test]
    fn outbound_looks_at_the_account_only() {
        let checks = run(&good_pc());
        assert_eq!(get(&checks, "outbound").detail, "account 31 ms (port 443)");
        assert_eq!(
            get(&checks, "outbound").detail_de,
            "Stonewave-Konto 31 ms (Port 443)"
        );
        let mut p = good_pc();
        p.reachable = false;
        let checks = run(&p);
        assert_eq!(get(&checks, "outbound").level, Level::Fail);
        assert!(!doctor::passed(&checks));
        // a proxy turns it into a warning, as on a server
        p.env.insert("HTTPS_PROXY", "http://proxy.example:3128");
        assert_eq!(get(&run(&p), "outbound").level, Level::Warn);
    }

    #[test]
    fn disk_needs_500_mb() {
        let mut p = good_pc();
        p.free = Some(MIN_FREE_MB);
        assert_eq!(get(&run(&p), "disk").level, Level::Ok);
        p.free = Some(MIN_FREE_MB - 1);
        let checks = run(&p);
        assert_eq!(get(&checks, "disk").level, Level::Warn);
        assert_eq!(get(&checks, "disk").detail, "only 499 MB free on C:");
        assert_eq!(get(&checks, "disk").detail_de, "nur 499 MB frei auf C:");
        p.free = None;
        assert_eq!(get(&run(&p), "disk").level, Level::Warn);
        // no profile folder: nothing to measure
        let mut p = good_pc();
        p.env.clear();
        assert_eq!(get(&run(&p), "disk").level, Level::Warn);
    }

    #[test]
    fn connected_follows_server_json_and_never_fails() {
        let checks = run(&good_pc());
        assert_eq!(get(&checks, "connected").detail, "not connected yet");
        assert_eq!(get(&checks, "connected").detail_de, "noch nicht verbunden");
        let mut p = good_pc();
        p.files = vec!["C:\\Users\\someone\\AppData\\Local\\stonewave\\server\\server.json"];
        let checks = run(&p);
        assert_eq!(get(&checks, "connected").detail, "connected");
        assert_eq!(get(&checks, "connected").detail_de, "verbunden");
        assert_eq!(get(&checks, "connected").level, Level::Info);
        // without a profile folder it is "not connected yet", not an error
        p.env.clear();
        assert_eq!(get(&run(&p), "connected").detail, "not connected yet");
    }

    #[test]
    fn the_json_has_the_fields_of_linux_plus_os() {
        let checks = run(&good_pc());
        let j = Kind::Pc.json("pc-1", &checks);
        let v: serde_json::Value = serde_json::from_str(&j).unwrap();
        assert_eq!(v["host"], "pc-1");
        assert_eq!(v["passed"], true);
        assert_eq!(v["applicable"], true);
        assert_eq!(v["os"], "windows");
        let items = v["checks"].as_array().unwrap();
        assert_eq!(items.len(), 7);
        for c in items {
            let keys: Vec<_> = c.as_object().unwrap().keys().cloned().collect();
            assert_eq!(keys.len(), 3, "{c}");
            for k in ["id", "level", "detail"] {
                assert!(c.get(k).is_some(), "{k}");
            }
        }
        assert!(!j.contains('\u{1b}') && !j.contains('\n'));
        assert!(j.ends_with(r#""applicable":true,"os":"windows"}"#), "{j}");
        // the same keys as the Linux object, in the same order, up to the extra field
        let linux = doctor::to_json("pc-1", &checks);
        assert_eq!(j.replace(r#","os":"windows""#, ""), linux);
        // English in the JSON, in every language
        assert!(j.contains("Windows 11 · build 26200"), "{j}");
    }

    #[test]
    fn a_json_never_carries_the_german_text() {
        let j = Kind::Pc.json("pc-1", &run(&good_pc()));
        assert!(
            !j.contains("frei") && !j.contains("noch nicht verbunden"),
            "{j}"
        );
    }

    #[test]
    fn the_screen_in_both_languages() {
        let checks = run(&good_pc());
        let de = doctor::plain_screen_kind("pc-1", &checks, Lang::De, Kind::Pc);
        let en = doctor::plain_screen_kind("pc-1", &checks, Lang::En, Kind::Pc);
        assert!(de.contains("Dieser Rechner · Windows-PC"), "{de}");
        assert!(de.contains("Verbindung zu Stonewave"), "{de}");
        assert!(de.contains("noch nicht verbunden"), "{de}");
        assert!(de.contains("Alles in Ordnung"), "{de}");
        assert!(en.contains("This computer · Windows PC"), "{en}");
        assert!(
            en.contains("not connected yet") && en.contains("All good"),
            "{en}"
        );
        assert!(
            !en.contains("Verbindung") && !de.contains("Outbound"),
            "{de}\n{en}"
        );
        for t in [&de, &en] {
            assert!(!t.contains("Bereit zum Verbinden") && !t.contains("Ready to connect"));
        }
    }

    #[test]
    fn a_failed_check_makes_the_screen_say_not_ready() {
        let mut p = good_pc();
        p.curl = Some(false);
        let de = doctor::plain_screen_kind("pc-1", &run(&p), Lang::De, Kind::Pc);
        assert!(
            de.contains("Nicht bereit · 1 Prüfung fehlgeschlagen"),
            "{de}"
        );
        assert!(de.contains("✗"), "{de}");
    }

    #[test]
    fn kind_follows_the_system() {
        use crate::platform::Os;
        assert_eq!(Kind::of(&Os::Windows), Kind::Pc);
        assert_eq!(Kind::of(&Os::Linux), Kind::Server);
        assert_eq!(Kind::of(&Os::Mac), Kind::Server);
        assert_eq!(Kind::of(&Os::from_name("freebsd")), Kind::Server);
    }

    #[test]
    fn drive_letters() {
        assert_eq!(drive_of("C:\\Users\\x"), Some("C:"));
        assert_eq!(drive_of("\\\\server\\share"), None);
        assert_eq!(drive_of(""), None);
    }

    #[cfg(windows)]
    #[test]
    fn the_real_calls_answer_on_windows() {
        let v = sys::windows_version().expect("RtlGetVersion answers");
        assert!(v.major >= 10, "{v:?}");
        assert!(v.build > 10000, "{v:?}");
        let free = sys::free_mb(&std::env::var("LOCALAPPDATA").unwrap());
        assert!(free.is_some_and(|mb| mb > 0), "{free:?}");
        assert_eq!(sys::free_mb("Z:\\this\\does\\not\\exist\\at\\all"), None);
        // curl.exe is part of every supported Windows
        assert_eq!(sys::system_file_exists("curl.exe"), Some(true));
        assert_eq!(sys::system_file_exists("no-such-file.exe"), Some(false));
    }

    // ---- the `task` check

    const LOCAL: &str = "C:\\Users\\someone\\AppData\\Local";

    /// A PC that is connected, with what its background part wrote and what Windows says about the task.
    struct Tasked {
        enrolled: bool,
        marker: bool,
        /// `Some(code)` of `schtasks /Query`; `None`: it could not be run.
        query: Option<i32>,
        health: Option<&'static str>,
        tunnel: Option<&'static str>,
        now: u64,
    }

    impl Probe for Tasked {
        fn read(&self, path: &str) -> Option<String> {
            let text = if path.ends_with("health.json") {
                self.health
            } else if path.ends_with("tunnel.json") {
                self.tunnel
            } else {
                None
            };
            text.map(str::to_owned)
        }
        fn exists(&self, path: &str) -> bool {
            (self.enrolled && path.ends_with("server.json"))
                || (self.marker && path.ends_with("revoked"))
        }
        fn run(&self, _: &str, _: &[&str]) -> Option<String> {
            panic!("only run_checked");
        }
        fn run_checked(&self, _: &str, _: &[&str]) -> Option<doctor::Ran> {
            self.query.map(|code| doctor::Ran {
                code: Some(code),
                stdout: String::new(),
                stderr: String::new(),
            })
        }
        fn connect(&self, _: &str, _: u16) -> Result<Duration, String> {
            Ok(Duration::from_millis(5))
        }
        fn env(&self, name: &str) -> Option<String> {
            (name == "LOCALAPPDATA").then(|| LOCAL.to_owned())
        }
        fn now_secs(&self) -> u64 {
            self.now
        }
    }

    fn tasked() -> Tasked {
        Tasked {
            enrolled: true,
            marker: false,
            query: Some(0),
            health: None,
            tunnel: None,
            now: 10_000,
        }
    }

    fn task_of(p: &Tasked) -> (Level, String, String) {
        task(p)
    }

    #[test]
    fn the_task_check_says_what_is_true_in_each_state() {
        // not connected: nothing to run
        let mut p = tasked();
        p.enrolled = false;
        assert_eq!(task_of(&p).0, Level::Info);

        // connected, Wave cut it off: stopped, and how to start again
        let mut p = tasked();
        p.marker = true;
        let (l, en, de) = task_of(&p);
        assert_eq!(l, Level::Info);
        assert!(
            en.contains("stopped") && en.contains("stonewave connect"),
            "{en}"
        );
        assert!(de.contains("angehalten"), "{de}");

        // connected but the task is gone: a warning with the way out
        let mut p = tasked();
        p.query = Some(1);
        let (l, en, de) = task_of(&p);
        assert_eq!(l, Level::Warn);
        assert!(
            en.contains("missing") && en.contains("stonewave connect"),
            "{en}"
        );
        assert!(de.contains("fehlt"), "{de}");

        // Windows did not answer: unknown, no accusation
        let mut p = tasked();
        p.query = None;
        assert_eq!(task_of(&p).0, Level::Info);

        // the task is there and the daemon reported a minute ago: it runs
        let mut p = tasked();
        p.health = Some(r#"{"ts":9950,"health":{}}"#);
        let (l, en, de) = task_of(&p);
        assert_eq!(l, Level::Ok);
        assert!(en.contains("runs") && de.contains("läuft"), "{en} / {de}");

        // the line says connected a moment ago (the first report is not written yet)
        let mut p = tasked();
        p.tunnel = Some(r#"{"state":"connected","detail":"","ts":9990}"#);
        assert_eq!(task_of(&p).0, Level::Ok);

        // the same words an hour later are old news
        let mut p = tasked();
        p.now = 20_000;
        p.health = Some(r#"{"ts":9950,"health":{}}"#);
        p.tunnel = Some(r#"{"state":"connected","detail":"","ts":9990}"#);
        assert_eq!(task_of(&p).0, Level::Warn);

        // the task is there but nothing was ever written: still starting (it starts at logon)
        let (l, en, _) = task_of(&tasked());
        assert_eq!(l, Level::Info);
        assert!(en.contains("no report from it yet"), "{en}");

        // the daemon stopped because of the address saved on this PC: the way out is `connect`
        let mut p = tasked();
        p.tunnel = Some(
            r#"{"state":"stopped","detail":"the relay address in server.json is not usable","ts":9990}"#,
        );
        let (l, en, de) = task_of(&p);
        assert_eq!(l, Level::Warn);
        assert!(
            en.contains("stopped") && en.contains("stonewave connect"),
            "{en}"
        );
        assert!(
            de.contains("angehalten") && de.contains("stonewave connect"),
            "{de}"
        );

        // the same stop with a fresh health report next to it: the stop shows at once, not "runs"
        let mut p = tasked();
        p.health = Some(r#"{"ts":9950,"health":{}}"#);
        p.tunnel = Some(r#"{"state":"stopped","detail":"x","ts":9990}"#);
        let (l, en, de) = task_of(&p);
        assert_eq!(l, Level::Warn);
        assert!(en.contains("has stopped") && !en.contains("runs"), "{en}");
        assert!(de.contains("angehalten"), "{de}");

        // Wave refuses the company: the calm sentence, no code
        let mut p = tasked();
        p.tunnel =
            Some(r#"{"state":"reconnecting","detail":"refused: relay_not_enabled","ts":9990}"#);
        let (l, en, de) = task_of(&p);
        assert_eq!(l, Level::Warn);
        assert_eq!(en, crate::pc_service::relay_not_enabled_line(Lang::En));
        assert_eq!(de, crate::pc_service::relay_not_enabled_line(Lang::De));
        assert!(!en.contains("relay_not_enabled") && !de.contains("relay_not_enabled"));

        // the line is down for another reason: said, German without the English reason
        let mut p = tasked();
        p.tunnel = Some(r#"{"state":"reconnecting","detail":"curl: timed out","ts":9990}"#);
        let (l, en, de) = task_of(&p);
        assert_eq!(l, Level::Warn);
        assert!(en.contains("timed out"), "{en}");
        assert!(
            !de.contains("timed out") && de.contains("steht nicht"),
            "{de}"
        );
    }

    /// `stonewave status` says what the daemon reported in German (`detail_de`): every sentence a check of a PC can make has its German, and
    /// it is the one the check made itself. A new sentence in a check without a line in `detail_de` fails here.
    #[test]
    fn every_sentence_of_a_pc_check_has_its_german_for_status() {
        fn same(id: &str, f: &(Level, String, String)) {
            assert_eq!(
                detail_de(id, &f.1).as_deref(),
                Some(f.2.as_str()),
                "{id}: {}",
                f.1
            );
        }
        // the checks of the list, on PCs that differ in what they have
        let mut pcs = Vec::new();
        for (major, minor, build) in [(10, 0, 26200), (10, 0, 19045), (10, 0, 17062), (6, 3, 9600)]
        {
            let mut p = good_pc();
            p.version = Some(WinVersion {
                major,
                minor,
                build,
            });
            pcs.push(p);
        }
        let mut p = good_pc();
        p.version = None;
        pcs.push(p);
        let mut p = good_pc();
        p.arch = "aarch64";
        pcs.push(p);
        for curl in [Some(false), None] {
            let mut p = good_pc();
            p.curl = curl;
            pcs.push(p);
        }
        for free in [Some(300), None] {
            let mut p = good_pc();
            p.free = free;
            pcs.push(p);
        }
        let mut p = good_pc();
        p.reachable = false;
        pcs.push(p);
        let mut p = good_pc();
        p.env = HashMap::from([
            ("LOCALAPPDATA", "C:\\Users\\someone\\AppData\\Local"),
            ("HTTPS_PROXY", "http://proxy.test:3128"),
        ]);
        p.reachable = false;
        pcs.push(p);
        for p in &pcs {
            for c in run(p) {
                same(c.id, &(c.level, c.detail.clone(), c.detail_de.clone()));
            }
        }
        // the task, in each state
        let mut states = Vec::new();
        let mut p = tasked();
        p.enrolled = false;
        states.push(p);
        for (marker, query, health, tunnel) in [
            (true, Some(0), None, None),
            (false, Some(1), None, None),
            (false, None, None, None),
            (false, Some(0), Some(r#"{"ts":9950,"health":{}}"#), None),
            (
                false,
                Some(0),
                None,
                Some(r#"{"state":"connecting","detail":"","ts":9990}"#),
            ),
            (false, Some(0), None, None),
            (
                false,
                Some(0),
                None,
                Some(r#"{"state":"stopped","detail":"x","ts":9990}"#),
            ),
            (
                false,
                Some(0),
                None,
                Some(r#"{"state":"reconnecting","detail":"refused: relay_not_enabled","ts":9990}"#),
            ),
            (
                false,
                Some(0),
                None,
                Some(r#"{"state":"reconnecting","detail":"curl: timed out","ts":9990}"#),
            ),
        ] {
            let mut p = tasked();
            p.marker = marker;
            p.query = query;
            p.health = health;
            p.tunnel = tunnel;
            states.push(p);
        }
        for p in &states {
            same("task", &task_of(p));
        }
        // `connected`, and the restart
        for enrolled in [true, false] {
            let mut p = tasked();
            p.enrolled = enrolled;
            same("connected", &connected(&p));
        }
        struct Restart(Option<bool>);
        impl Probe for Restart {
            fn read(&self, _: &str) -> Option<String> {
                None
            }
            fn exists(&self, _: &str) -> bool {
                false
            }
            fn run(&self, _: &str, _: &[&str]) -> Option<String> {
                None
            }
            fn connect(&self, _: &str, _: u16) -> Result<Duration, String> {
                Err("x".into())
            }
            fn env(&self, _: &str) -> Option<String> {
                None
            }
            fn reboot_pending(&self) -> Option<bool> {
                self.0
            }
        }
        for r in [Some(true), Some(false), None] {
            same("reboot_required", &reboot_required(&Restart(r)));
        }
        // what is not known stays `None`, so that the caller can say so
        assert_eq!(detail_de("task", "something new"), None);
        assert_eq!(detail_de("nothing", "x"), None);
        assert_eq!(label_de("reboot_required"), "Neustart");
        assert_eq!(label_de("task"), "Aufgabe");
        assert_eq!(label_de("unknown_id"), "unknown_id");
    }

    #[test]
    fn the_outbound_check_names_the_background_part_of_the_pc() {
        /// A PC on which nothing can be reached.
        struct Down;
        impl Probe for Down {
            fn read(&self, _: &str) -> Option<String> {
                None
            }
            fn exists(&self, _: &str) -> bool {
                false
            }
            fn run(&self, _: &str, _: &[&str]) -> Option<String> {
                None
            }
            fn connect(&self, _: &str, _: u16) -> Result<Duration, String> {
                Err("timed out".into())
            }
            fn env(&self, _: &str) -> Option<String> {
                None
            }
        }
        let f = doctor::outbound_to(&Down, None, doctor::Who::Pc);
        assert_eq!(f.0, Level::Fail);
        assert!(
            f.1.ends_with("the background part of this PC only connects outbound"),
            "{}",
            f.1
        );
        assert!(
            f.2.ends_with("der Hintergrundteil dieses PCs baut die Verbindung nur nach außen auf"),
            "{}",
            f.2
        );
        for t in [&f.1, &f.2] {
            assert!(
                !t.contains("daemon") && !t.contains("Stonewave-Dienst"),
                "{t}"
            );
        }
        // and the Linux wording is unchanged
        let f = doctor::outbound_to(&Down, None, doctor::Who::Server);
        assert!(
            f.1.ends_with("the daemon only connects outbound"),
            "{}",
            f.1
        );
    }

    #[cfg(windows)]
    #[test]
    fn the_real_calls_for_the_health_report_answer_on_windows() {
        let (avail, total) = sys::memory_mb().expect("GlobalMemoryStatusEx answers");
        assert!(
            total >= 512 && avail > 0 && avail <= total,
            "{avail} of {total}"
        );
        let up = sys::uptime_s().expect("GetTickCount64 answers");
        assert!(up < 3_650 * 86_400, "{up}");
        let local = std::env::var("LOCALAPPDATA").unwrap();
        let (free, size) = (
            sys::free_mb(&local).unwrap(),
            sys::total_mb(&local).unwrap(),
        );
        assert!(size >= free && size > 0, "{free} of {size}");
        // read only; the answer depends on this PC, so only that it is an answer is checked
        assert!(sys::reboot_pending().is_some(), "the registry answered");
    }
}
