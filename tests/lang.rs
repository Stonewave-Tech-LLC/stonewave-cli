//! One language: German is the default for every text for people, `--lang en` switches to English, before or after the command, and JSON
//! never changes. The real binary is run. What the server commands print depends on the system (on a Windows PC or a Mac they print the
//! calm line, see `not_a_server.rs`), so the Linux-only parts return early elsewhere.

use std::process::{Command, Output};

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_stonewave"))
        .args(args)
        .env("NO_COLOR", "1")
        .env("TERM", "dumb")
        // a German or English locale changes nothing: the language is `--lang`
        .env("LANG", "en_US.UTF-8")
        .env("LC_ALL", "en_US.UTF-8")
        .stdin(std::process::Stdio::null())
        .output()
        .expect("the binary runs")
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

#[test]
fn the_help_is_german_by_default_and_english_with_the_flag_anywhere() {
    let de = out(&run(&["--help"]));
    assert!(
        de.contains("Aufruf: stonewave") && de.contains("Befehle:"),
        "{de}"
    );
    assert!(!de.contains("Usage:"), "{de}");
    let en = out(&run(&["--help", "--lang", "en"]));
    assert!(
        en.contains("Usage: stonewave") && en.contains("Commands:"),
        "{en}"
    );
    assert!(!en.contains("Aufruf"), "{en}");
    // before, after, with `=`, after a subcommand: the same help
    for args in [
        &["--lang", "en", "--help"][..],
        &["--lang=en", "--help"][..],
        &["server", "--help", "--lang", "en"][..],
        &["server", "--lang", "en", "updates", "--help"][..],
        &["doctor", "--lang", "en", "--help"][..],
    ] {
        assert_eq!(out(&run(args)), en, "{args:?}");
    }
    // `--lang de` is the default, said out loud; every subcommand help is the one help
    for args in [
        &["--lang", "de", "--help"][..],
        &["status", "--help"][..],
        &["server", "logs", "--help", "--lang=de"][..],
    ] {
        assert_eq!(out(&run(args)), de, "{args:?}");
    }
    // the same commands in both languages, and the demo rule is said in both
    assert!(de.contains("`status --demo` ist davon nicht betroffen"));
    assert!(en.contains("`status --demo` is not affected"));
}

#[test]
fn a_wrong_language_is_a_wrong_command_line() {
    for args in [
        &["--lang", "fr", "--help"][..],
        &["doctor", "--lang=fr"][..],
        &["doctor", "--lang"][..],
        &["agent", "status", "--lang", "xx"][..],
    ] {
        let o = run(args);
        assert_eq!(o.status.code(), Some(2), "{args:?}");
        let err = String::from_utf8_lossy(&o.stderr).into_owned();
        assert!(err.contains("--lang"), "{args:?}: {err}");
    }
}

#[test]
fn the_agent_help_names_the_global_flag_and_the_new_default() {
    let t = out(&run(&["agent", "--help"]));
    assert!(
        t.contains("--lang <de|en>") && t.contains("default: de"),
        "{t}"
    );
    assert!(!t.contains("from your locale"), "{t}");
    // before the word `agent`, too
    assert_eq!(out(&run(&["--lang", "en", "agent", "--help"])), t);
}

#[test]
fn the_text_of_every_server_command_follows_lang_on_linux() {
    if !cfg!(target_os = "linux") {
        return;
    }
    // (command, German marker, English marker): the first line of each screen says it
    let cases: [(&[&str], &str, &str); 4] = [
        (&["doctor"], "Prüfe ", "Checking "),
        (
            &["doctor", "--health"],
            "Laufzeit und Kernel",
            "Uptime and kernel",
        ),
        (
            &["server", "updates"],
            "Es wird nichts eingespielt",
            "Nothing is installed",
        ),
        (&["server", "logs", "--since", "5m"], "letzte 5m", "last 5m"),
    ];
    for (args, de_word, en_word) in cases {
        let de = out(&run(args));
        assert!(
            de.contains(de_word) && !de.contains(en_word),
            "{args:?}\n{de}"
        );
        let mut front = vec!["--lang", "en"];
        front.extend(args);
        let mut back = args.to_vec();
        back.extend(["--lang", "en"]);
        for a in [front, back] {
            let en = out(&run(&a));
            assert!(en.contains(en_word) && !en.contains(de_word), "{a:?}\n{en}");
        }
    }
    // status: set up or not, readable or not, the sentence is German, then English
    let de = out(&run(&["status"]));
    assert!(
        de.contains("nicht eingerichtet") || de.contains("sudo") || de.contains("Server"),
        "{de}"
    );
    let en = out(&run(&["status", "--lang", "en"]));
    assert!(
        en.contains("Not set up") || en.contains("Needs sudo") || en.contains("Server"),
        "{en}"
    );
    assert!(
        !en.contains("nicht eingerichtet") && !en.contains("Dafür brauchst"),
        "{en}"
    );
}

/// Digits change from one run to the next (times, milliseconds, line counts), so only the shape is compared; the lines of a log differ
/// from one second to the next, and whether the network answers can too, so those are left out.
fn shape(o: &Output) -> String {
    let mut v: serde_json::Value =
        serde_json::from_str(out(o).trim()).expect("one JSON object on stdout");
    fn strip(v: &mut serde_json::Value) {
        match v {
            serde_json::Value::Object(m) => {
                m.remove("lines");
                // whether the network answers can change between two runs; the other checks cannot
                if m.get("id").and_then(|i| i.as_str()) == Some("outbound") {
                    m.remove("level");
                    m.remove("detail");
                }
                m.remove("passed");
                m.values_mut().for_each(strip);
            }
            serde_json::Value::Array(a) => a.iter_mut().for_each(strip),
            _ => {}
        }
    }
    strip(&mut v);
    v.to_string()
        .chars()
        .map(|c| if c.is_ascii_digit() { '#' } else { c })
        .collect()
}

/// Doctor, status, updates and logs print the same JSON in German and in English: no key and no value depends on `--lang`.
#[test]
fn the_json_is_the_same_in_both_languages() {
    for args in [
        &["doctor", "--json"][..],
        &["doctor", "--health", "--json"][..],
        &["status", "--json"][..],
        &["server", "updates", "--json"][..],
        &["server", "logs", "--json", "--since", "1m"][..],
    ] {
        let plain = run(args);
        let mut de_args = args.to_vec();
        de_args.extend(["--lang", "de"]);
        let mut en_args = args.to_vec();
        en_args.extend(["--lang", "en"]);
        let mut en_front = vec!["--lang", "en"];
        en_front.extend(args);
        let de = run(&de_args);
        let en = run(&en_args);
        let en2 = run(&en_front);
        if args[0] != "doctor" {
            // (the exit code of `doctor` depends on the network, see `shape`)
            for other in [&de, &en, &en2] {
                assert_eq!(plain.status.code(), other.status.code(), "{args:?}");
            }
        }
        let want = shape(&plain);
        assert_eq!(shape(&de), want, "{args:?}");
        assert_eq!(shape(&en), want, "{args:?}");
        assert_eq!(shape(&en2), want, "{args:?}");
        // and nothing English or German was added to it: the `*_de` fields stay where they were
        assert!(!want.contains("\"lang\""), "{want}");
    }
}
