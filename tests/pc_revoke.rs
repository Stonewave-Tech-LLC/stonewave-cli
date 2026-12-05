//! `stonewave revoke` on a Windows PC, with the real binary, and only as far as it is safe: the preview (`--dry-run`) and the refusals.
//! The binary asks Windows about the task `Stonewave-PC` (read only), so these tests never run a real revoke: ending and deleting
//! happen in the unit tests of `src/pc_revoke.rs`, with a made-up machine. The files of the PC are made up in a profile folder of the
//! test (`LOCALAPPDATA`).
#![cfg(windows)]

mod common;

use std::path::{Path, PathBuf};
use std::process::Output;

const REF: &str = "11111111-1111-4111-8111-111111111111.22222222-2222-4222-8222-222222222222";

struct Local(PathBuf);

impl Local {
    fn new(name: &str) -> Local {
        let dir =
            std::env::temp_dir().join(format!("stonewave-pc-revoke-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Local(dir)
    }

    fn enrolled(&self) {
        let server = self.0.join("stonewave").join("server");
        std::fs::create_dir_all(&server).unwrap();
        std::fs::write(
            server.join("server.json"),
            format!(
                r#"{{"server_ref":"{REF}","relay":"https://relay.example.test","company":"acme","name":"office-pc"}}"#
            ),
        )
        .unwrap();
        std::fs::write(server.join("server.key"), "SECRET-SEED-DO-NOT-SHOW").unwrap();
    }

    fn files(&self) -> Vec<String> {
        fn walk(dir: &Path, out: &mut Vec<String>) {
            for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let p = e.path();
                out.push(p.to_string_lossy().into_owned());
                if p.is_dir() {
                    walk(&p, out);
                }
            }
        }
        let mut v = Vec::new();
        walk(&self.0, &mut v);
        v.sort();
        v
    }
}

impl Drop for Local {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn run(local: &Path, args: &[&str]) -> Output {
    common::stonewave()
        .args(args)
        .env("LOCALAPPDATA", local)
        .env("NO_COLOR", "1")
        .env("TERM", "dumb")
        .stdin(std::process::Stdio::null())
        .output()
        .expect("the binary runs")
}

fn text(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

#[test]
fn the_preview_of_a_connected_pc_changes_nothing() {
    for (lang, plan, dry) in [
        (
            "de",
            "Diesen PC von Wave trennen?",
            "Probelauf: Es wurde nichts geändert.",
        ),
        (
            "en",
            "Disconnect this PC from Wave?",
            "Dry run: nothing was changed.",
        ),
    ] {
        let l = Local::new(&format!("preview-{lang}"));
        l.enrolled();
        let before = l.files();
        let o = run(&l.0, &["revoke", "--dry-run", "--lang", lang]);
        let t = text(&o);
        assert_eq!(o.status.code(), Some(0), "{t}");
        assert!(t.contains(plan) && t.contains(dry), "{t}");
        assert!(!t.contains("SECRET") && !t.contains("sudo"), "{t}");
        assert_eq!(l.files(), before, "a preview writes nothing");
        // the same under the other name
        let o = run(&l.0, &["server", "revoke", "--dry-run", "--lang", lang]);
        assert_eq!(o.status.code(), Some(0), "{}", text(&o));
    }
}

#[test]
fn a_pc_that_is_not_connected_has_nothing_to_disconnect() {
    let l = Local::new("none");
    let o = run(&l.0, &["revoke", "--dry-run"]);
    let t = text(&o);
    assert_eq!(o.status.code(), Some(0), "{t}");
    // (a real task of this name on the PC running the test would show the plan instead: both are a calm exit 0)
    assert!(
        t.contains("Es gibt nichts zu trennen.") || t.contains("Probelauf"),
        "{t}"
    );
    assert!(l.files().is_empty(), "nothing is written: {:?}", l.files());
}

#[test]
fn an_admin_device_is_a_linux_thing_and_json_is_refused() {
    let l = Local::new("refusals");
    assert_eq!(
        run(&l.0, &["revoke", "--dry-run", "--device", "x"])
            .status
            .code(),
        Some(4)
    );
    assert_eq!(run(&l.0, &["revoke", "--json"]).status.code(), Some(2));
}
