//! `stonewave daemon` on a Windows PC, with the real binary and a made-up relay on this machine (never a live host).
//!
//! The daemon runs in PC mode there: it keeps its files and its log under `%LOCALAPPDATA%\stonewave\`, which the test points at a folder of
//! its own. No scheduled task is made and nothing outside that folder is touched.
#![cfg(windows)]

mod common;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// A folder of this test, removed again at the end.
struct Dir(PathBuf);

impl Dir {
    fn new(label: &str) -> Dir {
        let p = std::env::temp_dir().join(format!(
            "stonewave-pc-daemon-{label}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Dir(p)
    }
    fn server(&self) -> PathBuf {
        self.0.join("stonewave").join("server")
    }
    fn log(&self) -> PathBuf {
        self.0.join("stonewave").join("logs").join("stonewaved.log")
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The key (a fixed seed made up for this test) and the identity of a PC whose relay is `relay`.
fn enrol(dir: &Dir, relay: &str) {
    let server = dir.server();
    std::fs::create_dir_all(&server).unwrap();
    std::fs::write(
        server.join("server.key"),
        "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc\n",
    )
    .unwrap();
    std::fs::write(
        server.join("server.json"),
        format!(
            r#"{{"server_ref":"11111111-1111-4111-8111-111111111111.22222222-2222-4222-8222-222222222222","relay":"{relay}","company":"Acme","name":"test-pc"}}"#
        ),
    )
    .unwrap();
}

/// A relay on this machine that answers every request with `status` and `body`, and counts the connections.
struct Relay {
    url: String,
    seen: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
}

impl Relay {
    fn start(status: &'static str, body: &'static str) -> Relay {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = common::loopback(&format!("http://{}", listener.local_addr().unwrap()));
        listener.set_nonblocking(true).unwrap();
        let (seen, stop) = (
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicBool::new(false)),
        );
        let (s2, st2) = (seen.clone(), stop.clone());
        std::thread::spawn(move || {
            while !st2.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut conn, _)) => {
                        s2.fetch_add(1, Ordering::SeqCst);
                        let _ = conn.set_nonblocking(false);
                        let _ = conn.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut buf = [0u8; 4096];
                        let _ = conn.read(&mut buf);
                        let _ = write!(
                            conn,
                            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(20)),
                }
            }
        });
        Relay { url, seen, stop }
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn daemon(dir: &Dir) -> Child {
    common::stonewave()
        .arg("daemon")
        .env("LOCALAPPDATA", &dir.0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("the daemon starts")
}

fn wait_for(what: &str, within: Duration, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + within;
    while !done() {
        assert!(Instant::now() < end, "timeout waiting for {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn read(p: &Path) -> String {
    std::fs::read_to_string(p).unwrap_or_default()
}

#[test]
fn with_the_marker_there_the_daemon_exits_0_after_one_log_line_and_connects_to_nothing() {
    let dir = Dir::new("marker");
    let relay = Relay::start("200 OK", "{}");
    enrol(&dir, &relay.url);
    std::fs::write(dir.server().join("revoked"), "Wave cut this PC off.\n").unwrap();
    let mut child = daemon(&dir);
    wait_for("the daemon to end", Duration::from_secs(30), || {
        child.try_wait().unwrap().is_some()
    });
    assert_eq!(child.wait().unwrap().code(), Some(0));
    assert_eq!(relay.seen.load(Ordering::SeqCst), 0, "no connection at all");
    let log = read(&dir.log());
    assert_eq!(log.lines().count(), 1, "{log}");
    assert!(log.contains("staying off"), "{log}");
    // nothing else was written: no state files
    assert!(!dir.server().join("tunnel.json").exists());
    assert!(!dir.server().join("health.json").exists());
}

#[test]
fn a_company_without_server_connections_gets_one_calm_line_in_the_log_and_the_state_file() {
    let dir = Dir::new("not-enabled");
    let relay = Relay::start(
        "403 Forbidden",
        r#"{"error":{"code":"relay_not_enabled","message":"not for this company"}}"#,
    );
    enrol(&dir, &relay.url);
    let mut child = daemon(&dir);
    let tunnel = dir.server().join("tunnel.json");
    // the line is refused and tried again; wait until it has been refused twice
    wait_for("two refusals", Duration::from_secs(45), || {
        relay.seen.load(Ordering::SeqCst) >= 2 && read(&tunnel).contains("relay_not_enabled")
    });
    // own child, by handle
    child.kill().unwrap();
    let _ = child.wait();

    let state = read(&tunnel);
    assert!(state.contains(r#""state":"reconnecting""#), "{state}");
    let log = read(&dir.log());
    let calm = "Your company does not have server connections switched on at Wave yet. The PC stays enrolled and keeps trying; please ask Stonewave.";
    assert_eq!(log.matches(calm).count(), 1, "said once:\n{log}");
    assert!(
        !log.contains("relay_not_enabled") && !log.contains("403"),
        "{log}"
    );
    // a log never holds the key or a signed header
    for secret in [
        "BwcHBwcH",
        "Authorization",
        "X-SW-Sig",
        "X-SW-Nonce",
        "Stonewave-Server",
    ] {
        assert!(!log.contains(secret), "{secret} in the log:\n{log}");
    }
    // the private log folder is made, and the program wrote its lines with a time in front
    assert!(
        log.lines().all(|l| l.contains('T') && l.contains('Z')),
        "{log}"
    );
}

#[test]
fn no_key_means_no_connection_and_a_local_state_only() {
    let dir = Dir::new("nokey");
    std::fs::create_dir_all(dir.server()).unwrap();
    let mut child = daemon(&dir);
    let tunnel = dir.server().join("tunnel.json");
    // the state first, then the local report (which takes a moment: it looks at the machine)
    wait_for("the local state", Duration::from_secs(60), || {
        read(&tunnel).contains("not connected") && dir.server().join("health.json").exists()
    });
    child.kill().unwrap();
    let _ = child.wait();
    assert!(read(&tunnel).contains("stonewave connect"));
    assert!(!read(&tunnel).contains("sudo"));
    assert!(dir.server().join("health.json").exists());
}
