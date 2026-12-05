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

/// The account only: a PC has no `server.json` with a relay address yet.
fn outbound(p: &dyn Probe) -> Finding {
    outbound_to(p, None)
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

/// All checks of a PC, in the order they are shown: id, English label, German label, check. No root, systemd, OpenSSH, clock or firewall
/// check: they do not mean anything on a PC.
pub const PC_CHECKS: [Def; 6] = [
    ("os", "System", "System", os),
    ("arch", "CPU", "CPU", arch),
    ("curl", "curl", "curl", curl),
    ("outbound", "Outbound", "Verbindung zu Stonewave", outbound),
    ("disk", "Disk", "Festplatte", disk),
    ("connected", "Connected", "Verbunden", connected),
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

    #[cfg(windows)]
    pub fn free_mb(path: &str) -> Option<u64> {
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
        (ok != 0).then_some(free_to_caller / (1024 * 1024))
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
        assert_eq!(ids, ["os", "arch", "curl", "outbound", "disk", "connected"]);
        assert!(doctor::passed(&checks));
        for id in ["os", "arch", "curl", "outbound", "disk"] {
            assert_eq!(get(&checks, id).level, Level::Ok, "{id}");
        }
        assert_eq!(get(&checks, "connected").level, Level::Info);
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
        assert_eq!(items.len(), 6);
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
}
