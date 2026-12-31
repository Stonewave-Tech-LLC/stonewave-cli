//! The report of `doctor`, against made-up computers: nothing here reads the machine the tests run on, starts an agent program or asks a
//! keychain.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use super::*;
use crate::agent::exec::fake::Fake as FakeExec;
use crate::agent::key::testdir::TempDir;
use crate::agent::testkit::{FakeHttp, Shared, reply};
use crate::agent::vault::VaultError;
use crate::connect::Http;
use crate::pc_doctor::WinVersion;

const NOW: i64 = 1_798_200_000;
const GB: u64 = 1024;

// ------------------------------------------------------------------ a made-up computer

struct Pc {
    os: Os,
    files: HashMap<&'static str, String>,
    cmds: HashMap<&'static str, String>,
    env: HashMap<&'static str, String>,
    free_mb: Option<u64>,
    total_mb: Option<u64>,
    restart: Option<bool>,
    server_time: Option<i64>,
    reachable: bool,
}

impl Probe for Pc {
    fn read(&self, path: &str) -> Option<String> {
        self.files.get(path).cloned()
    }
    fn exists(&self, path: &str) -> bool {
        self.files.contains_key(path)
    }
    fn run(&self, cmd: &str, args: &[&str]) -> Option<String> {
        self.cmds
            .get(format!("{cmd} {}", args.join(" ")).as_str())
            .cloned()
    }
    fn connect(&self, _: &str, _: u16) -> std::result::Result<Duration, String> {
        if self.reachable {
            Ok(Duration::from_millis(23))
        } else {
            Err("timed out".into())
        }
    }
    fn env(&self, name: &str) -> Option<String> {
        self.env.get(name).cloned()
    }
    fn windows_version(&self) -> Option<WinVersion> {
        (self.os == Os::Windows).then_some(WinVersion {
            major: 10,
            minor: 0,
            build: 26200,
        })
    }
    fn cpu_arch(&self) -> String {
        "x86_64".into()
    }
    fn system_file_exists(&self, _: &str) -> Option<bool> {
        Some(true)
    }
    fn free_mb(&self, _: &str) -> Option<u64> {
        self.free_mb
    }
    fn total_mb(&self, _: &str) -> Option<u64> {
        self.total_mb
    }
    fn reboot_pending(&self) -> Option<bool> {
        self.restart
    }
    fn now_secs(&self) -> u64 {
        NOW as u64
    }
    fn server_time(&self, _: &str) -> Option<i64> {
        self.server_time
    }
}

fn pc(os: Os) -> Pc {
    Pc {
        os,
        files: HashMap::new(),
        cmds: HashMap::new(),
        env: HashMap::from([(
            "LOCALAPPDATA",
            "C:\\Users\\someone\\AppData\\Local".to_owned(),
        )]),
        free_mb: Some(400 * GB),
        total_mb: Some(931 * GB),
        restart: Some(false),
        server_time: Some(NOW),
        reachable: true,
    }
}

fn df(total_mb: u64, free_mb: u64) -> String {
    format!(
        "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/disk {} 0 {} 1% /\n",
        total_mb * 1024,
        free_mb * 1024
    )
}

fn server() -> Pc {
    let mut s = pc(Os::Linux);
    s.env.clear();
    s.files = HashMap::from([
        (
            "/etc/os-release",
            "PRETTY_NAME=\"Ubuntu 24.04.1 LTS\"\nID=ubuntu\nVERSION_ID=\"24.04\"\n".to_owned(),
        ),
        ("/etc/debian_version", "trixie/sid".to_owned()),
        ("/proc/self/status", "Uid:\t0\t0\t0\t0\n".to_owned()),
        ("/run/systemd/system", String::new()),
        ("/usr/sbin/sshd", String::new()),
    ]);
    s.cmds = HashMap::from([
        ("uname -m", "x86_64".to_owned()),
        ("/usr/sbin/sshd -V", "OpenSSH_9.6p1".to_owned()),
        (
            "timedatectl show -p NTPSynchronized --value",
            "yes".to_owned(),
        ),
        ("df -Pk /var", df(80 * GB, 60 * GB)),
    ]);
    s
}

fn mac() -> Pc {
    let mut m = pc(Os::Mac);
    m.env = HashMap::from([("HOME", "/Users/someone".to_owned())]);
    m.files.insert(
        "/System/Library/CoreServices/SystemVersion.plist",
        "<plist><dict>\n<key>ProductVersion</key>\n<string>15.5</string>\n</dict></plist>"
            .to_owned(),
    );
    m.cmds
        .insert("df -Pk /Users/someone", df(460 * GB, 200 * GB));
    m
}

#[derive(Default)]
struct MemoryVault {
    info: Option<String>,
    broken: bool,
}

impl Vault for MemoryVault {
    fn get(&self, name: &str) -> std::result::Result<Option<String>, VaultError> {
        // doctor reads the plain facts of the sign-in and nothing else
        assert_eq!(name, "info");
        if self.broken {
            return Err(VaultError("no keychain".into()));
        }
        Ok(self.info.clone())
    }
    fn set(&self, _: &str, _: &str) -> std::result::Result<(), VaultError> {
        panic!("doctor never writes");
    }
    fn delete(&self, _: &str) -> std::result::Result<(), VaultError> {
        panic!("doctor never deletes");
    }
}

fn signed_in(expires_at: &str) -> MemoryVault {
    MemoryVault {
        info: Some(
            json!({"account": "https://account.test", "wave": "https://wave.test", "person": "Someone Private",
                   "company": "Private Company", "expires_at": expires_at, "renewable": false})
            .to_string(),
        ),
        broken: false,
    }
}

/// Everything a report is made from, apart from the probe.
struct World {
    exec: FakeExec,
    vault: MemoryVault,
    home: TempDir,
    dirs: Dirs,
    replies: Rc<FakeHttp>,
    /// What an agent program answers, by `program args`.
    answers: HashMap<&'static str, Ran>,
    started: RefCell<Vec<String>>,
    root: bool,
}

fn world(programs: &[&str]) -> World {
    let home = TempDir::new("checkup");
    let dirs = Dirs::under(home.path());
    World {
        exec: FakeExec::new(programs),
        vault: MemoryVault::default(),
        home,
        dirs,
        replies: Rc::new(FakeHttp::new(Vec::new())),
        answers: HashMap::new(),
        started: RefCell::new(Vec::new()),
        root: false,
    }
}

impl World {
    fn with<T>(&self, probe: &Pc, f: impl FnOnce(&Env<'_>) -> T) -> T {
        let http = |_: &Account| -> Box<dyn Http> { Box::new(Shared(Rc::clone(&self.replies))) };
        let run = |program: &Path, args: &[&str], _: Duration| -> Option<Ran> {
            let name = program.file_name().unwrap().to_string_lossy().into_owned();
            let line = format!("{name} {}", args.join(" "));
            self.started.borrow_mut().push(line.clone());
            self.answers.get(line.as_str()).cloned()
        };
        f(&Env {
            os: probe.os.clone(),
            probe,
            exec: &self.exec,
            vault: &self.vault,
            dirs: Some(&self.dirs),
            http_for: &http,
            run: &run,
            root: self.root,
            exe: None,
        })
    }

    fn report(&self, probe: &Pc) -> Vec<Item> {
        self.with(probe, collect)
    }

    fn answer(&mut self, line: &'static str, code: i32, stdout: &str, stderr: &str) {
        self.answers.insert(
            line,
            Ran {
                code: Some(code),
                stdout: stdout.into(),
                stderr: stderr.into(),
            },
        );
    }

    /// Both programs have a status command and are signed in.
    fn signed_in_programs(&mut self) {
        self.answer("claude auth --help", 0, CLAUDE_HELP, "");
        self.answer("claude auth status", 0, r#"{"loggedIn": true}"#, "");
        self.answer("codex login --help", 0, CODEX_HELP, "");
        self.answer("codex login status", 0, "", "Logged in using ChatGPT\n");
    }

    /// A connected agent `ada` with a key file and the `wave` entry of its engine, and no wake service.
    fn agent(&self) -> State {
        std::fs::create_dir_all(&self.dirs.config).unwrap();
        std::fs::create_dir_all(&self.dirs.state).unwrap();
        std::fs::create_dir_all(self.dirs.home.join(".grok")).unwrap();
        std::fs::write(self.dirs.grok_config(), "[mcp_servers.wave]\n").unwrap();
        let mut st = state::sample("ada");
        st.service = None;
        st.wake_log = None;
        st.save(&self.dirs.state_file("ada")).unwrap();
        let key = self.dirs.key_file("ada");
        std::fs::write(&key, "wak_test-key-for-the-made-up-agent\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        st
    }

    fn wave_says(&mut self, status: u16, body: &str) {
        self.replies = Rc::new(FakeHttp::new(vec![reply(status, body)]));
    }
}

const CLAUDE_HELP: &str = "Usage: claude auth [options] [command]\n\nCommands:\n  login [options]   Sign in\n  status [options]  Show authentication status\n";
const CODEX_HELP: &str = "Manage login\n\nUsage: codex login [OPTIONS] [COMMAND]\n\nCommands:\n  status  Show login status\n  help    Print help\n";

const STATUS_OK: &str = r#"{"agent":{"id":"11111111-2222-4333-8444-555555555555","key":"ada","name":"Ada"},"team":{"key":"ops","name":"Ops"},"company":"acme","engine":"grok","key_expires_at":"2027-02-20T10:00:00Z","last_seen_at":null,"last_session":null}"#;

fn get<'a>(items: &'a [Item], id: &str) -> &'a Item {
    items
        .iter()
        .find(|i| i.id == id)
        .unwrap_or_else(|| panic!("no row {id}: {:?}", ids(items)))
}

fn ids(items: &[Item]) -> Vec<&str> {
    items.iter().map(|i| i.id.as_str()).collect()
}

fn problem(i: &Item) -> &str {
    &i.advice.as_ref().expect("advice").problem.en
}

// ------------------------------------------------------------------ the rule for the disk

#[test]
fn a_volume_is_red_below_5_gb_whatever_its_size() {
    for total in [None, Some(8 * GB), Some(40 * GB), Some(931 * GB)] {
        assert_eq!(disk_level(0, total), Some(Level::Fail), "{total:?}");
        assert_eq!(
            disk_level(5 * GB - 1, total),
            Some(Level::Fail),
            "{total:?}"
        );
        assert_ne!(disk_level(5 * GB, total), Some(Level::Fail), "{total:?}");
    }
}

#[test]
fn a_large_volume_is_yellow_below_50_gb() {
    let total = Some(931 * GB);
    assert_eq!(disk_level(5 * GB, total), Some(Level::Warn));
    assert_eq!(disk_level(22 * GB, total), Some(Level::Warn));
    assert_eq!(disk_level(50 * GB - 1, total), Some(Level::Warn));
    assert_eq!(disk_level(50 * GB, total), Some(Level::Ok));
    // at 500 GB a tenth is exactly the cap
    assert_eq!(disk_level(50 * GB - 1, Some(500 * GB)), Some(Level::Warn));
    assert_eq!(disk_level(50 * GB, Some(500 * GB)), Some(Level::Ok));
}

#[test]
fn a_small_volume_is_yellow_below_a_tenth_of_it() {
    let total = Some(100 * GB);
    assert_eq!(disk_level(10 * GB, total), Some(Level::Ok));
    assert_eq!(disk_level(10 * GB - 1, total), Some(Level::Warn));
    // 40 GB: a tenth is 4 GB, so the red rule is reached first
    assert_eq!(disk_level(5 * GB, Some(40 * GB)), Some(Level::Ok));
    assert_eq!(disk_level(5 * GB - 1, Some(40 * GB)), Some(Level::Fail));
}

#[test]
fn without_the_size_only_what_holds_for_every_volume_is_said() {
    for total in [None, Some(0)] {
        assert_eq!(disk_level(50 * GB, total), Some(Level::Ok));
        assert_eq!(disk_level(50 * GB - 1, total), None);
        assert_eq!(disk_level(5 * GB - 1, total), Some(Level::Fail));
    }
}

#[test]
fn the_row_of_the_disk_says_what_is_wrong_and_what_helps() {
    let w = world(&[]);
    let mut p = pc(Os::Windows);
    p.free_mb = Some(22 * GB);
    let items = w.report(&p);
    let disk = get(&items, "disk");
    assert_eq!(disk.level, Level::Warn);
    assert_eq!(disk.detail.en, "only 22528 MB free on C:");
    assert_eq!(disk.detail.de, "nur 22528 MB frei auf C:");
    assert_eq!(problem(disk), "Only 22 GB of 931 GB are free on C:.");
    assert_eq!(
        disk.advice.as_ref().unwrap().help.en,
        "Free up space under Settings > System > Storage, or move large files to another drive."
    );
    assert!(passed(&items), "yellow is not a failure");

    p.free_mb = Some(3 * GB + 512);
    let items = w.report(&p);
    assert_eq!(get(&items, "disk").level, Level::Fail);
    assert!(
        problem(get(&items, "disk")).starts_with("Only 3.5 GB are free on C:"),
        "{}",
        problem(get(&items, "disk"))
    );
    assert!(!passed(&items));

    p.free_mb = None;
    let items = w.report(&p);
    let disk = get(&items, "disk");
    assert_eq!((disk.level, disk.unknown), (Level::Warn, true));

    p.free_mb = Some(22 * GB);
    p.total_mb = None;
    let items = w.report(&p);
    let disk = get(&items, "disk");
    assert_eq!((disk.level, disk.unknown), (Level::Info, true));
}

#[test]
fn the_disk_of_a_server_is_var_and_of_a_mac_the_home_volume() {
    let w = world(&[]);
    let mut s = server();
    s.cmds.insert("df -Pk /var", df(931 * GB, 22 * GB));
    let items = w.report(&s);
    assert_eq!(get(&items, "disk").level, Level::Warn);
    assert_eq!(get(&items, "disk").detail.en, "only 22528 MB free on /var");

    let mut m = mac();
    m.cmds.insert("df -Pk /Users/someone", df(460 * GB, 4 * GB));
    let items = w.report(&m);
    let disk = get(&items, "disk");
    assert_eq!(disk.level, Level::Fail);
    assert_eq!(
        disk.detail.en,
        "only 4096 MB free on the volume of your home folder"
    );
    // no path of the home folder anywhere
    assert!(!to_json("h", &m.os, &items).contains("someone"));
}

// ------------------------------------------------------------------ the groups

#[test]
fn every_system_has_the_same_four_groups_in_the_same_order() {
    for probe in [server(), pc(Os::Windows), mac()] {
        let items = world(&[]).report(&probe);
        let mut groups: Vec<Group> = items.iter().map(|i| i.group).collect();
        groups.dedup();
        assert_eq!(
            groups,
            [Group::Machine, Group::Connection, Group::Agents, Group::Cli],
            "{:?}",
            probe.os
        );
        for id in [
            "disk",
            "reboot_required",
            "clock",
            "account",
            "wave",
            "agent_claude_code",
            "agent_codex",
            "agent_grok",
            "wave_agents",
            "cli_version",
            "cli_path",
        ] {
            get(&items, id);
        }
    }
}

#[test]
fn the_ids_of_each_system() {
    let w = world(&[]);
    let agents_and_cli = [
        "agent_claude_code",
        "agent_codex",
        "agent_grok",
        "wave_agents",
        "cli_version",
        "cli_path",
    ];
    let with = |first: &[&'static str], last: &[&'static str]| -> Vec<&'static str> {
        first
            .iter()
            .copied()
            .chain(agents_and_cli)
            .chain(last.iter().copied())
            .collect()
    };
    assert_eq!(
        ids(&w.report(&pc(Os::Windows))),
        with(
            &[
                "os",
                "arch",
                "curl",
                "disk",
                "reboot_required",
                "clock",
                "outbound",
                "account",
                "wave",
                "connected",
                "task"
            ],
            &[]
        )
    );
    assert_eq!(
        ids(&w.report(&mac())),
        with(
            &[
                "os",
                "arch",
                "disk",
                "reboot_required",
                "clock",
                "outbound",
                "account",
                "wave"
            ],
            &[]
        )
    );
    assert_eq!(
        ids(&w.report(&server())),
        with(
            &[
                "os",
                "arch",
                "root",
                "systemd",
                "openssh",
                "firewall",
                "disk",
                "reboot_required",
                "clock",
                "outbound",
                "account",
                "wave"
            ],
            &["existing"]
        )
    );
}

#[test]
fn a_pending_restart_is_yellow_and_an_unknown_one_is_not_fine() {
    let w = world(&[]);
    let mut p = pc(Os::Windows);
    p.restart = Some(true);
    assert_eq!(get(&w.report(&p), "reboot_required").level, Level::Warn);
    p.restart = None;
    let items = w.report(&p);
    let r = get(&items, "reboot_required");
    assert_eq!((r.level, r.unknown), (Level::Info, true));
    // a Mac has no way to tell
    let items = w.report(&mac());
    assert!(get(&items, "reboot_required").unknown);

    let mut s = server();
    assert_eq!(get(&w.report(&s), "reboot_required").level, Level::Ok);
    s.files.insert("/run/reboot-required", String::new());
    assert_eq!(get(&w.report(&s), "reboot_required").level, Level::Warn);
    let mut other = server();
    other.files.remove("/etc/debian_version");
    assert!(get(&w.report(&other), "reboot_required").unknown);
}

#[test]
fn a_clock_that_differs_by_more_than_two_minutes_is_yellow() {
    let w = world(&[]);
    for mut p in [pc(Os::Windows), mac()] {
        for (offset, level) in [
            (0, Level::Ok),
            (120, Level::Ok),
            (-120, Level::Ok),
            (121, Level::Warn),
            (-3600, Level::Warn),
        ] {
            p.server_time = Some(NOW - offset);
            assert_eq!(get(&w.report(&p), "clock").level, level, "{offset}");
        }
        p.server_time = None;
        let items = w.report(&p);
        assert_eq!(get(&items, "clock").level, Level::Info);
        assert!(get(&items, "clock").unknown);
    }
}

#[test]
fn the_date_of_a_response_is_read() {
    let headers = "HTTP/1.1 200 Connection established\r\ndate: Thu, 01 Jan 1970 00:00:05 GMT\r\n\r\n\
                   HTTP/2 404\r\nDate: Fri, 25 Dec 2026 10:11:12 GMT\r\nserver: x\r\n";
    assert_eq!(
        parse_date_header(headers),
        crate::agent::timefmt::parse_iso("2026-12-25T10:11:12Z")
    );
    for bad in ["", "Date: yesterday", "Date: Fri, 25 Foo 2026 10:11:12 GMT"] {
        assert_eq!(parse_date_header(bad), None, "{bad}");
    }
}

#[test]
fn the_account_says_signed_in_out_expired_or_unknown_and_no_names() {
    let mut w = world(&[]);
    let account = |w: &World| {
        let items = w.report(&pc(Os::Windows));
        let json = to_json("h", &Os::Windows, &items);
        assert!(!json.contains("Private"), "{json}");
        let a = get(&items, "account").clone();
        (a.level, a.unknown)
    };
    assert_eq!(account(&w), (Level::Info, false));
    w.vault = signed_in("2099-01-01T00:00:00Z");
    assert_eq!(account(&w), (Level::Ok, false));
    w.vault = signed_in("2001-01-01T00:00:00Z");
    assert_eq!(account(&w), (Level::Warn, false));
    w.vault = MemoryVault {
        info: None,
        broken: true,
    };
    assert_eq!(account(&w), (Level::Info, true));
}

#[test]
fn wave_is_asked_where_the_sign_in_or_an_agent_says_it_is() {
    let mut w = world(&[]);
    let mut p = pc(Os::Windows);
    let items = w.report(&p);
    assert!(get(&items, "wave").unknown, "no address known");
    w.vault = signed_in("2099-01-01T00:00:00Z");
    let items = w.report(&p);
    assert_eq!(get(&items, "wave").level, Level::Ok);
    assert_eq!(
        get(&items, "wave").detail.en,
        "wave.test:443 reachable (23 ms)"
    );
    p.reachable = false;
    let items = w.report(&p);
    assert_eq!(get(&items, "wave").level, Level::Warn);
    assert_eq!(
        problem(get(&items, "wave")),
        "Wave at wave.test:443 cannot be reached from this computer."
    );
    p.env
        .insert("STONEWAVE_WAVE_URL", "http://127.0.0.1:9".into());
    let items = w.report(&p);
    assert!(get(&items, "wave").detail.en.starts_with("127.0.0.1:9 "));
}

// ------------------------------------------------------------------ the agent programs

#[test]
fn a_program_is_signed_in_or_not_as_its_own_status_command_says() {
    let mut w = world(&["claude", "codex", "grok"]);
    w.signed_in_programs();
    let items = w.report(&pc(Os::Windows));
    for id in ["agent_claude_code", "agent_codex"] {
        assert_eq!(get(&items, id).level, Level::Ok, "{id}");
        assert_eq!(get(&items, id).facts["signed_in"], true, "{id}");
    }
    assert_eq!(
        get(&items, "agent_claude_code").detail.en,
        "installed · signed in · not connected to Wave"
    );
    assert_eq!(get(&items, "agent_grok").level, Level::Info);
    assert_eq!(get(&items, "agent_grok").facts["installed"], true);
    // nothing but the help and the status of the two programs was ever started
    assert_eq!(
        *w.started.borrow(),
        [
            "claude auth --help",
            "claude auth status",
            "codex login --help",
            "codex login status"
        ]
    );

    w.answer("claude auth status", 1, r#"{"loggedIn": false}"#, "");
    w.answer("codex login status", 1, "", "Not logged in\n");
    let items = w.report(&pc(Os::Windows));
    for (id, command) in [
        ("agent_claude_code", "Sign in with `claude auth login`."),
        ("agent_codex", "Sign in with `codex login`."),
    ] {
        assert_eq!(get(&items, id).level, Level::Warn, "{id}");
        assert_eq!(get(&items, id).advice.as_ref().unwrap().help.en, command);
    }
}

#[test]
fn what_a_program_does_not_say_is_unknown_never_fine() {
    let cases: [(i32, &str, &str); 4] = [
        (0, "", ""),
        (0, "You are fine.", ""),
        (1, "", "Error checking login status: no file"),
        (0, "{\"loggedIn\": \"yes\"}", ""),
    ];
    for (code, stdout, stderr) in cases {
        let mut w = world(&["claude", "codex"]);
        w.answer("claude auth --help", 0, CLAUDE_HELP, "");
        w.answer("codex login --help", 0, CODEX_HELP, "");
        w.answer("claude auth status", code, stdout, stderr);
        w.answer("codex login status", code, stdout, stderr);
        let items = w.report(&pc(Os::Windows));
        for id in ["agent_claude_code", "agent_codex"] {
            let i = get(&items, id);
            assert_eq!((i.level, i.unknown), (Level::Info, true), "{id} {stdout}");
            assert!(i.facts["signed_in"].is_null());
        }
    }
    // the status command takes too long
    let mut w = world(&["claude"]);
    w.answer("claude auth --help", 0, CLAUDE_HELP, "");
    let items = w.report(&pc(Os::Windows));
    assert!(get(&items, "agent_claude_code").unknown);
}

#[test]
fn without_a_status_command_in_the_help_nothing_else_is_started() {
    // an old program could take `auth status` as a prompt, or `login status` as a sign-in
    for help in [
        "Usage: claude [options] [prompt]\n\n  status of your work\n",
        "Usage: claude auth [options]\n\nCommands:\n  login\n",
        "",
    ] {
        let mut w = world(&["claude", "codex"]);
        w.answer("claude auth --help", 0, help, "");
        w.answer(
            "codex login --help",
            2,
            help,
            "error: unrecognized subcommand",
        );
        let items = w.report(&pc(Os::Windows));
        assert!(get(&items, "agent_claude_code").unknown);
        assert!(get(&items, "agent_codex").unknown);
        assert_eq!(
            *w.started.borrow(),
            ["claude auth --help", "codex login --help"]
        );
    }
}

#[test]
fn nothing_is_started_for_a_program_that_is_not_there_or_as_root() {
    let w = world(&[]);
    let items = w.report(&pc(Os::Windows));
    assert_eq!(get(&items, "agent_claude_code").facts["installed"], false);
    assert!(w.started.borrow().is_empty());

    let mut w = world(&["claude", "codex"]);
    w.signed_in_programs();
    w.agent();
    w.root = true;
    let items = w.report(&server());
    assert!(w.started.borrow().is_empty());
    assert!(get(&items, "agent_claude_code").unknown);
    assert!(get(&items, "wave_agents").unknown);
    assert!(!ids(&items).iter().any(|i| i.starts_with("wave_agent:")));
}

// ------------------------------------------------------------------ the connected agents

#[test]
fn a_connected_agent_with_an_accepted_key_is_fine_and_its_last_wake_up_is_unknown_without_a_record()
{
    let mut w = world(&["grok"]);
    w.agent();
    w.wave_says(200, STATUS_OK);
    let items = w.report(&pc(Os::Windows));
    let a = get(&items, "wave_agent:ada");
    assert_eq!(a.level, Level::Ok, "{a:?}");
    assert_eq!(
        a.detail.en,
        "Grok Build · key accepted by Wave · does not wake up by itself · last wake-up unknown"
    );
    assert_eq!(a.facts["key"], "accepted");
    assert!(a.facts["last_wake_age_s"].is_null());
    assert_eq!(
        get(&items, "agent_grok").detail.en,
        "installed · connected to Wave as ada"
    );
    // the key went to Wave and nowhere else
    let seen = w.replies.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].url, "https://wave.test/v1/agent-connect/status");
    let json = to_json("h", &Os::Windows, &items);
    assert!(!json.contains("wak_"), "{json}");
    assert!(!json.contains(&*w.home.path().to_string_lossy()), "{json}");
}

#[test]
fn the_last_wake_up_is_a_recorded_run_or_news_in_the_wake_log() {
    let mut w = world(&[]);
    let mut st = w.agent();
    std::fs::write(
        station_run::paths(&w.dirs, "ada").state,
        json!({"runs": [NOW - 7200, NOW - 600]}).to_string(),
    )
    .unwrap();
    w.wave_says(200, STATUS_OK);
    let items = w.report(&pc(Os::Windows));
    let a = get(&items, "wave_agent:ada");
    assert_eq!(a.facts["last_wake_age_s"], 600);
    assert!(a.detail.en.ends_with("last wake-up 10 min ago"), "{a:?}");

    let log = w.dirs.wake_log("ada");
    st.wake_log = Some(log.to_string_lossy().into_owned());
    std::fs::write(&log, "fleet: ops | someone | seq 4 | entry 1 | hello\n\n").unwrap();
    assert!(news_written(&log).is_some());
    // the service's own lines are not a wake-up: their time is not one
    std::fs::write(&log, "fleet: cannot read the inbox: no answer\n").unwrap();
    assert_eq!(news_written(&log), None);
    // a log of exactly the length a new connect cuts to says nothing about when it was written
    std::fs::write(&log, "fleet: ops | a | b\n".repeat(station::LOG_LINES)).unwrap();
    assert_eq!(news_written(&log), None);
    assert_eq!(news_written(Path::new("/no/such/log")), None);
}

#[test]
fn what_is_wrong_with_a_connected_agent_is_one_yellow_row() {
    let row = |w: &World| {
        let items = w.report(&pc(Os::Windows));
        get(&items, "wave_agent:ada").clone()
    };
    let mut w = world(&["grok"]);
    w.agent();
    w.wave_says(401, r#"{"error":"unauthorized"}"#);
    let a = row(&w);
    assert_eq!((a.level, a.code), (Level::Warn, Some("agent_key_refused")));
    assert_eq!(problem(&a), "Wave no longer accepts the key of agent ada.");

    w.replies = Rc::new(FakeHttp::new(vec![Err(
        crate::connect::ConnectError::Network("timed out".into()),
    )]));
    let a = row(&w);
    assert_eq!((a.level, a.unknown), (Level::Info, true));
    assert_eq!(a.facts["key"], "unknown");

    std::fs::remove_file(w.dirs.key_file("ada")).unwrap();
    let a = row(&w);
    assert_eq!((a.level, a.code), (Level::Warn, Some("agent_key_missing")));

    let mut w = world(&["grok"]);
    w.agent();
    std::fs::write(w.dirs.grok_config(), "").unwrap();
    w.wave_says(200, STATUS_OK);
    assert_eq!(row(&w).code, Some("agent_entry_missing"));

    // an entry for another Wave is not the agent's
    let elsewhere = "[mcp_servers.wave]\nurl = \"https://wave.other.test/mcp\"\n";
    std::fs::write(w.dirs.grok_config(), elsewhere).unwrap();
    w.wave_says(200, STATUS_OK);
    let a = row(&w);
    assert_eq!(
        (a.level, a.code),
        (Level::Warn, Some("agent_entry_elsewhere"))
    );

    // Claude Code whose settings cannot be read: the entry is not known, so the row is not green
    let mut w = world(&["claude"]);
    let mut st = w.agent();
    st.engine = "claude-code".into();
    st.save(&w.dirs.state_file("ada")).unwrap();
    w.wave_says(200, STATUS_OK);
    let a = row(&w);
    assert_eq!((a.level, a.unknown), (Level::Info, true), "{a:?}");
    assert_eq!(a.code, Some("agent_entry_unknown"));
    assert!(a.detail.en.contains("`wave` entry"), "{a:?}");

    // a wake service that was set up and is gone
    let mut w = world(&[]);
    let mut st = w.agent();
    st.service = state::sample("ada").service;
    st.save(&w.dirs.state_file("ada")).unwrap();
    w.wave_says(200, STATUS_OK);
    let a = row(&w);
    assert_eq!((a.level, a.code), (Level::Warn, Some("agent_service_down")));
}

// ------------------------------------------------------------------ the programs of a connected agent

/// A wake service of `ada` that is set up and running, whose unit starts a made-up Node.js in `tools` below the made-up home.
fn wake_service(w: &World) -> PathBuf {
    let tools = w.home.path().join("tools");
    std::fs::create_dir_all(&tools).unwrap();
    let node = tools.join("node");
    std::fs::write(&node, "made up").unwrap();
    let node_s = node.to_string_lossy().into_owned();
    let unit = station::systemd_unit(&station::Unit {
        agent: "ada",
        node: &node_s,
        script: "/cfg/wave/fleet-watch.mjs",
        mcp_url: "https://wave.test/mcp",
        key_file: "/cfg/wave/ada.key",
        log: "/state/wave/ada.wake.log",
    });
    let file = w.home.path().join("stonewave-wave-ada.service");
    std::fs::write(&file, unit).unwrap();
    let mut st = State::load(&w.dirs.state_file("ada")).unwrap();
    st.service = state::sample("ada").service;
    st.service.as_mut().unwrap().files = vec![file.to_string_lossy().into_owned()];
    st.save(&w.dirs.state_file("ada")).unwrap();
    tools
}

fn connected(programs: &[&str]) -> World {
    let mut w = world(programs);
    w.agent();
    w.wave_says(200, STATUS_OK);
    w
}

fn connected_with_service(programs: &[&str]) -> (World, PathBuf) {
    let w = connected(programs);
    let tools = wake_service(&w);
    (w, tools)
}

fn ada(w: &World) -> Item {
    let items = w.report(&pc(Os::Linux));
    get(&items, "wave_agent:ada").clone()
}

fn says(a: &Item, level: Level, code: &str) {
    assert_eq!((a.level, a.code), (level, Some(code)), "{a:?}");
}

#[test]
fn a_program_on_the_path_or_only_where_the_wake_service_looks_is_fine() {
    let (w, _) = connected_with_service(&["grok"]);
    let a = ada(&w);
    says(&a, Level::Ok, "agent_ok");
    assert!(!a.detail.en.contains("wake up"), "{a:?}");

    // not on the PATH, but next to the program the service starts
    let (w, tools) = connected_with_service(&[]);
    std::fs::write(tools.join("grok"), "made up").unwrap();
    says(&ada(&w), Level::Ok, "agent_ok");
}

#[test]
fn a_program_that_is_not_installed_is_yellow_with_or_without_a_wake_service() {
    let with = connected_with_service(&[]).0;
    let without = connected(&[]);
    for w in [with, without] {
        let a = ada(&w);
        says(&a, Level::Warn, "agent_program_missing");
        let advice = a.advice.as_ref().unwrap();
        assert_eq!(
            advice.problem.de,
            "Grok Build ist auf diesem PC nicht installiert. Dieser Agent kann hier nicht arbeiten."
        );
        assert_eq!(
            advice.problem.en,
            "Grok Build is not installed on this PC. This agent cannot work here."
        );
        assert!(
            advice
                .help
                .en
                .contains("`stonewave agent disconnect --agent ada`"),
            "{advice:?}"
        );
        assert!(a.detail.de.contains("Programm nicht installiert"));
        assert_eq!(a.facts["program_missing"], "grok");
    }
}

#[test]
fn an_installed_program_without_a_wake_service_is_green_and_says_it_does_not_wake_by_itself() {
    let w = connected(&["grok"]);
    let a = ada(&w);
    says(&a, Level::Ok, "agent_ok");
    assert!(a.detail.en.contains("does not wake up by itself"), "{a:?}");
    assert!(a.detail.de.contains("wacht nicht von selbst auf"), "{a:?}");
    // a station that runs wakes it
    let mut w = w;
    w.wave_says(200, STATUS_OK);
    let lock = station_run::Lock::acquire(&station_run::paths(&w.dirs, "ada").lock).unwrap();
    assert!(!ada(&w).detail.en.contains("by itself"));
    drop(lock);
}

#[test]
fn an_agent_of_another_kind_is_not_judged() {
    let w = connected(&[]);
    let mut st = State::load(&w.dirs.state_file("ada")).unwrap();
    st.engine = "other".into();
    st.save(&w.dirs.state_file("ada")).unwrap();
    let a = ada(&w);
    says(&a, Level::Ok, "agent_ok");
    assert!(!a.detail.en.contains("by itself"), "{a:?}");
}

#[test]
fn a_wake_service_whose_own_program_is_gone_cannot_wake() {
    let (w, tools) = connected_with_service(&["grok"]);
    std::fs::remove_file(tools.join("node")).unwrap();
    let a = ada(&w);
    says(&a, Level::Warn, "agent_wake_program_missing");
    assert!(a.detail.en.contains("cannot wake up, program is missing"));
    assert!(problem(&a).contains("Node.js"), "{a:?}");
}

#[test]
fn when_what_the_wake_service_uses_cannot_be_told_the_row_is_unknown() {
    for programs in [&[][..], &["grok"][..]] {
        let (w, _) = connected_with_service(programs);
        std::fs::write(
            w.home.path().join("stonewave-wave-ada.service"),
            "[Service]\n",
        )
        .unwrap();
        let a = ada(&w);
        says(&a, Level::Info, "agent_program_unknown");
        assert!(a.unknown);
        assert!(a.detail.en.contains("unknown whether its program is there"));
    }
}

// ------------------------------------------------------------------ this program

#[test]
fn the_cli_says_its_version_and_whether_the_name_starts_it() {
    let w = world(&[]);
    let items = w.report(&pc(Os::Windows));
    assert_eq!(get(&items, "cli_version").facts["version"], crate::VERSION);
    assert_eq!(get(&items, "cli_path").code, Some("path_missing"));

    let t = TempDir::new("path");
    let (mine, other) = (t.path().join("a"), t.path().join("b"));
    std::fs::write(&mine, "a").unwrap();
    std::fs::write(&other, "b").unwrap();
    for (found, level) in [(&mine, Level::Ok), (&other, Level::Warn)] {
        let mut w = world(&[]);
        w.exec.present = vec![("stonewave".to_owned(), found.clone())];
        let got = w.with(&pc(Os::Windows), |env| {
            let env = Env {
                exe: Some(mine.clone()),
                os: env.os.clone(),
                ..*env
            };
            on_path(&env).0
        });
        assert_eq!(got, level);
    }
}

// ------------------------------------------------------------------ the sentences

fn one_sentence(t: &str) {
    assert!(t.ends_with('.'), "no full stop: {t}");
    let inner = &t[..t.len() - 1];
    for end in [". ", "! ", "? ", "; "] {
        assert!(!inner.contains(end), "more than one sentence: {t}");
    }
}

#[test]
fn every_code_that_can_be_yellow_or_red_has_one_sentence_for_the_problem_and_one_for_help() {
    let facts = json!({"free_mb": 3000, "total_mb": 953_000, "volume": "C:", "system": "windows", "offset_s": -600,
        "address": "wave.test:443", "program": "codex", "agent": "ada", "engine": "grok", "days_left": 3,
        "name": "Fedora 41", "arch": "riscv64"});
    let codes = [
        "disk_low",
        "disk_critical",
        "disk_unknown",
        "restart_pending",
        "clock_off",
        "account_expired",
        "wave_unreachable",
        "program_signed_out",
        "agent_key_missing",
        "agent_key_unreadable",
        "agent_key_refused",
        "agent_key_expired",
        "agent_entry_missing",
        "agent_entry_elsewhere",
        "agent_service_down",
        "agent_wake_program_missing",
        "agent_inbox_failing",
        "agent_key_exposed",
        "agent_key_expiring",
        "path_other",
        "os_not_linux",
        "os_untested",
        "os_old_windows",
        "os_unknown",
        "arch_unsupported",
        "arch_unknown",
        "systemd_missing",
        "agent_ssh_port_taken",
        "agent_ssh_down",
        "agent_ssh_still_on",
        "openssh_missing",
        "openssh_old",
        "openssh_unknown",
        "clock_unsynced",
        "clock_sync_unknown",
        "outbound_blocked",
        "outbound_proxy",
        "outbound_relay",
        "curl_missing",
        "curl_unknown",
        "task_missing",
        "task_address",
        "task_not_enabled",
        "task_down",
    ];
    for code in codes {
        for system in ["windows", "macos", "linux"] {
            let mut f = facts.clone();
            f["system"] = json!(system);
            let a = advice_for(code, &f).unwrap_or_else(|| panic!("no advice for {code}"));
            for t in [&a.problem.en, &a.problem.de, &a.help.en, &a.help.de] {
                one_sentence(t);
            }
            assert_ne!(a.problem.en, a.problem.de, "{code}");
            assert_ne!(a.help.en, a.help.de, "{code}");
        }
    }
    assert_eq!(advice_for("disk_ok", &facts), None);
    assert_eq!(advice_for("no_such_code", &facts), None);
}

/// Made-up computers on which as much as possible is wrong.
fn bad_computers() -> Vec<(World, Pc)> {
    let mut out = Vec::new();
    let mut w = world(&["claude", "codex"]);
    w.signed_in_programs();
    w.answer("claude auth status", 1, r#"{"loggedIn": false}"#, "");
    w.vault = signed_in("2001-01-01T00:00:00Z");
    w.agent();
    w.wave_says(401, "{}");
    let mut p = pc(Os::Windows);
    p.free_mb = Some(GB);
    p.restart = Some(true);
    p.server_time = Some(NOW - 900);
    p.reachable = false;
    out.push((w, p));

    let mut s = server();
    s.files.remove("/run/systemd/system");
    s.files.remove("/usr/sbin/sshd");
    s.files
        .insert("/etc/os-release", "ID=fedora\nVERSION_ID=41\n".into());
    s.cmds.insert("uname -m", "riscv64".into());
    s.cmds.remove("df -Pk /var");
    s.cmds
        .insert("timedatectl show -p NTPSynchronized --value", "no".into());
    s.reachable = false;
    out.push((world(&[]), s));

    let mut m = mac();
    m.cmds.insert("df -Pk /Users/someone", df(460 * GB, GB));
    m.server_time = Some(NOW + 900);
    m.reachable = false;
    out.push((world(&[]), m));
    out
}

#[test]
fn every_yellow_or_red_row_has_its_two_sentences_and_unknown_is_never_green() {
    let mut seen = 0;
    for (w, p) in bad_computers() {
        for i in w.report(&p) {
            if needs_advice(i.level) {
                let a = i
                    .advice
                    .as_ref()
                    .unwrap_or_else(|| panic!("{}: {i:?}", i.id));
                one_sentence(&a.problem.en);
                one_sentence(&a.problem.de);
                one_sentence(&a.help.en);
                one_sentence(&a.help.de);
                seen += 1;
            } else {
                assert!(i.advice.is_none(), "{i:?}");
            }
            if i.unknown {
                assert_ne!(i.level, Level::Ok, "{i:?}");
            }
            assert!(!i.detail.en.is_empty() && !i.detail.de.is_empty(), "{i:?}");
            // a row made here is said from its code, never as the bare code
            assert_ne!(Some(i.detail.en.as_str()), i.code, "{i:?}");
        }
    }
    assert!(seen >= 16, "{seen}");
}

// ------------------------------------------------------------------ JSON

/// The keys and ids agents already rely on. They stay; new ones may only be added.
#[test]
fn the_json_keeps_the_keys_and_ids_it_had() {
    let old: [(Pc, &[&str]); 3] = [
        (
            server(),
            &[
                "os", "arch", "root", "systemd", "openssh", "clock", "outbound", "disk",
                "firewall", "existing",
            ],
        ),
        (
            pc(Os::Windows),
            &[
                "os",
                "arch",
                "curl",
                "outbound",
                "disk",
                "connected",
                "task",
            ],
        ),
        (mac(), &[]),
    ];
    for (probe, old_ids) in old {
        let w = world(&[]);
        let items = w.report(&probe);
        let j = to_json("srv \"1\"", &probe.os, &items);
        assert!(!j.contains('\n') && !j.contains('\u{1b}'), "{j}");
        assert!(
            j.starts_with(
                r#"{"schema":"stonewave.doctor/1","host":"srv \"1\"","passed":true,"checks":[{"id":"os","level":""#
            ),
            "{j}"
        );
        let tail = match probe.os {
            Os::Linux => r#""applicable":true}"#.to_owned(),
            ref os => format!(r#""applicable":true,"os":"{}"}}"#, os.name()),
        };
        assert!(j.ends_with(&tail), "{j}");
        let v: Value = serde_json::from_str(&j).unwrap();
        let checks = v["checks"].as_array().unwrap();
        assert_eq!(checks.len(), items.len());
        for c in checks {
            for k in ["id", "level", "detail"] {
                assert!(c[k].as_str().is_some_and(|s| !s.is_empty()), "{k}: {c}");
            }
            assert!(
                ["ok", "warn", "fail", "info"].contains(&c["level"].as_str().unwrap()),
                "{c}"
            );
            assert!(
                ["machine", "connection", "agents", "cli"].contains(&c["group"].as_str().unwrap()),
                "{c}"
            );
        }
        for id in old_ids {
            assert!(checks.iter().any(|c| c["id"] == *id), "{id} is gone: {j}");
        }
    }
}

#[test]
fn the_json_carries_code_problem_and_help_in_english_only() {
    let w = world(&[]);
    let mut p = pc(Os::Windows);
    p.free_mb = Some(22 * GB);
    let items = w.report(&p);
    let v: Value = serde_json::from_str(&to_json("h", &p.os, &items)).unwrap();
    let disk = v["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "disk")
        .unwrap();
    assert_eq!(disk["code"], "disk_low");
    assert_eq!(disk["facts"]["free_mb"], 22 * GB);
    assert_eq!(disk["problem"], "Only 22 GB of 931 GB are free on C:.");
    assert!(disk["help"].as_str().unwrap().starts_with("Free up space"));
    assert!(disk.get("unknown").is_none());
    let j = v.to_string();
    for german in ["frei auf", "Nur noch", "Schaffe", "noch nicht"] {
        assert!(!j.contains(german), "{german}: {j}");
    }
    // what a menu needs to say it in German is all there
    let again = advice_for("disk_low", &disk["facts"]).unwrap();
    assert_eq!(
        again.problem.de,
        "Nur noch 22 GB von 931 GB sind frei auf C:."
    );
}

// ------------------------------------------------------------------ screen

#[test]
fn the_screen_has_four_headings_and_is_german_or_english() {
    let w = world(&[]);
    let items = w.report(&pc(Os::Windows));
    let de = plain_screen("pc-1", &items, Lang::De, &Os::Windows);
    let en = plain_screen("pc-1", &items, Lang::En, &Os::Windows);
    for t in [
        "Dieser Rechner · Windows-PC",
        "Nur lesen",
        "\n    Rechner\n",
        "\n    Verbindung\n",
        "\n    Agenten\n",
        "\n    Stonewave CLI\n",
        "Verbindung zu Stonewave",
        "noch nicht verbunden",
    ] {
        assert!(de.contains(t), "{t}: {de}");
    }
    for t in [
        "This computer · Windows PC",
        "Read only",
        "\n    This machine\n",
        "\n    Connection\n",
        "\n    Agents\n",
        "not connected yet",
    ] {
        assert!(en.contains(t), "{t}: {en}");
    }
    assert!(
        !de.contains("Outbound") && !en.contains("Verbindung"),
        "{de}{en}"
    );
    let server_de = plain_screen("web-01", &w.report(&server()), Lang::De, &Os::Linux);
    assert!(server_de.contains("Prüfe web-01"), "{server_de}");
    let mac_en = plain_screen("m", &w.report(&mac()), Lang::En, &Os::Mac);
    assert!(mac_en.contains("This computer · Mac"), "{mac_en}");
}

#[test]
fn the_german_screen_of_a_broken_computer_has_no_english_sentence() {
    let english = [
        "not ",
        " free",
        "unknown",
        "needs",
        "synchronized",
        "running",
        "reachable",
        "Only ",
        "Read only",
        "signed",
        "installed",
        "restart",
        "key accepted",
        "key refused",
        "wake-up",
        "certificates",
        "proxy is set",
        "daemon",
    ];
    for (w, p) in bad_computers() {
        let items = w.report(&p);
        let de = plain_screen("web-01", &items, Lang::De, &p.os);
        for bad in english {
            assert!(!de.contains(bad), "`{bad}` in the German screen\n{de}");
        }
    }
}

#[test]
fn a_yellow_row_shows_the_problem_and_under_it_what_helps() {
    let w = world(&[]);
    let mut p = pc(Os::Windows);
    p.free_mb = Some(22 * GB);
    let en = plain_screen("h", &w.report(&p), Lang::En, &Os::Windows);
    let lines: Vec<&str> = en.lines().collect();
    let at = lines
        .iter()
        .position(|l| l.contains("Only 22 GB of 931 GB are free on C:."))
        .unwrap_or_else(|| panic!("{en}"));
    assert!(lines[at].contains("◆ Disk"), "{en}");
    assert!(
        lines[at + 1].trim_start().starts_with("→ Free up space"),
        "{en}"
    );
}

#[test]
fn the_closing_line_never_says_all_good_when_something_is_yellow_or_unknown() {
    let m = ColorMode::None;
    let w = world(&[]);
    let mut p = pc(Os::Windows);
    let mut signed = world(&[]);
    signed.vault = signed_in("2099-01-01T00:00:00Z");
    let line =
        |w: &World, p: &Pc, lang| verdict_line(m, &w.report(p), lang, &p.os).trim().to_owned();
    assert_eq!(line(&signed, &p, Lang::De), "✓ Alles in Ordnung");
    assert_eq!(line(&signed, &p, Lang::En), "✓ All good");
    // not signed in and no agent: the address of Wave is not known
    assert_eq!(line(&w, &p, Lang::En), "? Nothing wrong found · 1 unknown");
    assert_eq!(
        line(&w, &p, Lang::De),
        "? Nichts Auffälliges gefunden · 1 unbekannt"
    );
    p.free_mb = Some(22 * GB);
    assert_eq!(line(&signed, &p, Lang::En), "◆ 1 to look at");
    assert_eq!(line(&signed, &p, Lang::De), "◆ 1 zum Ansehen");
    p.free_mb = Some(GB);
    assert_eq!(line(&signed, &p, Lang::En), "✗ Not ready · 1 check failed");
    let s = server();
    let en = line(&signed, &s, Lang::En);
    assert_eq!(en, "✓ Ready to connect");
}

#[test]
fn an_unknown_row_has_a_question_mark() {
    let w = world(&[]);
    let mut p = pc(Os::Windows);
    p.restart = None;
    let en = plain_screen("h", &w.report(&p), Lang::En, &Os::Windows);
    assert!(
        en.contains("? Restart") && en.contains("unknown (Windows did not say"),
        "{en}"
    );
}

#[test]
fn the_real_runner_ends_a_program_that_does_not_answer() {
    #[cfg(windows)]
    let (program, args): (&str, &[&str]) = ("ping", &["-n", "30", "127.0.0.1"]);
    #[cfg(not(windows))]
    let (program, args): (&str, &[&str]) = ("sleep", &["30"]);
    let started = std::time::Instant::now();
    assert_eq!(
        run_program(Path::new(program), args, Duration::from_millis(500)),
        None
    );
    assert!(started.elapsed() < Duration::from_secs(15));
}
