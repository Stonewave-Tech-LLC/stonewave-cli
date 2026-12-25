//! The full-screen menu on a real pseudo-terminal: the real binary, a real terminal driver in between, keys typed as bytes. Unix only.
//!
//! One test walks the whole wizard for an agent whose key is in an environment variable (the way a server with a secret store has it): rooms
//! from a small Wave on the loopback address, the dry-run preview, a real `--once` test of the station with a stand-in for Claude Code, and
//! checks that no key is written anywhere and that the terminal is given back cleanly.
#![cfg(unix)]

mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::fd::FromRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const KEY: &str = "wak_0a1b2c3d-0000-4000-8000-000000000001_ptyTestKeyPtyTestKey";

struct Dir(PathBuf);

impl Dir {
    fn new(label: &str) -> Dir {
        static N: AtomicU32 = AtomicU32::new(0);
        let p = std::env::temp_dir().join(format!(
            "swpty-{label}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Dir(p)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

// ------------------------------------------------------------------ a small Wave

type Seen = Arc<Mutex<Vec<(String, String)>>>;

fn serve() -> (String, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen: Seen = Arc::new(Mutex::new(Vec::new()));
    let s2 = seen.clone();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let s = s2.clone();
            thread::spawn(move || handle(stream, s));
        }
    });
    (format!("http://127.0.0.1:{port}"), seen)
}

fn handle(mut stream: TcpStream, seen: Seen) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let (mut auth, mut len, mut line) = (String::new(), 0usize, String::new());
    loop {
        line.clear();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
            break;
        }
        let l = line.to_lowercase();
        if let Some(v) = l.strip_prefix("content-length:") {
            len = v.trim().parse().unwrap_or(0);
        }
        if l.starts_with("authorization:") {
            auth = line.split_once(':').unwrap().1.trim().to_owned();
        }
    }
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body).ok();
    let b: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
    let tool = b["params"]["name"].as_str().unwrap_or("").to_owned();
    seen.lock().unwrap().push((tool.clone(), auth));
    let data = match tool.as_str() {
        "inbox" => serde_json::json!({ "items": [], "next_seq": 1, "tasks": [], "stuck": [] }),
        "rooms" => {
            serde_json::json!({ "items": [{ "id": "room-1", "name": "Team room", "can_write": true }, { "id": "room-2", "name": "Sales", "can_write": true }] })
        }
        _ => serde_json::json!({ "ok": true }),
    };
    let out = serde_json::json!({ "jsonrpc": "2.0", "id": 1, "result": { "content": [{ "type": "text", "text": data.to_string() }] } }).to_string();
    let resp = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}",
        out.len()
    );
    let _ = stream.write_all(resp.as_bytes());
}

fn fake_claude(dir: &Path) {
    let p = dir.join("claude");
    // answers --version, takes `mcp add` and `mcp remove` (what connecting a Claude Code does), refuses everything else
    std::fs::write(&p, "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo '2.1.321 (Claude Code)'; exit 0; fi\nif [ \"$1\" = \"mcp\" ]; then exit 0; fi\nexit 1\n").unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    // a stand-in for the system's opener (xdg-open on Linux, open on macOS): writes the link it was given into a file next to it
    for name in ["xdg-open", "open"] {
        let o = dir.join(name);
        std::fs::write(
            &o,
            format!(
                "#!/bin/sh\nprintf '%s' \"$1\" > '{}/opened.txt'\n",
                dir.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&o, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

// ------------------------------------------------------------------ a terminal

struct Pty {
    master: std::fs::File,
    child: Child,
    seen: Vec<u8>,
    mark: usize,
}

const UP: &str = "\x1b[A";
const DOWN: &str = "\x1b[B";
const ENTER: &str = "\r";
const ESC: &str = "\x1b";
const CTRL_U: &str = "\x15";
const CTRL_C: &str = "\x03";
const F1: &str = "\x1bOP";
/// A word only the new home page shows (the frame of the list of areas).
const HOME: &str = "Bereiche";

fn is_root() -> bool {
    // SAFETY: geteuid has no arguments and cannot fail.
    unsafe { libc::geteuid() == 0 }
}

impl Pty {
    fn spawn(mut cmd: Command, rows: u16, cols: u16) -> Pty {
        let (mut master, mut slave) = (0, 0);
        let ws = libc::winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: plain libc calls on integers we own; the file descriptors are wrapped right away.
        let (master, slave) = unsafe {
            assert_eq!(
                libc::openpty(
                    &mut master,
                    &mut slave,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    // the pointer is `*mut` on macOS and `*const` on Linux; openpty does not write it
                    std::ptr::addr_of!(ws).cast_mut()
                ),
                0
            );
            (
                std::fs::File::from_raw_fd(master),
                std::fs::File::from_raw_fd(slave),
            )
        };
        cmd.stdin(Stdio::from(slave.try_clone().unwrap()))
            .stdout(Stdio::from(slave.try_clone().unwrap()))
            .stderr(Stdio::from(slave));
        // SAFETY: only async-signal-safe calls between fork and exec; the terminal becomes the child's controlling terminal.
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                libc::ioctl(0, libc::TIOCSCTTY as _, 0);
                Ok(())
            });
        }
        let child = cmd.spawn().unwrap();
        Pty {
            master,
            child,
            seen: Vec::new(),
            mark: 0,
        }
    }

    fn pump(&mut self, ms: i32) -> bool {
        use std::os::fd::AsRawFd;
        let mut p = libc::pollfd {
            fd: self.master.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one valid pollfd.
        let n = unsafe { libc::poll(&mut p, 1, ms) };
        if n <= 0 {
            return false;
        }
        let mut buf = [0u8; 8192];
        match self.master.read(&mut buf) {
            Ok(0) | Err(_) => false,
            Ok(n) => {
                self.seen.extend_from_slice(&buf[..n]);
                true
            }
        }
    }

    /// Waits until `needle` shows up in what the terminal received after the last match.
    fn expect(&mut self, needle: &str) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let text = String::from_utf8_lossy(&self.seen[self.mark..]).into_owned();
            if let Some(i) = text.find(needle) {
                self.mark += i + needle.len();
                return;
            }
            if Instant::now() > deadline {
                panic!(
                    "did not see {needle:?}; the terminal got:\n{}",
                    String::from_utf8_lossy(&self.seen[self.mark..])
                );
            }
            self.pump(100);
        }
    }

    fn send(&mut self, keys: &str) {
        self.master.write_all(keys.as_bytes()).unwrap();
        self.master.flush().unwrap();
        // a lone Escape must reach the program as its own key
        thread::sleep(Duration::from_millis(120));
    }

    /// Reads what is left, then waits for the end. Returns the exit code.
    fn finish(&mut self) -> Option<i32> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            while self.pump(20) {}
            if let Some(s) = self.child.try_wait().unwrap() {
                while self.pump(50) {}
                return s.code();
            }
            if Instant::now() > deadline {
                let _ = self.child.kill();
                panic!(
                    "the menu did not end; the terminal got:\n{}",
                    String::from_utf8_lossy(&self.seen[self.mark..])
                );
            }
        }
    }

    fn everything(&self) -> String {
        String::from_utf8_lossy(&self.seen).into_owned()
    }

    /// What is on the screen now, rebuilt from what the program drew: it draws a line with `ESC [ row ; 1 H text ESC [ 0 m ESC [ K`, clears
    /// with `ESC [ J` or `ESC [ 2 J`. No colour is drawn here (NO_COLOR), so what is left is text.
    fn screen(&mut self) -> Vec<String> {
        while self.pump(30) {}
        let text = String::from_utf8_lossy(&self.seen).into_owned();
        let mut rows: Vec<String> = Vec::new();
        let mut row = 0usize;
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            if c != '\x1b' {
                if row > 0 && c != '\r' && c != '\n' {
                    rows[row - 1].push(c);
                }
                continue;
            }
            let mut seq = String::new();
            if chars.peek() == Some(&'[') {
                chars.next();
                while let Some(&n) = chars.peek() {
                    chars.next();
                    seq.push(n);
                    if n.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            match seq.as_str() {
                "2J" => {
                    rows.clear();
                    row = 0;
                }
                "J" => rows.truncate(row),
                s if s.ends_with('H') => {
                    row = s
                        .split(';')
                        .next()
                        .and_then(|n| n.parse().ok())
                        .unwrap_or(0);
                    if row > 0 {
                        if rows.len() < row {
                            rows.resize(row, String::new());
                        }
                        rows[row - 1].clear();
                    }
                }
                _ => {}
            }
        }
        rows.iter().map(|l| l.trim_end().to_owned()).collect()
    }
}

fn menu(home: &Dir, bin: &Dir, wave: Option<&str>) -> Command {
    let mut c = common::stonewave();
    c.env_clear()
        .env(
            "PATH",
            // only the system's own folders after ours: no coding agent of whoever runs the tests is found by accident
            format!("{}:/usr/local/bin:/usr/bin:/bin", bin.0.display()),
        )
        .env("HOME", &home.0)
        .env("TERM", "xterm-256color")
        .env("NO_COLOR", "1")
        // the keychain of whoever runs the tests is never touched, and the start page is the same everywhere
        .env("STONEWAVE_KEYCHAIN", "off")
        .env("DEMO_KEY", KEY);
    if let Some(w) = wave {
        c.env("STONEWAVE_WAVE_URL", common::loopback(w));
    }
    c
}

/// A menu with nothing on this machine yet and Claude Code installed.
fn rig() -> (Dir, Dir) {
    let home = Dir::new("home");
    let bin = Dir::new("bin");
    fake_claude(&bin.0);
    (home, bin)
}

/// From the start page into "Agenten": the cursor is on "Agent hinzufügen", the first entry of that page.
fn open_agents(t: &mut Pty) {
    t.expect(HOME);
    // Übersicht, Konto, Dieser Computer, then Agenten
    for _ in 0..3 {
        t.send(DOWN);
    }
    t.send(ENTER);
    t.expect("Agenten auf diesem Computer");
}

// ------------------------------------------------------------------ the tests

#[test]
fn the_menu_opens_on_a_terminal_and_gives_it_back_on_q_and_on_ctrl_c() {
    if is_root() {
        eprintln!("skipped: the menu refuses to connect agents as root");
        return;
    }
    for quit in ["q", CTRL_C] {
        let (home, bin) = rig();
        let mut t = Pty::spawn(menu(&home, &bin, None), 40, 100);
        open_agents(&mut t);
        t.send(DOWN);
        t.send(DOWN); // "Agent hinzufügen", "Agent verbinden", then Status
        t.send(ENTER);
        t.expect("Status");
        t.expect("Claude Code"); // the status screen lists the engines
        t.send(ESC);
        t.expect("Beenden");
        // Esc goes back to the start page, which is where the menu ends
        t.send(ESC);
        t.expect(HOME);
        t.send(quit);
        assert_eq!(t.finish(), Some(0), "{quit:?}");
        let all = t.everything();
        assert!(all.contains("\x1b[?1049h"), "the full screen was taken");
        assert!(all.contains("\x1b[?1049l"), "and given back");
        assert!(all.contains("\x1b[?25h"), "with the cursor shown again");
    }
}

#[test]
fn plain_output_never_meets_a_menu() {
    let (home, bin) = rig();
    // not on a terminal: today's plain screen, one pass, nothing asked
    let out = menu(&home, &bin, None)
        .arg("agents")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && text.contains("Agenten auf diesem Computer"),
        "{text}"
    );
    assert!(!text.contains("\x1b[?1049h"));
    // on a terminal with --plain: the same
    let mut c = menu(&home, &bin, None);
    c.arg("--plain");
    let mut t = Pty::spawn(c, 40, 100);
    assert_eq!(t.finish(), Some(0));
    let all = t.everything();
    assert!(
        all.contains("Was möchtest du tun?")
            && all.contains("Werkzeug")
            && !all.contains("\x1b[?1049h"),
        "{all}"
    );
    // a terminal that cannot do it: the plain menu answers q
    let mut c = menu(&home, &bin, None);
    c.env("TERM", "dumb");
    let mut t = Pty::spawn(c, 40, 100);
    t.expect("Agenten auf diesem Computer");
    t.send("q\n");
    assert_eq!(t.finish(), Some(0));
    assert!(!t.everything().contains("\x1b[?1049h"));
}

#[test]
fn a_small_terminal_gets_the_plain_menu_instead_of_a_broken_screen() {
    let (home, bin) = rig();
    let mut t = Pty::spawn(menu(&home, &bin, None), 10, 40);
    t.expect("Agenten auf diesem Computer");
    t.send("q\n");
    assert_eq!(t.finish(), Some(0));
    assert!(!t.everything().contains("\x1b[?1049h"));
}

#[test]
fn the_whole_wizard_for_an_agent_whose_key_lives_in_the_environment() {
    if is_root() {
        eprintln!("skipped: the menu refuses to connect agents as root");
        return;
    }
    let (home, bin) = rig();
    let (wave, seen) = serve();
    let mut t = Pty::spawn(menu(&home, &bin, Some(&wave)), 40, 110);
    open_agents(&mut t);
    t.send(DOWN); // past "Agent hinzufügen" to "Agent verbinden"
    t.send(ENTER);
    t.expect("Wie kommt der Agent zu Wave?");
    t.send(DOWN);
    t.send(ENTER); // Mehr …
    t.expect("Auf einem Server mit Secret-Store");
    t.send(ENTER);
    t.expect("Welches Programm soll der Agent sein?");
    t.expect("gefunden (2.1.321");
    t.send(ENTER);
    t.expect("Wie heißt der Agent?");
    t.send(CTRL_U);
    t.send("demo");
    t.send(ENTER);
    t.expect("Wo liegt Wave?");
    t.send(ENTER); // the address from STONEWAVE_WAVE_URL
    t.expect("Woher kommt der Schlüssel?");
    t.send(CTRL_U);
    t.send("DEMO_KEY");
    t.expect("ist in dieser Shell gesetzt");
    t.send(ENTER);
    t.expect("Räumen soll der Agent geweckt werden");
    t.expect("Team room");
    // every room is chosen at first: take the second one out
    t.send(DOWN);
    t.send(" ");
    t.send(ENTER);
    t.expect("Der Arbeitsordner des Agenten");
    t.send(ENTER);
    t.expect("Die Grenzen jedes Weckrufs");
    t.send(ENTER);
    t.expect("Vorschau: was ein Weckruf starten würde");
    t.expect("environment variable DEMO_KEY of this process");
    t.send(ENTER);
    t.expect("Test: einmal in den Posteingang schauen");
    // the real test run: the terminal goes to the station for a moment and comes back
    t.send(ENTER);
    t.expect("Enter drücken, um zum Menü zurückzukehren");
    t.send(ENTER);
    t.expect("Dauerhaft starten?");
    t.expect("Start-Befehl");
    t.send(ENTER);
    t.expect("demo ist eingerichtet");
    t.send(ENTER);
    t.expect("Agenten auf diesem Computer");
    t.send("q"); // back to the start page
    t.expect(HOME);
    t.send("q");
    assert_eq!(t.finish(), Some(0));

    // what it left: the profile, no key anywhere, and Wave was asked with the key from the environment
    let profile = home.0.join(".config/wave/demo.profile.json");
    let text = std::fs::read_to_string(&profile).expect("the profile was saved");
    assert!(
        text.contains("\"key_env\": \"DEMO_KEY\"")
            && text.contains("room-1")
            && !text.contains("room-2"),
        "{text}"
    );
    assert!(!tree_contains(&home.0, KEY), "the key is written nowhere");
    assert!(!t.everything().contains(KEY), "and never shown");
    let s = seen.lock().unwrap();
    let tools: Vec<&str> = s.iter().map(|(t, _)| t.as_str()).collect();
    assert!(
        tools.contains(&"rooms") && tools.contains(&"inbox"),
        "{tools:?}"
    );
    assert!(
        s.iter().all(|(_, a)| *a == format!("Bearer {KEY}")),
        "{s:?}"
    );
}

fn tree_contains(dir: &Path, needle: &str) -> bool {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return false;
    };
    rd.flatten().any(|e| {
        let p = e.path();
        if p.is_dir() {
            tree_contains(&p, needle)
        } else {
            std::fs::read(&p).is_ok_and(|b| String::from_utf8_lossy(&b).contains(needle))
        }
    })
}

#[test]
fn the_main_screen_lists_an_agent_the_wizard_made_and_its_page_offers_what_fits() {
    if is_root() {
        return;
    }
    let (home, bin) = rig();
    // an agent that exists only as a profile, as the wizard leaves it
    let cfg = home.0.join(".config/wave");
    std::fs::create_dir_all(&cfg).unwrap();
    std::fs::write(
        cfg.join("demo.profile.json"),
        r#"{"version":1,"agent":"demo","engine":"claude-code","wave_url":"https://wave.example","key_env":"DEMO_KEY","launcher":[],"workdir":"/tmp/demo-work","rooms":["room-1"],"room_names":["Team room"]}"#,
    )
    .unwrap();
    let mut t = Pty::spawn(menu(&home, &bin, None), 40, 110);
    t.expect(HOME);
    t.expect("1 verbunden");
    for _ in 0..3 {
        t.send(DOWN); // Übersicht, Konto, Dieser Computer, Agenten
    }
    t.send(ENTER);
    t.expect("demo");
    t.expect("Umgebung DEMO_KEY");
    t.send(UP); // the cursor starts on "Agent hinzufügen", below the one agent
    t.send(ENTER);
    t.expect("Status der Station");
    t.expect("Station jetzt hier starten");
    t.expect("Dauerhaft starten");
    t.send(UP);
    t.send(ESC);
    t.send("q"); // back to the start page
    t.expect(HOME);
    t.send("q");
    assert_eq!(t.finish(), Some(0));
}

#[test]
fn a_term_or_hup_signal_gives_the_terminal_back() {
    if is_root() {
        return;
    }
    for sig in [libc::SIGTERM, libc::SIGHUP] {
        let (home, bin) = rig();
        let mut t = Pty::spawn(menu(&home, &bin, None), 40, 100);
        t.expect(HOME);
        // SAFETY: a plain kill of the child this test started.
        unsafe {
            libc::kill(t.child.id() as i32, sig);
        }
        assert_eq!(t.finish(), Some(0), "signal {sig}");
        let all = t.everything();
        assert!(
            all.contains("\x1b[?1049l") && all.contains("\x1b[?25h"),
            "signal {sig}: the screen was not given back"
        );
    }
}

#[test]
fn the_wave_address_is_offered_when_nothing_is_known_and_the_first_agent_can_go_on() {
    if is_root() {
        return;
    }
    let (home, bin) = rig();
    let mut t = Pty::spawn(menu(&home, &bin, None), 40, 110);
    open_agents(&mut t);
    t.send(DOWN); // past "Agent hinzufügen" to "Agent verbinden"
    t.send(ENTER);
    t.expect("Wie kommt der Agent zu Wave?");
    t.send(DOWN);
    t.send(ENTER); // Mehr …
    t.expect("Auf einem Server mit Secret-Store");
    t.send(ENTER);
    t.expect("Welches Programm soll der Agent sein?");
    t.send(ENTER);
    t.expect("Wie heißt der Agent?");
    t.send(ENTER);
    t.expect("Wo liegt Wave?");
    t.expect("https://wave-dev.preview.stonewavetech.com");
    t.send(CTRL_C);
    assert_eq!(t.finish(), Some(0));
}

// ------------------------------------------------------------------ the simple way, with a small account and a small Wave on one address

type Bodies = Arc<Mutex<Vec<(String, String)>>>;

fn serve_account() -> (String, Bodies) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let bodies: Bodies = Arc::new(Mutex::new(Vec::new()));
    let (u2, b2) = (url.clone(), bodies.clone());
    let polls = Arc::new(Mutex::new(0u32));
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (u, b, p) = (u2.clone(), b2.clone(), polls.clone());
            thread::spawn(move || handle_account(stream, &u, b, p));
        }
    });
    (url, bodies)
}

fn handle_account(mut stream: TcpStream, url: &str, bodies: Bodies, polls: Arc<Mutex<u32>>) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let (mut len, mut line, mut first) = (0usize, String::new(), String::new());
    loop {
        line.clear();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
            break;
        }
        if first.is_empty() {
            first = line.clone();
        }
        if let Some(v) = line.to_lowercase().strip_prefix("content-length:") {
            len = v.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body).ok();
    let body = String::from_utf8_lossy(&body).into_owned();
    let path = first.split_whitespace().nth(1).unwrap_or("").to_owned();
    bodies.lock().unwrap().push((path.clone(), body.clone()));
    let (status, out) = match path.as_str() {
        "/v1/device/code" => (
            200,
            format!(
                r#"{{"device_code":"abcdefghijklmnopqrstuvwxyz0123456789ABCDEFG","user_code":"WAVE-7K4Q-X2MP","verification_uri":"{url}/link","expires_in":600,"interval":1,"words":["amber","river","cedar","fox"]}}"#
            ),
        ),
        "/v1/device/token" => {
            let mut n = polls.lock().unwrap();
            *n += 1;
            if *n < 2 {
                (400, r#"{"error":"authorization_pending"}"#.to_owned())
            } else {
                (
                    200,
                    format!(
                        r#"{{"access_token":"aaaaaaaaaaaaaaaa.bbbbbbbbbbbbbbbbb.cccccccccccccc","token_type":"Bearer","expires_in":900,"scope":"agent:connect","company":"acme","company_name":"Example Co","team":"ops","team_name":"Ops","agent":"ops-bot","agent_name":"Ops Bot","engine":"claude-code","wave_url":"{url}"}}"#
                    ),
                )
            }
        }
        "/v1/agent-connect/mint" => (
            201,
            format!(
                r#"{{"key":"{KEY}","agent":{{"id":"11111111-2222-4333-8444-555555555555","key":"ops-bot","name":"Ops Bot"}},"team":{{"key":"ops","name":"Ops"}},"company":"acme","expires_at":"2099-02-20T10:00:00Z"}}"#
            ),
        ),
        _ => {
            // Wave's MCP: the rooms
            let b: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
            let data = match b["params"]["name"].as_str().unwrap_or("") {
                "rooms" => {
                    serde_json::json!({ "items": [{ "id": "room-1", "name": "Team room", "can_write": true }, { "id": "room-2", "name": "Sales", "can_write": true }] })
                }
                "inbox" => {
                    serde_json::json!({ "items": [], "next_seq": 1, "tasks": [], "stuck": [] })
                }
                _ => serde_json::json!({ "ok": true }),
            };
            (
                200,
                serde_json::json!({ "jsonrpc": "2.0", "id": 1, "result": { "content": [{ "type": "text", "text": data.to_string() }] } }).to_string(),
            )
        }
    };
    let resp = format!(
        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}",
        out.len()
    );
    let _ = stream.write_all(resp.as_bytes());
}

#[test]
fn the_simple_way_opens_the_browser_and_connects_an_agent_without_asking_for_a_name() {
    if is_root() {
        return;
    }
    let (home, bin) = rig();
    let (url, bodies) = serve_account();
    let mut c = menu(&home, &bin, None);
    c.env("DISPLAY", ":0")
        .env("STONEWAVE_ACCOUNT_URL", common::loopback(&url));
    let mut t = Pty::spawn(c, 40, 110);
    open_agents(&mut t);
    t.send(DOWN); // past "Agent hinzufügen" to "Agent verbinden"
    t.send(ENTER);
    t.expect("Wie kommt der Agent zu Wave?");
    t.expect("Neuen Agenten anmelden");
    t.send(ENTER);
    t.expect("Agent mit Wave verbinden");
    t.expect("Claude Code (2.1.321");
    t.send(ENTER);
    // the real sign-in runs in the terminal: German, the code and the four words stay as the safeguard, the browser is opened
    t.expect("Im Browser anmelden");
    t.expect("WAVE-7K4Q-X2MP");
    t.expect("amber · river · cedar · fox");
    t.expect("Dein Browser ist offen. Gib dort den Code ein.");
    t.expect("Schlüssel gespeichert");
    // a sign-in that worked: the menu comes straight back, no waiting for Enter
    // the name is the one Wave made, read back; "Später" is the default
    t.expect("Verbunden: ops-bot");
    t.send(ENTER);
    t.expect("Agenten auf diesem Computer");
    t.expect("ops-bot");
    t.expect("ops-bot ist verbunden");
    t.send("q"); // back to the start page
    t.expect(HOME);
    t.send("q");
    assert_eq!(t.finish(), Some(0));

    assert_eq!(
        std::fs::read_to_string(bin.0.join("opened.txt")).unwrap(),
        format!("{url}/link"),
        "the browser was sent to the account's own page"
    );
    let b = bodies.lock().unwrap();
    let start = b.iter().find(|(p, _)| p == "/v1/device/code").unwrap();
    assert!(start.1.contains(r#""engine":"claude-code""#), "{}", start.1);
    assert!(
        !start.1.contains("agent_name"),
        "no name was suggested or asked: {}",
        start.1
    );
    let cfg = home.0.join(".config/wave");
    assert!(cfg.join("ops-bot.key").exists() && cfg.join("ops-bot.json").exists());
    assert!(!t.everything().contains(KEY), "the key is never shown");
}

// ------------------------------------------------------------------ the home page

/// The screen as it stands, one line per row, without the empty rows at the end.
fn shown(t: &mut Pty) -> String {
    let mut rows = t.screen();
    while rows.last().is_some_and(String::is_empty) {
        rows.pop();
    }
    rows.join("\n")
}

/// Waits until the home page is on the screen and `gone` is not: the overlay's frame also holds the page's words, so the words alone do not
/// say that a key was handled.
fn home_without(t: &mut Pty, gone: &str) {
    for _ in 0..100 {
        let s = shown(t);
        if s.contains(HOME) && !s.contains(gone) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!(
        "`{gone}` is still on the screen:
{}",
        shown(t)
    );
}

/// THE REAL-TERMINAL PROOF of the home page: the real binary on a real pseudo-terminal, keys typed as bytes (arrows, Enter, Esc, `/`, text, `?`, F1,
/// `q`), and what is on the screen checked after each step. It is not a run in Windows Terminal or on a real Mac.
#[test]
fn the_home_page_is_driven_with_real_keys_on_a_real_terminal() {
    if is_root() {
        eprintln!("skipped: as root the menu shows only the computer's own area");
        return;
    }
    let (home, bin) = rig();
    let mut t = Pty::spawn(menu(&home, &bin, None), 30, 100);
    t.expect(HOME);
    t.expect("q beenden");
    let start = shown(&mut t);
    for word in [
        "Übersicht",
        "Konto",
        "Dieser Computer",
        "Agenten",
        "Wave",
        "kommt",
        "Das kannst du tun",
    ] {
        assert!(start.contains(word), "{word} in:\n{start}");
    }
    assert!(
        start.contains("› Übersicht"),
        "the cursor starts on the overview:\n{start}"
    );
    assert!(
        start.contains("↑↓ wählen   Enter öffnen   / suchen   ? Hilfe   q beenden"),
        "{start}"
    );
    assert!(
        start.contains("○ nicht angemeldet"),
        "the state is a symbol and a word:\n{start}"
    );
    // a Linux server has no Apps, Elara or Time; a Mac and a PC have
    if cfg!(target_os = "linux") {
        assert!(
            !start.contains("Elara") && !start.contains("Apps"),
            "{start}"
        );
    } else {
        assert!(start.contains("Elara") && start.contains("Apps"), "{start}");
    }

    // arrows: two steps down is "Dieser Computer", and the right-hand side follows without a key
    t.send(DOWN);
    t.send(DOWN);
    t.expect("Dieser Computer ──");
    assert!(shown(&mut t).contains("› Dieser Computer"));
    let computer = shown(&mut t);
    assert!(computer.contains("Als Befehl: stonewave"), "{computer}");

    // Enter opens the area, Esc is one step back
    t.send(ENTER);
    t.expect(if cfg!(target_os = "linux") {
        "Zugang sperren …"
    } else {
        "Server-Befehle sind für Linux-Server"
    });
    t.send(ESC);
    t.expect(HOME);
    assert!(shown(&mut t).contains("› Dieser Computer"));
    t.send(DOWN);
    t.send(ENTER);
    t.expect("Agenten auf diesem Computer");
    t.send(ESC);
    t.expect(HOME);

    // the search: `/`, then "upd", and the twin command on the right, over a dimmed page
    t.send("/");
    t.expect("Suchen");
    t.send("upd");
    t.expect("upd_");
    let search = shown(&mut t);
    assert!(search.contains("stonewave update --check"), "{search}");
    assert!(search.contains("Nach Programm-Updates suchen"), "{search}");
    // "Übersicht" is plain on the home page, so a faint run that holds it is a page cell dimmed by the overlay
    let all = t.everything();
    assert!(
        all.split("\x1b[2m").skip(1).any(|run| run
            .split("\x1b[22m")
            .next()
            .is_some_and(|r| r.contains("Übersicht"))),
        "the page behind the search is dimmed (faint without colour)"
    );
    t.send(ESC);
    home_without(&mut t, "Suchen");

    // the help: `?`, and F1 as well
    t.send("?");
    t.expect("Hilfe · Startseite");
    let help = shown(&mut t);
    assert!(
        help.contains("Menü beenden") && help.contains("Esc schließt die Hilfe"),
        "{help}"
    );
    t.send(ESC);
    home_without(&mut t, "Hilfe · Startseite");
    t.send(F1);
    t.expect("Hilfe · Startseite");
    t.send(ESC);
    home_without(&mut t, "Hilfe · Startseite");

    // q quits on the home page, and the terminal is given back
    t.send("q");
    assert_eq!(t.finish(), Some(0));
    let all = t.everything();
    assert!(
        all.contains("\x1b[?1049h") && all.contains("\x1b[?1049l"),
        "the full screen was taken and given back"
    );
    assert!(all.contains("\x1b[?25h"), "with the cursor shown again");
    assert!(!all.contains('\x07'), "never a bell");
    assert!(
        !all.contains("\x1b[38;") && !all.contains("\x1b[48;"),
        "NO_COLOR: no colour code at all"
    );
    if std::env::var_os("STONEWAVE_PRINT_SCREENS").is_some() {
        eprintln!("=== home (100x30) ===\n{start}\n=== search ===\n{search}\n=== help ===\n{help}");
    }
}

#[test]
fn a_narrow_terminal_gets_one_list_and_english_speaks_english() {
    if is_root() {
        return;
    }
    let (home, bin) = rig();
    let mut c = menu(&home, &bin, None);
    c.arg("--lang").arg("en");
    let mut t = Pty::spawn(c, 16, 60);
    t.expect("Areas");
    let list = shown(&mut t);
    assert!(!list.contains('┬'), "one list, no second pane:\n{list}");
    assert!(
        list.contains("signed out") || list.contains("not signed in"),
        "{list}"
    );
    assert!(list.contains("select") && list.contains("quit"), "{list}");
    assert!(list.lines().all(|l| l.chars().count() <= 60), "{list}");
    // Enter opens the detail as a page; Esc is one step back
    t.send(DOWN);
    t.send(ENTER);
    t.expect("Esc back");
    t.send(ESC);
    t.expect("Areas");
    // the search and the help speak English too
    t.send("/");
    t.expect("Search");
    t.send(ESC);
    t.expect("Areas");
    t.send("?");
    t.expect("Help · Home");
    t.send(ESC);
    t.expect("Areas");
    t.send("q");
    assert_eq!(t.finish(), Some(0));
}

#[test]
fn the_home_page_opens_each_area_and_esc_comes_back_in_one_step() {
    if is_root() {
        eprintln!("skipped: as root the menu shows only the server area");
        return;
    }
    let (home, bin) = rig();
    let mut t = Pty::spawn(menu(&home, &bin, None), 36, 100);
    t.expect(HOME);
    // (what only the page of the area at that row shows: the right-hand side of the home page says the same sentences, so the keys of the
    // page are what proves it was opened); Übersicht, Konto, Dieser Computer, Agenten, Wave, then the rest
    let linux = cfg!(target_os = "linux");
    let coming = "Esc zurück";
    let mut areas = vec![
        "Enter ausführen",
        "Dieser Computer hat keinen Schlüsselbund",
        if linux {
            "Zugang sperren …"
        } else {
            "Server-Befehle sind für Linux-Server"
        },
        "Agenten auf diesem Computer",
        "In Wave öffnen",
        coming,
    ];
    if !linux {
        areas.extend([coming, coming, coming]);
    }
    for (i, sentence) in areas.iter().enumerate() {
        if i > 0 {
            t.send(DOWN);
        }
        t.send(ENTER);
        t.expect(sentence);
        t.send(ESC);
        t.expect(HOME);
    }
    // every area was entered and left; the home page is where it was
    t.send("q");
    assert_eq!(t.finish(), Some(0));
}

#[test]
fn the_server_area_shows_updates_and_logs_as_pages_that_only_read() {
    if is_root() {
        eprintln!("skipped: as root the menu shows only the server area");
        return;
    }
    let (home, bin) = rig();
    let mut t = Pty::spawn(menu(&home, &bin, None), 36, 100);
    t.expect(HOME);
    t.send(DOWN);
    t.send(DOWN);
    t.send(ENTER); // Dieser Computer
    // Not on Linux the server commands have nothing to look at: the area is one calm sentence, no list, no command, and Esc goes back.
    if !cfg!(target_os = "linux") {
        t.expect("Server-Befehle sind für Linux-Server");
        let page = shown(&mut t);
        assert!(page.contains("hier verbindest du Agenten"), "{page}");
        for not in ["Gesundheit", "Updates", "Logs", "Ergebnis", "{"] {
            assert!(!page.contains(not), "{not} in {page}");
        }
        assert!(page.contains("Esc oder q zurück"), "{page}");
        t.send(ENTER); // nothing to press: the page stays (the screen does not change, so there is nothing new to wait for)
        let again = shown(&mut t);
        assert!(
            again.contains("Server-Befehle sind für Linux-Server"),
            "{again}"
        );
        t.send(ESC);
        t.expect(HOME);
        t.send("q");
        assert_eq!(t.finish(), Some(0));
        return;
    }
    t.expect("Gesundheit");
    let area = shown(&mut t);
    for row in ["Updates", "Logs"] {
        assert!(area.contains(row), "{row} in {area}");
    }
    // Updates: the third entry; the page is made from the real command (on a machine without apt it says "nicht geprüft")
    t.send(DOWN);
    t.send(DOWN);
    t.expect("stonewave server updates");
    t.send(ENTER);
    t.expect("Updates dieses Servers");
    t.expect("Neustart");
    let updates = shown(&mut t);
    assert!(!updates.contains("Fehler:"), "{updates}");
    // Enter on a result goes back one step (no dead end)
    t.send(ENTER);
    t.expect("stonewave server updates");
    // Logs: the next entry; with the right it lists errors, without it says one sentence
    t.send(DOWN);
    t.expect("stonewave server logs");
    t.send(ENTER);
    t.expect("Logs · Fehler");
    let logs = shown(&mut t);
    assert!(
        logs.contains("nicht lesbar") || logs.contains("Journal") || logs.contains(":"),
        "{logs}"
    );
    t.send(ESC);
    t.expect("stonewave server logs");
    t.send(ESC);
    t.expect(HOME);
    t.send("q");
    assert_eq!(t.finish(), Some(0));
    if std::env::var_os("STONEWAVE_PRINT_SCREENS").is_some() {
        eprintln!("=== updates page ===\n{updates}\n=== logs page ===\n{logs}");
    }
}
