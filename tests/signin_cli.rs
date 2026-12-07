//! `stonewave login | logout | whoami | company show` as a script sees them: the real binary and the real `curl`, a made-up account and Wave
//! on this machine, a temporary home folder, and **the keychain switched off** (`STONEWAVE_KEYCHAIN=off`), so nothing here ever touches
//! the keychain of the person who runs the tests. What is stored in a keychain is tested in `src/agent/signin/tests.rs` with a fake one.

mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

const TOKEN: &str = "binary-test-access-token-0123456789";
const STARTED: &str = r#"{"device_code":"abcdefghijklmnopqrstuvwxyz0123456789ABCDEFG","user_code":"WAVE-7K4Q-X2MP","verification_uri":"http://127.0.0.1/link","expires_in":600,"interval":1,"words":["amber","river","cedar","fox"]}"#;

struct Home(PathBuf);

impl Home {
    fn new() -> Home {
        static N: AtomicU32 = AtomicU32::new(0);
        let p = std::env::temp_dir().join(format!(
            "swsignin-cli-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&p).unwrap();
        Home(p)
    }

    fn command(&self) -> Command {
        let tmp = self.0.join("tmp");
        std::fs::create_dir_all(&tmp).unwrap();
        let mut c = common::stonewave();
        c.env("HOME", &self.0)
            .env("USERPROFILE", &self.0)
            .env("APPDATA", self.0.join("roaming"))
            .env("LOCALAPPDATA", self.0.join("local"))
            .env("STONEWAVE_KEYCHAIN", "off")
            // whatever the program writes to a temporary folder lands here, where the test looks
            .env("TMPDIR", &tmp)
            .env("TMP", &tmp)
            .env("TEMP", &tmp)
            .env("STONEWAVE_NO_ANIM", "1")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("NO_COLOR")
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY");
        c
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn files_under(p: &Path, out: &mut String) {
    if let Ok(rd) = std::fs::read_dir(p) {
        for e in rd.flatten() {
            let path = e.path();
            if path.is_dir() {
                files_under(&path, out);
            } else {
                out.push_str(&path.to_string_lossy());
                out.push('\n');
                out.push_str(&String::from_utf8_lossy(
                    &std::fs::read(&path).unwrap_or_default(),
                ));
            }
        }
    }
}

fn have_curl() -> bool {
    Command::new("curl")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// A made-up account and Wave in one: answers the three requests of a sign-in in order, and records (request line, authorization, body).
type Logged = Vec<(String, String, String)>;

fn serve(routes: Vec<(&'static str, u16, String)>) -> (String, std::thread::JoinHandle<Logged>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = format!("http://{}", l.local_addr().unwrap());
    let h = std::thread::spawn(move || {
        let mut log = vec![];
        for (want, status, body) in routes {
            let (s, _) = l.accept().unwrap();
            let mut rd = BufReader::new(s.try_clone().unwrap());
            let mut line = String::new();
            rd.read_line(&mut line).unwrap();
            let (mut auth, mut len) = (String::new(), 0usize);
            loop {
                let mut h = String::new();
                rd.read_line(&mut h).unwrap();
                if h.trim().is_empty() {
                    break;
                }
                let low = h.to_ascii_lowercase();
                if let Some(v) = low.strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap();
                }
                if low.starts_with("authorization:") {
                    auth = h.split_once(':').unwrap().1.trim().to_owned();
                }
            }
            let mut b = vec![0; len];
            rd.read_exact(&mut b).unwrap();
            assert_eq!(line.trim(), format!("{want} HTTP/1.1"));
            log.push((line.trim().to_owned(), auth, String::from_utf8(b).unwrap()));
            let mut s = s;
            write!(s, "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).unwrap();
        }
        log
    });
    (addr, h)
}

#[test]
fn login_through_the_real_binary_never_lets_the_token_out_even_where_it_cannot_be_kept() {
    if !have_curl() {
        eprintln!("curl not installed: skipped");
        return;
    }
    let me = r#"{"member":{"id":"m-1","display_name":"Ada Beispiel","role":"admin"},"company":{"id":"c-1","name":"Acme GmbH","slug":"acme"},"token":{"expires_at":"2099-01-01T00:00:00Z"}}"#;
    let approved =
        format!(r#"{{"access_token":"{TOKEN}","token_type":"Bearer","expires_in":900}}"#);
    let (addr, server) = serve(vec![
        ("POST /v1/device/code", 200, STARTED.to_owned()),
        ("POST /v1/device/token", 200, approved),
        ("GET /v1/cli/me", 200, me.to_owned()),
    ]);
    let home = Home::new();
    let out = home
        .command()
        .args([
            "login",
            "--no-browser",
            "--account",
            &common::loopback(&addr),
            "--wave",
            &common::loopback(&addr),
        ])
        .output()
        .unwrap();
    let log = server.join().unwrap();
    let all = text(&out);
    // the sign-in asked for a CLI token, and Wave was asked with it as a Bearer, with GET
    assert!(log[0].2.contains(r#""purpose":"cli""#), "{}", log[0].2);
    assert_eq!(log[2].1, format!("Bearer {TOKEN}"));
    // the code and the words are on the screen, in German
    for t in [
        "WAVE-7K4Q-X2MP",
        "amber · river · cedar · fox",
        "Angemeldet",
        "Ada Beispiel · Acme GmbH",
    ] {
        assert!(all.contains(t), "{t}:\n{all}");
    }
    // without a keychain nothing is kept, and the screen says so; the exit code is not "done"
    assert!(
        all.contains("keinen Schlüsselbund") || all.contains("ausgeschaltet"),
        "{all}"
    );
    assert_eq!(out.status.code(), Some(1), "{all}");
    // the token is in no output and in no file the program wrote
    assert!(!all.contains(TOKEN), "token on the screen:\n{all}");
    let mut files = String::new();
    files_under(&home.0, &mut files);
    assert!(!files.contains(TOKEN), "token in a file:\n{files}");
}

#[test]
fn reading_without_a_sign_in_is_one_sentence_on_stderr_and_nothing_on_stdout() {
    let home = Home::new();
    for args in [
        &["whoami"][..],
        &["whoami", "--json"],
        &["company", "show"],
        &["company", "show", "--json"],
        &["fleet"],
        &["fleet", "--json"],
        &["account"],
        &["account", "--json"],
    ] {
        let out = home.command().args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert!(
            out.stdout.is_empty(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stdout)
        );
        let err = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(err.contains("Schlüsselbund"), "{args:?}: {err}");
        assert_eq!(err.trim().lines().count(), 1, "one sentence: {err}");
    }
}

#[test]
fn logout_without_a_keychain_says_so_and_the_command_line_is_checked() {
    let home = Home::new();
    let out = home.command().arg("logout").output().unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(text(&out).contains("Schlüsselbund"), "{}", text(&out));
    let out = home.command().args(["company"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    let out = home.command().args(["login", "--json"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    let out = home.command().args(["whoami", "--help"]).output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    let t = text(&out);
    for w in [
        "login",
        "logout",
        "whoami",
        "company show",
        "stonewave.whoami/1",
        "stonewave.company/1",
        "fleet",
        "stonewave.fleet/1",
        "Schlüsselbund",
    ] {
        assert!(t.contains(w), "{w}: {t}");
    }
    // English on request, before or after the command
    let en = home
        .command()
        .args(["--lang", "en", "whoami", "--help"])
        .output()
        .unwrap();
    assert_eq!(en.status.code(), Some(0));
    let en = text(&en);
    assert!(
        en.contains("keychain") && !en.contains("Schlüsselbund"),
        "{en}"
    );
}

#[test]
fn reading_without_a_sign_in_speaks_english_when_asked_and_the_exit_code_is_the_same() {
    let home = Home::new();
    for args in [
        &["whoami"][..],
        &["company", "show"],
        &["fleet"],
        &["whoami", "--json"],
    ] {
        let de = home.command().args(args).output().unwrap();
        let mut front = vec!["--lang", "en"];
        front.extend(args);
        let en = home.command().args(&front).output().unwrap();
        assert_eq!(de.status.code(), Some(1), "{args:?}");
        assert_eq!(en.status.code(), Some(1), "{front:?}");
        assert!(en.stdout.is_empty() && de.stdout.is_empty());
        let (de, en) = (
            String::from_utf8_lossy(&de.stderr).into_owned(),
            String::from_utf8_lossy(&en.stderr).into_owned(),
        );
        assert!(
            de.contains("Schlüsselbund") && !de.contains("keychain"),
            "{de}"
        );
        assert!(
            en.contains("keychain") && !en.contains("Schlüsselbund"),
            "{en}"
        );
        assert_eq!(en.trim().lines().count(), 1, "one sentence: {en}");
    }
}
