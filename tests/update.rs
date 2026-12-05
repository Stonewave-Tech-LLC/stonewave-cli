//! `stonewave update`: the checks of the installers, against a local folder with the layout of the public one (`STONEWAVE_UPDATE_TEST_DIR`,
//! tests only). Every refusal must leave the running program as it was and end with "Nichts wurde installiert.".
//!
//! The program that is told to update is always a COPY of the built binary in a scratch folder, never the one cargo made.

mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use sha2::{Digest, Sha256};

const NEW_VERSION: &str = "99.0.0";
const NEW_COMMIT: &str = "cafe0123";

struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> Scratch {
        let p = std::env::temp_dir().join(format!("sw-update-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(p.join("bin")).unwrap();
        std::fs::create_dir_all(p.join("rel")).unwrap();
        Scratch(p)
    }
    /// The copy of the program that runs `update`.
    fn program(&self) -> PathBuf {
        let name = if cfg!(windows) {
            "stonewave.exe"
        } else {
            "stonewave"
        };
        let p = self.0.join("bin").join(name);
        if !p.exists() {
            std::fs::copy(common::binary_path(), &p).unwrap();
        }
        p
    }
    fn rel(&self) -> PathBuf {
        self.0.join("rel")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn target() -> &'static str {
    if cfg!(windows) {
        "x86_64-windows"
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        "x86_64-linux"
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        "aarch64-linux"
    } else if cfg!(target_arch = "aarch64") {
        "aarch64-macos"
    } else {
        "x86_64-macos"
    }
}

fn file_name(version: &str) -> String {
    format!(
        "stonewave-{version}-{}{}",
        target(),
        if cfg!(windows) { ".exe" } else { "" }
    )
}

fn sha_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A release folder: `latest/manifest.txt` and `<version>/<file>`, with the sum and size the manifest names (changed by the caller to break it).
fn release(dir: &Path, version: &str, commit: &str, content: &[u8], sha: &str, size: usize) {
    let name = file_name(version);
    std::fs::create_dir_all(dir.join("latest")).unwrap();
    std::fs::create_dir_all(dir.join(version)).unwrap();
    std::fs::write(dir.join(version).join(&name), content).unwrap();
    let manifest = format!(
        "stonewave-manifest 1\nversion {version}\ncommit {commit}\nfile {} {sha} {size} {name}\n",
        target()
    );
    std::fs::write(dir.join("latest").join("manifest.txt"), manifest).unwrap();
}

fn good_release(dir: &Path, content: &[u8]) {
    release(
        dir,
        NEW_VERSION,
        NEW_COMMIT,
        content,
        &sha_hex(content),
        content.len(),
    );
}

fn run(program: &Path, rel: &Path, args: &[&str]) -> Output {
    output_of(
        common::offline(Command::new(program).args(args))
            .env("STONEWAVE_UPDATE_TEST_DIR", rel)
            .env("NO_COLOR", "1")
            .stdin(std::process::Stdio::null()),
    )
}

/// Runs a program these tests just copied. On Linux a test that writes a file and starts it at once can meet ETXTBSY ("Text file
/// busy"): another test thread forked in between and its child still holds the write descriptor until its own exec. That is a race
/// of the test harness, not of the program, so the start is tried again for up to two seconds. Any other error still fails.
fn output_of(cmd: &mut Command) -> Output {
    for _ in 0..200 {
        match cmd.output() {
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                std::thread::sleep(std::time::Duration::from_millis(10))
            }
            other => return other.expect("the program runs"),
        }
    }
    cmd.output().expect("the program runs")
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// Nothing was replaced, nothing is left lying around, the answer is a refusal that ends with the installers' sentence.
fn assert_refused(s: &Scratch, before: &[u8], o: &Output, reason: &str) {
    assert_eq!(o.status.code(), Some(3), "{} / {}", out(o), err(o));
    let e = err(o);
    let last = e.lines().rfind(|l| !l.trim().is_empty()).unwrap_or("");
    assert!(
        last.ends_with("Nichts wurde installiert."),
        "last line: {last:?}"
    );
    assert!(e.contains(reason), "{reason:?} in {e}");
    assert_eq!(std::fs::read(s.program()).unwrap(), before, "replaced!");
    let left: Vec<String> = std::fs::read_dir(s.0.join("bin"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(left.len(), 1, "left behind: {left:?}");
}

fn own_version_line() -> String {
    let o = common::stonewave().arg("--version").output().unwrap();
    out(&o).trim().to_owned()
}

// ------------------------------------------------------------------ --check

#[test]
fn check_says_neu_for_a_newer_release_and_exits_1() {
    let s = Scratch::new("new");
    good_release(&s.rel(), b"x");
    let o = run(&s.program(), &s.rel(), &["update", "--check"]);
    assert_eq!(o.status.code(), Some(1), "{}", err(&o));
    let t = out(&o);
    assert!(
        t.contains(&format!("neu: {NEW_VERSION} ({NEW_COMMIT})")),
        "{t}"
    );
    assert!(t.contains("stonewave update"), "{t}");
    // looking changes nothing and fetches no file
    assert_eq!(
        std::fs::read(s.program()).unwrap(),
        std::fs::read(common::binary_path()).unwrap()
    );
}

#[test]
fn check_says_aktuell_for_the_same_version_and_commit() {
    let s = Scratch::new("same");
    let line = own_version_line(); // stonewave <version> (<commit>)
    let (version, commit) = {
        let rest = line.strip_prefix("stonewave ").unwrap();
        let (v, c) = rest.split_once(" (").unwrap();
        (v.to_owned(), c.trim_end_matches(')').to_owned())
    };
    // a made-up release with the program's own version and commit (the commit of a tree with changes is not a release: use a fixed one if so)
    if !commit
        .bytes()
        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        || commit.len() < 7
    {
        return; // a build of a dirty tree cannot equal a release
    }
    release(&s.rel(), &version, &commit, b"x", &sha_hex(b"x"), 1);
    let o = run(&s.program(), &s.rel(), &["update", "--check"]);
    assert_eq!(o.status.code(), Some(0), "{} / {}", out(&o), err(&o));
    assert!(out(&o).contains("aktuell"), "{}", out(&o));
    // and `update` itself has nothing to do
    let o = run(&s.program(), &s.rel(), &["update"]);
    assert_eq!(o.status.code(), Some(0));
    assert!(out(&o).contains("aktuell"));
}

#[test]
fn check_with_an_older_release_is_aktuell_and_says_you_are_ahead() {
    let s = Scratch::new("ahead");
    release(&s.rel(), "0.0.1", "cafe0123", b"x", &sha_hex(b"x"), 1);
    let o = run(&s.program(), &s.rel(), &["update", "--check"]);
    assert_eq!(o.status.code(), Some(0));
    assert!(
        out(&o).contains("neuer als die letzte Veröffentlichung 0.0.1"),
        "{}",
        out(&o)
    );
}

#[test]
fn check_json_is_one_object_with_the_schema_and_a_meaning_in_the_exit_code() {
    let s = Scratch::new("json");
    good_release(&s.rel(), b"x");
    let o = run(&s.program(), &s.rel(), &["update", "--check", "--json"]);
    assert_eq!(o.status.code(), Some(1));
    let t = out(&o);
    assert!(
        !t.contains('\u{1b}') && t.ends_with('\n') && t.trim().lines().count() == 1,
        "{t}"
    );
    let v: serde_json::Value = serde_json::from_str(&t).expect("one JSON object");
    assert_eq!(v["schema"], "stonewave.update/1");
    assert_eq!(v["current"]["version"], env!("CARGO_PKG_VERSION"));
    assert!(v["current"]["commit"].is_string());
    assert_eq!(v["latest"]["version"], NEW_VERSION);
    assert_eq!(v["latest"]["commit"], NEW_COMMIT);
    assert_eq!(v["update_available"], true);
    assert_eq!(v["relation"], "newer_available");
    assert_eq!(v["checked"], true);
    assert!(v["error"].is_null());
    assert_eq!(v["target"], target());
    assert!(v["replace_allowed"].is_boolean());

    // nothing there to read: said, not guessed (latest is null, `checked` is false, exit 3)
    let empty = Scratch::new("json-empty");
    let o = run(
        &empty.program(),
        &empty.rel(),
        &["update", "--check", "--json"],
    );
    assert_eq!(o.status.code(), Some(3));
    let v: serde_json::Value =
        serde_json::from_str(&out(&o)).expect("an object also when it fails");
    assert_eq!(v["schema"], "stonewave.update/1");
    assert!(v["latest"].is_null());
    assert_eq!(v["checked"], false);
    assert_eq!(v["update_available"], false);
    assert!(v["error"].is_string());
}

#[test]
fn a_manifest_in_a_format_nobody_knows_is_not_read() {
    let s = Scratch::new("format");
    std::fs::create_dir_all(s.rel().join("latest")).unwrap();
    std::fs::write(
        s.rel().join("latest").join("manifest.txt"),
        "stonewave-manifest 9\nversion 99.0.0\ncommit cafe0123\n",
    )
    .unwrap();
    let o = run(&s.program(), &s.rel(), &["update", "--check"]);
    assert_eq!(o.status.code(), Some(3));
    assert!(err(&o).contains("Format"), "{}", err(&o));
}

#[test]
fn the_command_line_is_checked() {
    let s = Scratch::new("cli");
    let o = run(&s.program(), &s.rel(), &["update", "--json"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(
        err(&o).contains("--json geht nur mit --check"),
        "{}",
        err(&o)
    );
    let o = run(
        &s.program(),
        &s.rel(),
        &["--lang", "en", "update", "--json"],
    );
    assert_eq!(o.status.code(), Some(2));
    assert!(
        err(&o).contains("--json only works with --check"),
        "{}",
        err(&o)
    );
    assert_eq!(
        run(&s.program(), &s.rel(), &["update", "--bogus"])
            .status
            .code(),
        Some(2)
    );
    assert_eq!(
        run(&s.program(), &s.rel(), &["update", "now"])
            .status
            .code(),
        Some(2)
    );
    let h = run(&s.program(), &s.rel(), &["update", "--help"]);
    assert_eq!(h.status.code(), Some(0));
    assert!(out(&h).contains("Aufruf: stonewave update"));
    assert!(out(&h).contains("Nichts wurde installiert."));
    let h = run(
        &s.program(),
        &s.rel(),
        &["update", "--help", "--lang", "en"],
    );
    assert_eq!(h.status.code(), Some(0));
    assert!(out(&h).contains("Usage: stonewave update"));
    assert!(out(&h).contains("Nichts wurde installiert."));
}

// ------------------------------------------------------------------ update: what is refused

#[test]
fn a_broken_checksum_replaces_nothing() {
    let s = Scratch::new("sum");
    let before = std::fs::read(s.program()).unwrap();
    let content = b"some program";
    release(
        &s.rel(),
        NEW_VERSION,
        NEW_COMMIT,
        content,
        &sha_hex(b"another"),
        content.len(),
    );
    let o = run(&s.program(), &s.rel(), &["update"]);
    assert_refused(&s, &before, &o, "Prüfsumme passt nicht");
}

#[test]
fn a_wrong_size_replaces_nothing() {
    let s = Scratch::new("size");
    let before = std::fs::read(s.program()).unwrap();
    let content = b"some program";
    release(
        &s.rel(),
        NEW_VERSION,
        NEW_COMMIT,
        content,
        &sha_hex(content),
        content.len() + 1,
    );
    let o = run(&s.program(), &s.rel(), &["update"]);
    assert_refused(&s, &before, &o, "Die Größe ist");
}

#[test]
fn an_older_version_is_never_installed() {
    let s = Scratch::new("older");
    let before = std::fs::read(s.program()).unwrap();
    release(&s.rel(), "0.0.1", "cafe0123", b"old", &sha_hex(b"old"), 3);
    let o = run(&s.program(), &s.rel(), &["update"]);
    assert_refused(&s, &before, &o, "neuer als die letzte Veröffentlichung");
}

#[test]
fn a_missing_file_replaces_nothing() {
    let s = Scratch::new("missing");
    let before = std::fs::read(s.program()).unwrap();
    good_release(&s.rel(), b"abc");
    std::fs::remove_file(s.rel().join(NEW_VERSION).join(file_name(NEW_VERSION))).unwrap();
    let o = run(&s.program(), &s.rel(), &["update"]);
    assert_refused(&s, &before, &o, "nicht gefunden");
}

/// Right sum and size, but not signed by the company (Windows: Authenticode; macOS: Developer ID). Linux has no signature to check.
#[test]
#[cfg(any(windows, target_os = "macos"))]
fn an_unsigned_program_replaces_nothing() {
    let s = Scratch::new("unsigned");
    let before = std::fs::read(s.program()).unwrap();
    let content = vec![7u8; 4096];
    good_release(&s.rel(), &content);
    let o = run(&s.program(), &s.rel(), &["update"]);
    assert_refused(&s, &before, &o, "Signatur");
}

/// A program Windows itself signed is a valid signature of someone else: the subject (and the authority) must not match.
#[test]
#[cfg(windows)]
fn a_program_signed_by_someone_else_replaces_nothing() {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    let candidates = [
        "System32\\cmd.exe",
        "System32\\whoami.exe",
        "System32\\curl.exe",
    ];
    let Some(other) = candidates
        .iter()
        .map(|c| Path::new(&root).join(c))
        .find(|p| p.is_file())
    else {
        return;
    };
    let s = Scratch::new("other");
    let before = std::fs::read(s.program()).unwrap();
    let content = std::fs::read(other).unwrap();
    good_release(&s.rel(), &content);
    let o = run(&s.program(), &s.rel(), &["update"]);
    assert_refused(&s, &before, &o, "Signatur abgelehnt");
}

// ------------------------------------------------------------------ Linux: the whole way, with a made-up program

#[cfg(target_os = "linux")]
fn script(line: &str) -> Vec<u8> {
    format!("#!/bin/sh\necho '{line}'\n").into_bytes()
}

#[test]
#[cfg(target_os = "linux")]
fn on_linux_a_good_download_replaces_the_program_in_one_step() {
    let s = Scratch::new("ok");
    let new = script(&format!("stonewave {NEW_VERSION} ({NEW_COMMIT})"));
    good_release(&s.rel(), &new);
    let o = run(&s.program(), &s.rel(), &["update"]);
    assert_eq!(o.status.code(), Some(0), "{} / {}", out(&o), err(&o));
    let t = out(&o);
    for part in [
        "Prüfsumme in Ordnung",
        "Probelauf: stonewave 99.0.0 (cafe0123)",
        "Ersetzt:",
        "Fertig",
    ] {
        assert!(t.contains(part), "{part} in {t}");
    }
    assert_eq!(std::fs::read(s.program()).unwrap(), new);
    // it is the new program now, and it can run
    let v = output_of(Command::new(s.program()).arg("--version"));
    assert_eq!(
        out(&v).trim(),
        format!("stonewave {NEW_VERSION} ({NEW_COMMIT})")
    );
    // no work folder is left
    assert_eq!(std::fs::read_dir(s.0.join("bin")).unwrap().count(), 1);
}

#[test]
#[cfg(target_os = "linux")]
fn on_linux_a_program_that_says_something_else_is_not_put_in_place() {
    let s = Scratch::new("probe");
    let before = std::fs::read(s.program()).unwrap();
    good_release(&s.rel(), &script("stonewave 99.0.0 (other000)"));
    let o = run(&s.program(), &s.rel(), &["update"]);
    assert_refused(&s, &before, &o, "Das Programm sagt");
}

#[test]
#[cfg(target_os = "linux")]
fn a_program_in_a_system_folder_is_only_checked() {
    // the rule itself is unit-tested; here the real command: copy into a folder the test may write only when it is the real /usr/local/bin,
    // which it is not, so the root rule is what is exercised through the environment of a normal run: --check works, the reason is in the JSON
    let s = Scratch::new("server");
    good_release(&s.rel(), b"x");
    let o = run(&s.program(), &s.rel(), &["update", "--check", "--json"]);
    let v: serde_json::Value = serde_json::from_str(&out(&o)).unwrap();
    let root = Command::new("id")
        .arg("-u")
        .output()
        .map(|o| out(&o).trim() == "0")
        .unwrap_or(false);
    assert_eq!(v["replace_allowed"], !root);
}

#[test]
fn the_same_version_from_another_commit_is_an_own_build_and_is_not_replaced() {
    let s = Scratch::new("other-build");
    let before = std::fs::read(s.program()).unwrap();
    release(
        &s.rel(),
        env!("CARGO_PKG_VERSION"),
        "cafe0123",
        b"x",
        &sha_hex(b"x"),
        1,
    );
    let o = run(&s.program(), &s.rel(), &["update", "--check"]);
    assert_eq!(o.status.code(), Some(0), "{}", err(&o));
    assert!(
        out(&o).contains(&format!("Eigener Build {}", env!("CARGO_PKG_VERSION"))),
        "{}",
        out(&o)
    );
    assert!(out(&o).contains(&format!(
        "veröffentlicht ist {} (cafe0123)",
        env!("CARGO_PKG_VERSION")
    )));
    let o = run(&s.program(), &s.rel(), &["update", "--check", "--json"]);
    assert_eq!(o.status.code(), Some(0));
    let v: serde_json::Value = serde_json::from_str(&out(&o)).unwrap();
    assert_eq!(v["relation"], "other_build");
    assert_eq!(v["update_available"], false);
    let o = run(&s.program(), &s.rel(), &["update"]);
    assert_refused(
        &s,
        &before,
        &o,
        "Das ist ein eigener Build. Ersetzen nur mit dem Installer",
    );
}

#[test]
fn the_text_is_german_by_default_english_on_request_and_the_json_is_one_form() {
    let s = Scratch::new("lang");
    good_release(&s.rel(), b"a new program");
    let program = s.program();
    // `--check`: a newer release exists, exit code 1 in both languages
    let de = run(&program, &s.rel(), &["update", "--check"]);
    let en = run(&program, &s.rel(), &["--lang", "en", "update", "--check"]);
    let en_after = run(&program, &s.rel(), &["update", "--check", "--lang=en"]);
    assert_eq!((de.status.code(), en.status.code()), (Some(1), Some(1)));
    assert_eq!(out(&en), out(&en_after));
    assert!(
        out(&de).contains("neu: 99.0.0") && out(&de).contains("du hast"),
        "{}",
        out(&de)
    );
    assert!(
        out(&en).contains("new: 99.0.0") && out(&en).contains("you have"),
        "{}",
        out(&en)
    );
    assert!(
        !out(&en).contains("neu:") && !out(&en).contains("du hast"),
        "{}",
        out(&en)
    );
    // the JSON is the same in both
    let jde = run(&program, &s.rel(), &["update", "--check", "--json"]);
    let jen = run(
        &program,
        &s.rel(),
        &["update", "--check", "--json", "--lang", "en"],
    );
    assert_eq!(out(&jde), out(&jen));
    // a release that is broken: the refusal is German by default and English on request, and ends with the installers' sentence in both
    let bad = Scratch::new("lang-bad");
    release(
        &bad.rel(),
        NEW_VERSION,
        NEW_COMMIT,
        b"abc",
        &sha_hex(b"other"),
        3,
    );
    let program = bad.program();
    let de = run(&program, &bad.rel(), &["update"]);
    let en = run(&program, &bad.rel(), &["--lang", "en", "update"]);
    assert_eq!((de.status.code(), en.status.code()), (Some(3), Some(3)));
    assert!(
        err(&de).contains("Die Prüfsumme passt nicht zum Manifest"),
        "{}",
        err(&de)
    );
    assert!(
        err(&en).contains("The checksum does not match the manifest"),
        "{}",
        err(&en)
    );
    for e in [err(&de), err(&en)] {
        assert!(e.trim_end().ends_with("Nichts wurde installiert."), "{e}");
    }
    assert!(out(&en).contains("Latest version") && out(&de).contains("Neueste Version"));
    // and a broken check: the JSON error is German in both, the text error follows the language
    let broken = Scratch::new("lang-broken");
    std::fs::create_dir_all(broken.rel().join("latest")).unwrap();
    std::fs::write(
        broken.rel().join("latest").join("manifest.txt"),
        "stonewave-manifest 9\nversion 99.0.0\ncommit cafe0123\n",
    )
    .unwrap();
    let program = broken.program();
    let jde = run(&program, &broken.rel(), &["update", "--check", "--json"]);
    let jen = run(
        &program,
        &broken.rel(),
        &["--lang", "en", "update", "--check", "--json"],
    );
    assert_eq!(out(&jde), out(&jen));
    assert!(out(&jde).contains("Format"), "{}", out(&jde));
    let en = run(
        &program,
        &broken.rel(),
        &["--lang", "en", "update", "--check"],
    );
    assert!(
        err(&en).contains("format this program does not know"),
        "{}",
        err(&en)
    );
}
