use std::io::{BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{Receiver, Sender, channel};

use super::*;
use crate::b64;
use crate::relay::signing_string;

// ---------------------------------------------------------------- a made-up relay

/// A reader that yields what the test sends it, and ends when the sender is dropped.
struct PipeRead {
    rx: Receiver<Vec<u8>>,
    left: Vec<u8>,
}
impl Read for PipeRead {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.left.is_empty() {
            match self.rx.recv() {
                Ok(v) => self.left = v,
                Err(_) => return Ok(0),
            }
        }
        let n = self.left.len().min(buf.len());
        buf[..n].copy_from_slice(&self.left[..n]);
        self.left.drain(..n);
        Ok(n)
    }
}

struct Fake {
    stream: Mutex<Option<Receiver<Vec<u8>>>>,
    posts: Mutex<Vec<String>>,
    post_error: Mutex<Option<TunnelError>>,
    open_error: Mutex<Option<TunnelError>>,
}

impl Transport for Fake {
    fn open_stream(&self) -> Result<Box<dyn BufRead + Send>, TunnelError> {
        if let Some(e) = self.open_error.lock().unwrap().take() {
            return Err(e);
        }
        let rx = self
            .stream
            .lock()
            .unwrap()
            .take()
            .expect("one stream per test");
        Ok(Box::new(BufReader::new(PipeRead {
            rx,
            left: Vec::new(),
        })))
    }
    fn post(&self, _session: &str, body: &str) -> Result<(), TunnelError> {
        if let Some(e) = self.post_error.lock().unwrap().take() {
            return Err(e);
        }
        self.posts.lock().unwrap().push(body.to_owned());
        Ok(())
    }
}

const SESSION: &str = "SESSIONSESSIONSESSION";
fn hello() -> String {
    format!(
        "{{\"t\":\"hello\",\"session\":\"{SESSION}\",\"server_id\":\"x\",\"now\":1,\"heartbeat_s\":20}}\n"
    )
}

struct Rig {
    fake: Arc<Fake>,
    feed: Sender<Vec<u8>>,
    settings: Settings,
}

fn rig(sshd: SocketAddr) -> Rig {
    let (feed, rx) = channel();
    let fake = Arc::new(Fake {
        stream: Mutex::new(Some(rx)),
        posts: Mutex::new(Vec::new()),
        post_error: Mutex::new(None),
        open_error: Mutex::new(None),
    });
    let settings = Settings {
        agent_addr: Some(sshd),
        health_every: Duration::from_millis(150),
        batch_window: Duration::from_millis(10),
        ..Settings::default()
    };
    Rig {
        fake,
        feed,
        settings,
    }
}

impl Rig {
    fn send(&self, line: &str) {
        // the session may be over already (then nobody reads): not an error of the test
        let _ = self.feed.send(
            format!(
                "{line}
"
            )
            .into_bytes(),
        );
    }
    fn run(&self) -> thread::JoinHandle<End> {
        let (fake, settings) = (self.fake.clone(), self.settings.clone());
        let health: Arc<dyn Fn() -> String + Send + Sync> =
            Arc::new(|| r#"{"ts":1,"version":"t","checks":[],"metrics":{},"units":{}}"#.to_owned());
        thread::spawn(move || run_session(&fake, &settings, &health, &|_| {}))
    }
    /// All frames posted so far, as parsed JSON.
    fn frames(&self) -> Vec<Value> {
        self.fake
            .posts
            .lock()
            .unwrap()
            .iter()
            .flat_map(|b| {
                b.lines()
                    .map(|l| serde_json::from_str::<Value>(l).unwrap())
                    .collect::<Vec<_>>()
            })
            .collect()
    }
    fn wait_for(&self, what: &str, pred: impl Fn(&[Value]) -> bool) -> Vec<Value> {
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            let f = self.frames();
            if pred(&f) {
                return f;
            }
            assert!(
                Instant::now() < end,
                "timeout waiting for {what}; frames: {f:?}"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }
}

/// Held while a test needs a port that is known to be dead, and briefly by every test that binds one.
/// Without it, a parallel test could be handed the freed port by the OS, and the connect to the
/// "dead" port would succeed (this is what made the test flaky on macOS).
static PORT_LOCK: Mutex<()> = Mutex::new(());

fn port_lock() -> std::sync::MutexGuard<'static, ()> {
    PORT_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn fake_sshd() -> (TcpListener, SocketAddr) {
    let _guard = port_lock();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let a = l.local_addr().unwrap();
    (l, a)
}

fn data_frame(ch: u32, bytes: &[u8]) -> String {
    format!(
        r#"{{"t":"data","ch":{ch},"d":"{}"}}"#,
        b64::encode_url(bytes)
    )
}

// ---------------------------------------------------------------- the line

#[test]
fn bytes_travel_both_ways_through_a_channel_to_the_agent_sshd() {
    let (sshd, addr) = fake_sshd();
    let r = rig(addr);
    r.send(hello().trim());
    let h = r.run();
    r.send(r#"{"t":"open","ch":1}"#);
    let (mut conn, _) = sshd.accept().unwrap();
    r.wait_for("opened", |f| {
        f.iter().any(|x| x["t"] == "opened" && x["ch"] == 1)
    });
    // sshd speaks first (its banner)
    conn.write_all(b"SSH-2.0-OpenSSH_9.6\r\n").unwrap();
    let f = r.wait_for("banner", |f| f.iter().any(|x| x["t"] == "data"));
    let d = f.iter().find(|x| x["t"] == "data").unwrap();
    assert_eq!(
        b64::decode_url(d["d"].as_str().unwrap()).unwrap(),
        b"SSH-2.0-OpenSSH_9.6\r\n"
    );
    // Wave speaks
    r.send(&data_frame(1, b"SSH-2.0-wave\r\n"));
    let mut got = [0u8; 14];
    conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    conn.read_exact(&mut got).unwrap();
    assert_eq!(&got, b"SSH-2.0-wave\r\n");
    // Wave closes: sshd sees the end
    r.send(r#"{"t":"close","ch":1}"#);
    let mut rest = Vec::new();
    conn.read_to_end(&mut rest).unwrap();
    assert!(rest.is_empty());
    r.send(r#"{"t":"bye","reason":"max_age"}"#);
    assert_eq!(h.join().unwrap(), End::Retry("bye: max_age".into()));
}

#[test]
fn a_frame_cannot_name_another_target_and_a_dead_agent_sshd_is_reported() {
    let (sshd, addr) = fake_sshd();
    let r = rig(addr);
    r.send(hello().trim());
    let h = r.run();
    // extra fields are ignored: the daemon only ever connects to its fixed address
    r.send(r#"{"t":"open","ch":1,"host":"10.9.9.9","port":22,"addr":"1.2.3.4:25"}"#);
    let (_conn, peer) = sshd.accept().unwrap();
    assert!(peer.ip().is_loopback());
    r.wait_for("opened", |f| f.iter().any(|x| x["t"] == "opened"));
    // no other test may bind (and so be handed the freed port) until the refusal is seen
    let dead_port = port_lock();
    drop(sshd);
    // now nothing listens there any more
    r.send(r#"{"t":"open","ch":2}"#);
    r.wait_for("open_failed", |f| {
        f.iter().any(|x| x["t"] == "open_failed" && x["ch"] == 2)
    });
    drop(dead_port);
    r.send(r#"{"t":"bye","reason":"x"}"#);
    h.join().unwrap();
}

#[test]
fn at_most_four_channels_and_a_channel_number_is_not_used_twice() {
    let (sshd, addr) = fake_sshd();
    let r = rig(addr);
    r.send(hello().trim());
    let h = r.run();
    let mut conns = Vec::new();
    for ch in 1..=4 {
        r.send(&format!(r#"{{"t":"open","ch":{ch}}}"#));
        conns.push(sshd.accept().unwrap());
    }
    r.wait_for("four opened", |f| {
        f.iter().filter(|x| x["t"] == "opened").count() == 4
    });
    r.send(r#"{"t":"open","ch":5}"#);
    r.wait_for("fifth refused", |f| {
        f.iter().any(|x| x["t"] == "open_failed" && x["ch"] == 5)
    });
    r.send(r#"{"t":"close","ch":1}"#);
    // ch 2 again while it is still open
    r.send(r#"{"t":"open","ch":2}"#);
    r.wait_for("duplicate refused", |f| {
        f.iter().any(|x| x["t"] == "open_failed" && x["ch"] == 2)
    });
    r.send(r#"{"t":"bye","reason":"x"}"#);
    h.join().unwrap();
}

#[test]
fn a_burst_of_open_frames_cannot_go_past_the_limit() {
    let (sshd, addr) = fake_sshd();
    let r = rig(addr);
    r.send(hello().trim());
    let h = r.run();
    // eight opens at once: the ones still connecting count too
    for ch in 1..=8 {
        r.send(&format!(r#"{{"t":"open","ch":{ch}}}"#));
    }
    let mut conns = Vec::new();
    for _ in 0..4 {
        conns.push(sshd.accept().unwrap());
    }
    let f = r.wait_for("all answered", |f| {
        f.iter()
            .filter(|x| x["t"] == "opened" || x["t"] == "open_failed")
            .count()
            == 8
    });
    assert_eq!(f.iter().filter(|x| x["t"] == "opened").count(), 4, "{f:?}");
    assert_eq!(f.iter().filter(|x| x["t"] == "open_failed").count(), 4);
    r.send(r#"{"t":"bye","reason":"x"}"#);
    h.join().unwrap();
}

#[test]
fn when_sshd_hangs_up_wave_is_told_once() {
    let (sshd, addr) = fake_sshd();
    let r = rig(addr);
    r.send(hello().trim());
    let h = r.run();
    r.send(r#"{"t":"open","ch":1}"#);
    let (conn, _) = sshd.accept().unwrap();
    r.wait_for("opened", |f| f.iter().any(|x| x["t"] == "opened"));
    drop(conn);
    r.wait_for("close", |f| {
        f.iter().any(|x| x["t"] == "close" && x["ch"] == 1)
    });
    r.send(r#"{"t":"bye","reason":"x"}"#);
    h.join().unwrap();
    assert_eq!(r.frames().iter().filter(|x| x["t"] == "close").count(), 1);
}

#[test]
fn health_is_sent_at_once_and_then_regularly() {
    let (_sshd, addr) = fake_sshd();
    let r = rig(addr);
    r.send(hello().trim());
    let h = r.run();
    r.wait_for("two reports", |f| {
        f.iter().filter(|x| x["t"] == "health").count() >= 2
    });
    r.send(r#"{"t":"bye","reason":"x"}"#);
    h.join().unwrap();
}

#[test]
fn bye_revoked_and_an_error_answer_decide_whether_to_come_back() {
    let (_s, addr) = fake_sshd();
    let r = rig(addr);
    r.send(hello().trim());
    let h = r.run();
    r.send(r#"{"t":"bye","reason":"revoked"}"#);
    assert_eq!(h.join().unwrap(), End::Revoked);

    // the answer is an error, not a stream (fail-with-body)
    let r = rig(addr);
    r.send(r#"{"error":{"code":"server_revoked","message_key":"error.server_revoked"}}"#);
    assert_eq!(r.run().join().unwrap(), End::Revoked);
    let r = rig(addr);
    r.send(r#"{"error":{"code":"invalid_signature"}}"#);
    assert_eq!(
        r.run().join().unwrap(),
        End::Retry("refused: invalid_signature".into()),
        "a wrong clock must not end the daemon for good"
    );
    let r = rig(addr);
    r.send("<html>502 Bad Gateway</html>");
    assert!(matches!(r.run().join().unwrap(), End::Retry(_)));
    let r = rig(addr);
    *r.fake.open_error.lock().unwrap() = Some(TunnelError::Refused("server_revoked".into()));
    assert_eq!(r.run().join().unwrap(), End::Revoked);
    let r = rig(addr);
    *r.fake.open_error.lock().unwrap() = Some(TunnelError::Network("no route".into()));
    assert_eq!(r.run().join().unwrap(), End::Retry("no route".into()));
    let r = rig(addr);
    drop(r.feed.clone());
    let Rig {
        fake,
        feed,
        settings,
    } = r;
    drop(feed);
    let h: Arc<dyn Fn() -> String + Send + Sync> = Arc::new(String::new);
    assert!(
        matches!(run_session(&fake, &settings, &h, &|_| {}), End::Retry(_)),
        "the line closes before a hello"
    );
}

#[test]
fn a_refused_post_ends_the_session_and_a_revoked_one_ends_it_for_good() {
    let (_s, addr) = fake_sshd();
    let r = rig(addr);
    *r.fake.post_error.lock().unwrap() = Some(TunnelError::Refused("server_revoked".into()));
    r.send(hello().trim());
    let h = r.run();
    // the next frame from Wave wakes the loop, which then sees the abort
    for _ in 0..100 {
        r.send(r#"{"t":"ping"}"#);
        if h.is_finished() {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(h.join().unwrap(), End::Revoked);
}

#[test]
fn unknown_and_broken_frames_are_ignored() {
    let (_s, addr) = fake_sshd();
    let r = rig(addr);
    r.send(hello().trim());
    let h = r.run();
    for junk in [
        r#"{"t":"teleport","ch":1}"#,
        "not json",
        r#"{"t":"open","ch":0}"#,
        r#"{"t":"data","ch":99,"d":"AAAA"}"#,
        "",
        r#"{"t":"hello","session":"x"}"#,
    ] {
        r.send(junk);
    }
    r.send(r#"{"t":"bye","reason":"x"}"#);
    assert_eq!(
        h.join().unwrap(),
        End::Retry("bye: x".into()),
        "still alive after the junk"
    );
}

#[test]
fn pauses_grow_and_stop_at_the_maximum() {
    let s = Settings::default();
    let p = |n| backoff(&s, n);
    assert!(p(0) >= Duration::from_secs(1) && p(0) < Duration::from_millis(1300));
    assert!(p(2) >= Duration::from_secs(4));
    assert!(p(10) >= Duration::from_secs(30) && p(10) < Duration::from_secs(38));
    assert!(p(30) < Duration::from_secs(38), "no overflow");
}

#[test]
fn run_forever_keeps_trying_and_stops_when_revoked() {
    struct Flaky {
        n: Mutex<u32>,
    }
    impl Transport for Flaky {
        fn open_stream(&self) -> Result<Box<dyn BufRead + Send>, TunnelError> {
            let mut n = self.n.lock().unwrap();
            *n += 1;
            if *n < 3 {
                Err(TunnelError::Network("down".into()))
            } else {
                Err(TunnelError::Refused("server_revoked".into()))
            }
        }
        fn post(&self, _: &str, _: &str) -> Result<(), TunnelError> {
            Ok(())
        }
    }
    let s = Settings {
        backoff_start: Duration::from_millis(5),
        backoff_max: Duration::from_millis(10),
        revoke_confirm: Duration::from_millis(5),
        ..Settings::default()
    };
    let states = Mutex::new(Vec::<String>::new());
    let h: Arc<dyn Fn() -> String + Send + Sync> = Arc::new(String::new);
    let t = Arc::new(Flaky { n: Mutex::new(0) });
    let end = run_forever(
        t.clone(),
        &s,
        h,
        None,
        &|st, _| states.lock().unwrap().push(st.to_owned()),
        &AtomicBool::new(false),
    );
    assert_eq!(end, End::Revoked);
    // two refusals on two connections: the first only starts the check
    assert_eq!(*t.n.lock().unwrap(), 4);
    let st = states.lock().unwrap().clone();
    assert!(
        st.contains(&"reconnecting".to_owned()) && st.last().unwrap() == "revoked",
        "{st:?}"
    );
}

#[test]
fn one_revoked_claim_that_is_not_repeated_does_not_stop_the_daemon_for_good() {
    // An injected "bye revoked" on a live stream (TLS-inspecting proxy): the next connection is healthy and cancels it.
    struct Once {
        n: Mutex<u32>,
    }
    impl Transport for Once {
        fn open_stream(&self) -> Result<Box<dyn BufRead + Send>, TunnelError> {
            let mut n = self.n.lock().unwrap();
            *n += 1;
            match *n {
                1 => Err(TunnelError::Refused("server_revoked".into())), // the claim
                2 | 3 => Ok(Box::new(std::io::Cursor::new(hello().into_bytes()))), // healthy again, then the line ends
                _ => Err(TunnelError::Refused("server_revoked".into())),
            }
        }
        fn post(&self, _: &str, _: &str) -> Result<(), TunnelError> {
            Ok(())
        }
    }
    let s = Settings {
        backoff_start: Duration::from_millis(5),
        backoff_max: Duration::from_millis(10),
        revoke_confirm: Duration::from_millis(5),
        health_every: Duration::from_secs(60),
        ..Settings::default()
    };
    let states = Mutex::new(Vec::<String>::new());
    let h: Arc<dyn Fn() -> String + Send + Sync> = Arc::new(String::new);
    let t = Arc::new(Once { n: Mutex::new(0) });
    let end = run_forever(
        t.clone(),
        &s,
        h,
        None,
        &|st, _| states.lock().unwrap().push(st.to_owned()),
        &AtomicBool::new(false),
    );
    assert_eq!(end, End::Revoked);
    // claim (1), healthy lines (2, 3) cancel it, a new claim (4) starts the check again, 5 confirms
    assert_eq!(*t.n.lock().unwrap(), 5);
    let st = states.lock().unwrap().clone();
    assert_eq!(st.iter().filter(|x| *x == "checking").count(), 2, "{st:?}");
    assert_eq!(st.last().unwrap(), "revoked");
}

// ---------------------------------------------------------------- curl

#[test]
fn curl_config_is_quoted_and_https_only_for_https() {
    let h = vec![("X-A".to_owned(), "va\"l\nue".to_owned())];
    let c = curl_config(
        "https://relay.example",
        "POST",
        "/v1/relay/up",
        &h,
        Some("{\"t\":\"x\"}\n"),
        false,
    );
    assert!(c.contains("proto = \"=https\""));
    assert!(c.contains("url = \"https://relay.example/v1/relay/up\""));
    assert!(
        c.contains("header = \"X-A: va\\\"l\\nue\""),
        "no raw newline can start a new setting: {c}"
    );
    assert_eq!(c.lines().filter(|l| l.starts_with("url")).count(), 1);
    let local = curl_config(
        "http://127.0.0.1:9",
        "GET",
        "/v1/relay/stream",
        &[],
        None,
        true,
    );
    assert!(
        local.contains("proto = \"=http,https\"")
            && local.contains("no-buffer")
            && local.contains("speed-time")
    );
    assert!(!c.contains("no-buffer"));
}

/// A minimal relay on a local port, speaking real HTTP to the real curl: it checks the signature of every
/// request the way the Node relay does, serves a stream (hello, then bye revoked once a health report came in)
/// and answers posts.
#[test]
fn the_real_curl_transport_signs_streams_and_posts() {
    use ed25519_dalek::{Signature, Verifier, VerifyingKey};
    let key = ServerKey::from_seed([9; 32]);
    let vk = VerifyingKey::from_bytes(
        &b64::decode_url(&key.public_b64u())
            .unwrap()
            .try_into()
            .unwrap(),
    )
    .unwrap();
    let server_ref = "11111111-1111-4111-8111-111111111111.22222222-2222-4222-8222-222222222222";
    let listener = {
        let _guard = port_lock();
        TcpListener::bind("127.0.0.1:0").unwrap()
    };
    let port = listener.local_addr().unwrap().port();
    let seen: Arc<Mutex<Vec<(String, bool)>>> = Arc::new(Mutex::new(Vec::new()));
    let got_health = Arc::new(AtomicBool::new(false));

    let (seen2, got_health2) = (seen.clone(), got_health.clone());
    thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut c) = conn else { break };
            let (seen, got_health) = (seen2.clone(), got_health2.clone());
            thread::spawn(move || {
                // request head
                let mut head = Vec::new();
                let mut b = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") {
                    if c.read(&mut b).unwrap_or(0) == 0 {
                        return;
                    }
                    head.push(b[0]);
                }
                let text = String::from_utf8_lossy(&head).to_string();
                let mut lines = text.split("\r\n");
                let mut first = lines.next().unwrap().split(' ');
                let (method, target) = (
                    first.next().unwrap().to_owned(),
                    first.next().unwrap().to_owned(),
                );
                let hdr = |name: &str| {
                    text.lines().find_map(|l| {
                        l.to_ascii_lowercase()
                            .strip_prefix(&format!("{name}: "))
                            .map(|_| l[name.len() + 2..].trim().to_owned())
                    })
                };
                let len: usize = hdr("content-length")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
                let mut body = vec![0u8; len];
                c.read_exact(&mut body).unwrap();
                // the signature, checked like the relay does
                let session = hdr("x-sw-session");
                let signed = signing_string(
                    &method,
                    &target,
                    &hdr("x-sw-time").unwrap(),
                    &hdr("x-sw-nonce").unwrap(),
                    &body,
                    server_ref,
                    session.as_deref(),
                );
                let sig: [u8; 64] = b64::decode_url(&hdr("x-sw-sig").unwrap())
                    .unwrap()
                    .try_into()
                    .unwrap();
                let ok = vk
                    .verify(signed.as_bytes(), &Signature::from_bytes(&sig))
                    .is_ok()
                    && hdr("authorization").as_deref()
                        == Some(&format!("Stonewave-Server {server_ref}"));
                seen.lock()
                    .unwrap()
                    .push((format!("{method} {target}"), ok));
                if !ok {
                    let _ = c.write_all(b"HTTP/1.1 401 Unauthorized\r\nConnection: close\r\nContent-Length: 0\r\n\r\n");
                    return;
                }
                if target == "/v1/relay/stream" {
                    let _ = c.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nConnection: close\r\n\r\n{}", hello()).as_bytes());
                    while !got_health.load(Ordering::Relaxed) {
                        thread::sleep(Duration::from_millis(20));
                    }
                    let _ = c.write_all(b"{\"t\":\"bye\",\"reason\":\"revoked\"}\n");
                } else {
                    if String::from_utf8_lossy(&body).contains("\"t\":\"health\"") {
                        got_health.store(true, Ordering::Relaxed);
                    }
                    let _ = c.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: 11\r\n\r\n{\"ok\":true}");
                }
            });
        }
    });

    let t = Arc::new(CurlTransport {
        base: format!("http://127.0.0.1:{port}"),
        server_ref: server_ref.to_owned(),
        key,
    });
    let s = Settings {
        backoff_start: Duration::from_millis(10),
        health_every: Duration::from_secs(60),
        ..Settings::default()
    };
    let h: Arc<dyn Fn() -> String + Send + Sync> =
        Arc::new(|| r#"{"ts":1,"version":"t","checks":[],"metrics":{},"units":{}}"#.to_owned());
    let end = run_session(&t, &s, &h, &|_| {});
    assert_eq!(end, End::Revoked);
    let seen = seen.lock().unwrap().clone();
    assert!(
        seen.iter()
            .any(|(r, ok)| r == "GET /v1/relay/stream" && *ok),
        "{seen:?}"
    );
    assert!(
        seen.iter().any(|(r, ok)| r == "POST /v1/relay/up" && *ok),
        "{seen:?}"
    );
    assert!(
        seen.iter().all(|(_, ok)| *ok),
        "every request carried a valid signature: {seen:?}"
    );
}

#[test]
fn an_unreachable_relay_is_a_network_error_not_a_refusal() {
    let t = CurlTransport {
        base: "http://127.0.0.1:1".into(),
        server_ref: "x".into(),
        key: ServerKey::from_seed([1; 32]),
    };
    match t.post("S", "{}\n") {
        Err(TunnelError::Network(_)) => {}
        other => panic!("{other:?}"),
    }
}

#[test]
fn one_request_never_carries_more_than_64_frames() {
    // The relay answers `400 bad_frame` to a request with more; a burst of small frames must be split.
    let fake = Fake {
        stream: Mutex::new(None),
        posts: Mutex::new(Vec::new()),
        post_error: Mutex::new(None),
        open_error: Mutex::new(None),
    };
    let (tx, rx) = mpsc::sync_channel::<Up>(512);
    for ch in 1..=300u32 {
        tx.send(Up::Close(ch)).unwrap();
    }
    drop(tx);
    upload_loop(
        &fake,
        SESSION,
        rx,
        &Mutex::new(None),
        &AtomicBool::new(false),
        Duration::from_millis(40),
    );
    let posts = fake.posts.lock().unwrap();
    let counts: Vec<usize> = posts.iter().map(|b| b.lines().count()).collect();
    assert!(counts.iter().all(|n| (1..=64).contains(n)), "{counts:?}");
    assert_eq!(counts.iter().sum::<usize>(), 300, "no frame is lost");
}

// ---------------------------------------------------------------- a Windows PC takes nothing in

/// PC mode: Wave sends `open` (and bytes for that channel); the answer is `open_failed` at once, and nothing on this machine is
/// connected to. A real listener stands where Linux would connect (it could be WSL, Docker or a development server on a PC).
#[test]
fn a_pc_refuses_every_open_and_never_connects_anywhere() {
    for name in ["no address at all", "even when an address is given"] {
        let (listener, addr) = fake_sshd();
        listener.set_nonblocking(true).unwrap();
        let mut r = rig(addr);
        r.settings = match name {
            "no address at all" => Settings {
                health_every: Duration::from_millis(150),
                batch_window: Duration::from_millis(10),
                ..Settings::pc()
            },
            // what Linux would use, put into the PC settings by mistake: `max_channels` of 0 still refuses
            _ => Settings {
                agent_addr: Some(addr),
                health_every: Duration::from_millis(150),
                batch_window: Duration::from_millis(10),
                ..Settings::pc()
            },
        };
        r.send(hello().trim());
        let h = r.run();
        for ch in [1, 2, 3, 4, 5, 6] {
            r.send(&format!(r#"{{"t":"open","ch":{ch}}}"#));
        }
        r.send(&data_frame(1, b"SSH-2.0-wave\r\n"));
        let f = r.wait_for("six refusals", |f| {
            f.iter().filter(|x| x["t"] == "open_failed").count() == 6
        });
        assert!(
            f.iter().all(|x| x["t"] != "opened" && x["t"] != "data"),
            "{name}: {f:?}"
        );
        // give a stray connection time to arrive, then look
        thread::sleep(Duration::from_millis(300));
        assert!(
            matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock),
            "{name}: the listener must not get a connection"
        );
        // the health report still goes out
        r.wait_for("health", |f| f.iter().any(|x| x["t"] == "health"));
        r.send(r#"{"t":"bye","reason":"max_age"}"#);
        assert_eq!(h.join().unwrap(), End::Retry("bye: max_age".into()));
    }
}

#[test]
fn pc_settings_have_no_address_and_no_room() {
    let s = Settings::pc();
    assert_eq!(s.agent_addr, None);
    assert_eq!(s.max_channels, 0);
    assert!(Settings::default().agent_addr.is_some());
}

// ---------------------------------------------------------------- the services report

/// What the made-up Wave answers to a request with a `services` frame.
type Answer = fn() -> Result<(), TunnelError>;
const TAKEN: Answer = || Ok(());
const BAD_FRAME: Answer = || Err(TunnelError::Refused("bad_frame".into()));

/// A relay for the whole daemon loop (`run_forever`), over more than one line: it records every request.
struct Wave {
    /// What each new stream reads, the first one first.
    streams: Mutex<Vec<Receiver<Vec<u8>>>>,
    opens: AtomicUsize,
    posts: Mutex<Vec<(String, Instant)>>,
    answer: Mutex<Answer>,
    /// How long a request with a `services` frame takes.
    slow: Duration,
}

impl Transport for Wave {
    fn open_stream(&self) -> Result<Box<dyn BufRead + Send>, TunnelError> {
        self.opens.fetch_add(1, Ordering::SeqCst);
        let mut streams = self.streams.lock().unwrap();
        if streams.is_empty() {
            return Err(TunnelError::Network("no more lines in this test".into()));
        }
        Ok(Box::new(BufReader::new(PipeRead {
            rx: streams.remove(0),
            left: Vec::new(),
        })))
    }
    fn post(&self, _session: &str, body: &str) -> Result<(), TunnelError> {
        self.posts
            .lock()
            .unwrap()
            .push((body.to_owned(), Instant::now()));
        if !body.contains(r#""t":"services""#) {
            return Ok(());
        }
        thread::sleep(self.slow);
        let answer = *self.answer.lock().unwrap();
        answer()
    }
}

/// A made-up server that is looked at: every look gets a new time; its content changes only when the test says so.
#[derive(Default)]
struct Server {
    looks: AtomicUsize,
    content: AtomicUsize,
    /// Every look finds something else.
    restless: AtomicBool,
    takes_ms: AtomicUsize,
}

impl Server {
    fn look(&self) -> Value {
        let n = self.looks.fetch_add(1, Ordering::SeqCst) + 1;
        thread::sleep(Duration::from_millis(
            self.takes_ms.load(Ordering::SeqCst) as u64
        ));
        let content = if self.restless.load(Ordering::SeqCst) {
            n
        } else {
            self.content.load(Ordering::SeqCst)
        };
        json!({ "schema": "stonewave.services/1", "ts": n, "items": [], "not_collected": [{ "what": "x", "reason": content.to_string(), "needs": "x" }] })
    }
}

struct Daemon {
    wave: Arc<Wave>,
    server: Arc<Server>,
    feeds: Vec<Sender<Vec<u8>>>,
    stop: Arc<AtomicBool>,
    refused: Arc<AtomicUsize>,
    sshd: TcpListener,
    settings: Settings,
    run: Option<thread::JoinHandle<End>>,
}

fn quick() -> Settings {
    Settings {
        health_every: Duration::from_millis(30),
        services_every: Duration::from_millis(20),
        services_again: Duration::from_secs(3600),
        batch_window: Duration::from_millis(5),
        backoff_start: Duration::from_millis(5),
        backoff_max: Duration::from_millis(10),
        ..Settings::default()
    }
}

/// The daemon loop with `lines` lines that the test feeds; the first one has said hello.
fn daemon(
    lines: usize,
    settings: Settings,
    answer: Answer,
    slow: Duration,
    server: Server,
) -> Daemon {
    let mut d = silent_daemon(lines, settings, answer, slow, server);
    for i in 0..lines {
        d.say(i, hello().trim());
    }
    d.run = Some(d.start());
    d
}

/// The same without any hello and not started yet.
fn silent_daemon(
    lines: usize,
    settings: Settings,
    answer: Answer,
    slow: Duration,
    server: Server,
) -> Daemon {
    let (sshd, addr) = fake_sshd();
    let (feeds, streams): (Vec<_>, Vec<_>) = (0..lines).map(|_| channel()).unzip();
    let wave = Arc::new(Wave {
        streams: Mutex::new(streams),
        opens: AtomicUsize::new(0),
        posts: Mutex::new(Vec::new()),
        answer: Mutex::new(answer),
        slow,
    });
    Daemon {
        wave,
        server: Arc::new(server),
        feeds,
        stop: Arc::new(AtomicBool::new(false)),
        refused: Arc::new(AtomicUsize::new(0)),
        sshd,
        settings: Settings {
            agent_addr: Some(addr),
            ..settings
        },
        run: None,
    }
}

impl Daemon {
    fn start(&self) -> thread::JoinHandle<End> {
        let (wave, settings, stop) = (self.wave.clone(), self.settings.clone(), self.stop.clone());
        let (server, refused) = (self.server.clone(), self.refused.clone());
        let services = Services {
            report: Box::new(move || Some(server.look())),
            refused: Box::new(move || {
                refused.fetch_add(1, Ordering::SeqCst);
            }),
        };
        let health: Arc<dyn Fn() -> String + Send + Sync> =
            Arc::new(|| r#"{"ts":1,"version":"t","checks":[],"metrics":{},"units":{}}"#.to_owned());
        thread::spawn(move || {
            run_forever(wave, &settings, health, Some(services), &|_, _| {}, &stop)
        })
    }
    fn say(&self, line: usize, frame: &str) {
        let _ = self.feeds[line].send(format!("{frame}\n").into_bytes());
    }
    /// The requests that carried a `services` frame, with their time.
    fn reports(&self) -> Vec<(String, Instant)> {
        self.wave
            .posts
            .lock()
            .unwrap()
            .iter()
            .filter(|(b, _)| b.contains(r#""t":"services""#))
            .cloned()
            .collect()
    }
    fn count(&self, t: &str) -> usize {
        let t = format!(r#""t":"{t}""#);
        let posts = self.wave.posts.lock().unwrap();
        posts.iter().map(|(b, _)| b.matches(&t).count()).sum()
    }
    fn looks(&self) -> usize {
        self.server.looks.load(Ordering::SeqCst)
    }
    fn opens(&self) -> usize {
        self.wave.opens.load(Ordering::SeqCst)
    }
    /// Waits, and meanwhile pings every line, as Wave does: the daemon looks for a reason to end the line when a frame arrives.
    fn until(&self, what: &str, done: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(5);
        while !done() {
            assert!(
                Instant::now() < end,
                "timeout waiting for {what}; {} lines, requests: {:?}",
                self.opens(),
                self.wave
                    .posts
                    .lock()
                    .unwrap()
                    .iter()
                    .take(40)
                    .collect::<Vec<_>>()
            );
            for i in 0..self.feeds.len() {
                if i < self.opens() {
                    self.say(i, r#"{"t":"ping"}"#);
                }
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
    /// Lets the daemon go on for some looks and health reports.
    fn go_on(&self) {
        let (looks, health) = (self.looks(), self.count("health"));
        self.until("more health reports", || self.count("health") >= health + 6);
        // a daemon that stopped looking does not look on
        let end = Instant::now() + Duration::from_millis(300);
        while self.looks() < looks + 6 && Instant::now() < end {
            thread::sleep(Duration::from_millis(10));
        }
    }
    /// A channel is opened and carries bytes both ways.
    fn a_channel_works(&self, line: usize, ch: u32) {
        let opened = self.count("opened");
        self.say(line, &format!(r#"{{"t":"open","ch":{ch}}}"#));
        let (mut conn, _) = self.sshd.accept().unwrap();
        self.until("opened", || self.count("opened") > opened);
        let data = self.count("data");
        conn.write_all(b"SSH-2.0-x\r\n").unwrap();
        self.until("bytes to Wave", || self.count("data") > data);
        self.say(line, &data_frame(ch, b"hi"));
        let mut got = [0u8; 2];
        conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        conn.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"hi");
    }
    fn end(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        for i in 0..self.feeds.len() {
            self.say(i, r#"{"t":"bye","reason":"max_age"}"#);
        }
        self.feeds.clear();
        self.run.take().unwrap().join().unwrap();
    }
}

#[test]
fn the_services_report_goes_out_once_the_line_is_up_and_always_in_a_request_of_its_own() {
    let server = Server::default();
    server.restless.store(true, Ordering::SeqCst);
    let mut d = silent_daemon(1, quick(), TAKEN, Duration::ZERO, server);
    d.run = Some(d.start());
    thread::sleep(Duration::from_millis(150));
    assert_eq!(d.looks(), 0, "no line, nothing to look at yet");
    d.say(0, hello().trim());
    d.a_channel_works(0, 1);
    d.until("several reports", || d.reports().len() >= 5);
    for (body, _) in d.reports() {
        assert_eq!(
            body.lines().count(),
            1,
            "nothing else in the request: {body}"
        );
        assert!(body.ends_with('\n'));
        let f: Value = serde_json::from_str(body.trim()).unwrap();
        assert_eq!(f["t"], "services");
        assert_eq!(f["v"]["schema"], "stonewave.services/1");
    }
    d.end();
}

#[test]
fn an_unchanged_report_is_not_sent_again_and_a_changed_one_is() {
    let d = daemon(1, quick(), TAKEN, Duration::ZERO, Server::default());
    d.until("ten looks", || d.looks() >= 10);
    assert_eq!(d.reports().len(), 1, "only the time of the look differs");
    d.server.content.store(7, Ordering::SeqCst);
    d.until("the change", || d.reports().len() == 2);
    d.go_on();
    assert_eq!(d.reports().len(), 2);
    assert!(d.reports()[1].0.contains(r#""reason":"7""#));
    d.end();
}

#[test]
fn an_unchanged_report_is_sent_again_only_after_the_interval() {
    let settings = Settings {
        services_again: Duration::from_millis(400),
        ..quick()
    };
    let d = daemon(1, settings, TAKEN, Duration::ZERO, Server::default());
    d.until("three reports", || d.reports().len() >= 3);
    let r = d.reports();
    assert!(
        r.windows(2)
            .all(|w| w[1].1 - w[0].1 >= Duration::from_millis(390)),
        "{:?}",
        r.windows(2).map(|w| w[1].1 - w[0].1).collect::<Vec<_>>()
    );
    d.end();
}

#[test]
fn a_new_line_does_not_send_an_unchanged_report_again() {
    let d = daemon(2, quick(), TAKEN, Duration::ZERO, Server::default());
    d.until("the report", || d.reports().len() == 1);
    d.say(0, r#"{"t":"bye","reason":"max_age"}"#);
    d.until("the second line", || d.opens() == 2);
    d.go_on();
    assert_eq!(d.reports().len(), 1, "Wave ends every line after a while");
    d.end();
}

#[test]
fn after_bad_frame_the_report_waits_and_the_line_and_health_go_on() {
    let server = Server::default();
    server.restless.store(true, Ordering::SeqCst);
    let d = daemon(2, quick(), BAD_FRAME, Duration::ZERO, server);
    d.until("the one report", || d.reports().len() == 1);
    d.go_on();
    assert_eq!(
        d.reports().len(),
        1,
        "although the content changes all the time"
    );
    assert_eq!(d.opens(), 1, "the line is not rebuilt");
    assert_eq!(d.refused.load(Ordering::SeqCst), 1, "said once");
    d.a_channel_works(0, 1);
    // not on the next line either: the day is not over
    d.say(0, r#"{"t":"bye","reason":"max_age"}"#);
    d.until("the second line", || d.opens() == 2);
    d.go_on();
    assert_eq!(d.reports().len(), 1);
    assert_eq!(d.opens(), 2);
    d.end();
}

#[test]
fn no_other_failure_of_the_report_touches_the_line() {
    let cases: [(&str, Answer, bool); 6] = [
        (
            "network",
            || Err(TunnelError::Network("reset".into())),
            true,
        ),
        (
            "no_stream",
            || Err(TunnelError::Refused("no_stream".into())),
            true,
        ),
        (
            "rate_limited",
            || Err(TunnelError::Refused("rate_limited".into())),
            false,
        ),
        (
            "too_large",
            || Err(TunnelError::Refused("too_large".into())),
            false,
        ),
        (
            "unknown_error",
            || Err(TunnelError::Refused("unknown_error".into())),
            false,
        ),
        (
            "server_revoked",
            || Err(TunnelError::Refused("server_revoked".into())),
            false,
        ),
    ];
    for (name, answer, tried_again) in cases {
        let d = daemon(1, quick(), answer, Duration::ZERO, Server::default());
        d.until("the report", || !d.reports().is_empty());
        d.go_on();
        assert_eq!(d.opens(), 1, "{name}: the line stays");
        assert_eq!(d.refused.load(Ordering::SeqCst), 0, "{name}");
        if tried_again {
            d.until("another try", || d.reports().len() >= 3);
            // once it arrives, it is not sent again
            *d.wave.answer.lock().unwrap() = TAKEN;
            d.go_on();
            let n = d.reports().len();
            d.go_on();
            assert_eq!(d.reports().len(), n, "{name}");
        } else {
            assert_eq!(d.reports().len(), 1, "{name}: not asked again at once");
            d.server.content.store(1, Ordering::SeqCst);
            d.until("a change is tried", || d.reports().len() == 2);
        }
        d.a_channel_works(0, 1);
        d.end();
    }
}

#[test]
fn a_slow_look_or_a_slow_request_holds_up_neither_health_nor_bytes() {
    for (look_ms, post) in [(3000, Duration::ZERO), (0, Duration::from_secs(3))] {
        let server = Server::default();
        server.takes_ms.store(look_ms, Ordering::SeqCst);
        let d = daemon(1, quick(), TAKEN, post, server);
        d.until("the look", || d.looks() == 1);
        if look_ms == 0 {
            d.until("the request", || d.reports().len() == 1);
        }
        let started = Instant::now();
        let health = d.count("health");
        d.until("health goes on", || d.count("health") >= health + 6);
        d.a_channel_works(0, 1);
        assert!(
            started.elapsed() < Duration::from_millis(2000),
            "look {look_ms} ms, request {post:?}: {:?}",
            started.elapsed()
        );
        d.end();
    }
}

#[test]
fn a_refused_report_is_tried_again_after_the_wait_and_said_once() {
    let server = Server::default();
    let settings = Settings {
        services_refused_retry: Duration::from_millis(150),
        ..quick()
    };
    let d = daemon(1, settings, BAD_FRAME, Duration::ZERO, server);
    // the content does not change: it is the wait that brings it again
    d.until("tried again", || d.reports().len() >= 3);
    assert_eq!(d.refused.load(Ordering::SeqCst), 1, "said once");
    assert_eq!(d.opens(), 1, "the line is not rebuilt");
    d.a_channel_works(0, 1);
    d.end();
}

/// The largest report the daemon can send goes through the real curl whole, and a real `400 bad_frame` answer ends the reports and
/// nothing else.
#[test]
fn the_real_curl_transport_carries_the_largest_report_and_reads_bad_frame() {
    use crate::services::{Item, Kind, Report, Scope, State};
    let items = (0..64)
        .map(|n| Item {
            kind: Kind::Caddy,
            id: format!("systemd:{n:02}{}", "i".repeat(90)),
            name: "n".repeat(80),
            version: Some("1".repeat(40)),
            state: State::Running,
            units: (0..8).map(|u| format!("{u}{}", "u".repeat(99))).collect(),
            ports: (65000..65016).map(|p| (p, Scope::Public)).collect(),
            brief: false,
        })
        .collect();
    let report = crate::services_frame::value(
        1,
        &Report {
            items,
            gaps: Vec::new(),
            systemd_read: true,
        },
    );
    let want = json!({ "t": "services", "v": report }).to_string() + "\n";
    assert!(want.len() > 100 * 1024, "{}", want.len());

    let listener = {
        let _guard = port_lock();
        TcpListener::bind("127.0.0.1:0").unwrap()
    };
    let port = listener.local_addr().unwrap().port();
    let bodies: Arc<Mutex<Vec<String>>> = Arc::default();
    let streams = Arc::new(AtomicUsize::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let (bodies2, streams2, stop2) = (bodies.clone(), streams.clone(), stop.clone());
    thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut c) = conn else { break };
            let (bodies, streams, stop) = (bodies2.clone(), streams2.clone(), stop2.clone());
            thread::spawn(move || {
                let mut head = Vec::new();
                let mut b = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") {
                    if c.read(&mut b).unwrap_or(0) == 0 {
                        return;
                    }
                    head.push(b[0]);
                }
                let text = String::from_utf8_lossy(&head).to_ascii_lowercase();
                let len: usize = text
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length: "))
                    .and_then(|v| v.trim().parse().ok())
                    .unwrap_or(0);
                // curl asks before it sends a large body
                if text.contains("expect: 100-continue") {
                    let _ = c.write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
                }
                let mut body = vec![0u8; len];
                if c.read_exact(&mut body).is_err() {
                    return;
                }
                if text.starts_with("get /v1/relay/stream") {
                    streams.fetch_add(1, Ordering::SeqCst);
                    let _ = c.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nConnection: close\r\n\r\n{}", hello()).as_bytes());
                    while !stop.load(Ordering::SeqCst) {
                        if c.write_all(b"{\"t\":\"ping\"}\n").is_err() {
                            return;
                        }
                        thread::sleep(Duration::from_millis(20));
                    }
                    let _ = c.write_all(b"{\"t\":\"bye\",\"reason\":\"max_age\"}\n");
                    return;
                }
                let body = String::from_utf8_lossy(&body).into_owned();
                let (status, answer) = if body.contains(r#""t":"services""#) {
                    (
                        "400 Bad Request",
                        r#"{"error":{"code":"bad_frame","message_key":"error.bad_frame"}}"#,
                    )
                } else {
                    ("200 OK", r#"{"ok":true}"#)
                };
                bodies.lock().unwrap().push(body);
                let _ = c.write_all(format!("HTTP/1.1 {status}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{answer}", answer.len()).as_bytes());
            });
        }
    });

    let t = Arc::new(CurlTransport {
        base: format!("http://127.0.0.1:{port}"),
        server_ref: "x".into(),
        key: ServerKey::from_seed([3; 32]),
    });
    let refused = Arc::new(AtomicUsize::new(0));
    let (r2, stop3, settings) = (refused.clone(), stop.clone(), quick());
    let run = thread::spawn(move || {
        let services = Services {
            report: Box::new(move || Some(report.clone())),
            refused: Box::new(move || {
                r2.fetch_add(1, Ordering::SeqCst);
            }),
        };
        let health: Arc<dyn Fn() -> String + Send + Sync> =
            Arc::new(|| r#"{"ts":1,"version":"t","checks":[],"metrics":{},"units":{}}"#.to_owned());
        run_forever(t, &settings, health, Some(services), &|_, _| {}, &stop3)
    });
    let health = || {
        let b = bodies.lock().unwrap();
        b.iter().filter(|b| b.contains(r#""t":"health""#)).count()
    };
    let end = Instant::now() + Duration::from_secs(20);
    while refused.load(Ordering::SeqCst) == 0 {
        assert!(Instant::now() < end, "no refusal seen");
        thread::sleep(Duration::from_millis(10));
    }
    let before = health();
    while health() < before + 3 {
        assert!(Instant::now() < end, "health stopped");
        thread::sleep(Duration::from_millis(10));
    }
    stop.store(true, Ordering::SeqCst);
    run.join().unwrap();
    assert_eq!(streams.load(Ordering::SeqCst), 1, "one line all along");
    let sent: Vec<String> = bodies
        .lock()
        .unwrap()
        .iter()
        .filter(|b| b.contains(r#""t":"services""#))
        .cloned()
        .collect();
    assert_eq!(sent.len(), 1);
    assert!(sent[0] == want, "{} bytes of {}", sent[0].len(), want.len());
}

#[test]
fn a_server_is_asked_on_every_open_whether_and_where_the_agent_ssh_is() {
    let dir = crate::agent::key::testdir::TempDir::new("tunnel-door");
    let (closed, config) = (dir.path().join("closed"), dir.path().join("sshd_config"));
    let settings = Settings {
        agent_setup: Some((closed.clone(), config.clone())),
        ..Settings::default()
    };
    let port = |s: &Settings| agent_address(s).map(|a| a.port());

    assert_eq!(
        port(&settings),
        Some(crate::setup::AGENT_PORT),
        "nothing configured yet"
    );
    std::fs::write(&config, "Port 2225\n").unwrap();
    assert_eq!(port(&settings), Some(2225), "setup moved the agent sshd");
    std::fs::write(&closed, "").unwrap();
    assert_eq!(
        port(&settings),
        None,
        "the door was closed: nothing is connected"
    );
    std::fs::remove_file(&closed).unwrap();
    assert_eq!(port(&settings), Some(2225));
    assert_eq!(port(&Settings::pc()), None, "a PC never connects");
}
