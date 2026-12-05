//! One language: German is the default for every text for people, `--lang en` switches to English, before or after the command, and JSON
//! never changes. The real binary is run. What the server commands print depends on the system (on a Windows PC or a Mac they print the
//! calm line, see `not_a_server.rs`), so the Linux-only parts return early elsewhere.

mod common;

use std::process::Output;

fn run(args: &[&str]) -> Output {
    let mut c = common::stonewave();
    // on a Windows PC `status`, `server logs` and `server updates` read the files of the PC: here a profile folder with nothing in it,
    // whatever PC the test runs on
    if cfg!(windows)
        && ["status", "logs", "updates"]
            .iter()
            .any(|w| args.contains(w))
    {
        c.env(
            "LOCALAPPDATA",
            std::env::temp_dir().join("stonewave-test-no-pc-here"),
        );
    }
    c.args(args)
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
    assert!(de.contains("`connect --demo` und `status --demo` sind davon nicht betroffen"));
    assert!(en.contains("`connect --demo` and `status --demo` are not affected"));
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
        t.contains("--lang <de|en>") && t.contains("Standard: de"),
        "{t}"
    );
    assert!(t.starts_with("Aufruf: stonewave agent"), "{t}");
    let en = out(&run(&["--lang", "en", "agent", "--help"]));
    assert!(
        en.starts_with("Usage: stonewave agent") && en.contains("default: de"),
        "{en}"
    );
    assert!(!en.contains("from your locale"), "{en}");
    // before or after the word `agent`, with `=`: the same English help
    assert_eq!(out(&run(&["agent", "--help", "--lang", "en"])), en);
    assert_eq!(out(&run(&["agent", "--lang=en", "--help"])), en);
}

/// (arguments, a word the German help must have, a word the English help must have)
const HELPS: [(&[&str], &str, &str); 7] = [
    (&["agent", "--help"], "Befehle:", "Commands:"),
    (&["agent", "connect", "--help"], "Befehle:", "Commands:"),
    (&["agent", "station", "--help"], "Posteingang", "inbox"),
    (&["update", "--help"], "Optionen:", "Options:"),
    (&["login", "--help"], "Schlüsselbund", "keychain"),
    (&["whoami", "--help"], "Schlüsselbund", "keychain"),
    (&["fleet", "--help"], "Freigaben", "approvals"),
];

#[test]
fn the_help_of_every_command_is_german_by_default_and_english_with_the_flag() {
    for (args, de_word, en_word) in HELPS {
        let o = run(args);
        assert_eq!(o.status.code(), Some(0), "{args:?}");
        let de = out(&o);
        assert!(
            de.contains(de_word) && !de.contains(en_word),
            "{args:?}\n{de}"
        );
        let mut front = vec!["--lang", "en"];
        front.extend(args);
        let mut back = args.to_vec();
        back.extend(["--lang=en"]);
        for a in [front, back] {
            let o = run(&a);
            assert_eq!(o.status.code(), Some(0), "{a:?}");
            let en = out(&o);
            assert!(en.contains(en_word) && !en.contains(de_word), "{a:?}\n{en}");
        }
    }
    // `company` and `logout` are the one help of `login`
    assert_eq!(
        out(&run(&["company", "--help"])),
        out(&run(&["login", "--help"]))
    );
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

#[test]
fn the_mistakes_of_the_command_line_are_german_by_default_with_the_same_exit_code() {
    // (arguments, German words, English words): every one is exit code 2
    let cases: [(&[&str], &str, &str); 9] = [
        (
            &["--bogus"],
            "unbekannte Option --bogus",
            "unknown option --bogus",
        ),
        (
            &["deploy"],
            "unbekannter Befehl deploy",
            "unknown command deploy",
        ),
        (
            &["status", "extra"],
            "unerwartetes Argument extra",
            "unexpected argument extra",
        ),
        (&["--json"], "--json geht nur mit", "--json only works with"),
        (
            &["server"],
            "server braucht eins von",
            "server needs one of",
        ),
        (
            &["agent", "--bogus"],
            "unbekannte Option --bogus",
            "unknown option --bogus",
        ),
        (
            &["agent", "run"],
            "braucht einen Befehl nach `--`",
            "needs a command after `--`",
        ),
        (
            &["update", "--json"],
            "--json geht nur mit --check",
            "--json only works with --check",
        ),
        (
            &["whoami", "--bogus"],
            "unbekannte Option --bogus",
            "unknown option --bogus",
        ),
    ];
    for (args, de_words, en_words) in cases {
        let de = run(args);
        assert_eq!(de.status.code(), Some(2), "{args:?}");
        let e = err(&de);
        assert!(
            e.contains(de_words) && e.contains("Hilfe: `stonewave"),
            "{args:?}: {e}"
        );
        assert!(
            !e.contains(en_words) && !e.contains("Try `"),
            "{args:?}: {e}"
        );
        let mut front = vec!["--lang", "en"];
        front.extend(args);
        let o = run(&front);
        assert_eq!(o.status.code(), Some(2), "{front:?}");
        let e = err(&o);
        assert!(
            e.contains(en_words) && e.contains("Try `stonewave"),
            "{front:?}: {e}"
        );
        assert!(
            !e.contains(de_words) && !e.contains("Hilfe:"),
            "{front:?}: {e}"
        );
    }
}

#[test]
fn the_json_of_the_agent_side_commands_does_not_depend_on_the_language() {
    // no agent connected: one JSON object, the same in both languages (`reason` stays English)
    let home = std::env::temp_dir().join(format!("swlang-home-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let run_home = |args: &[&str]| {
        common::stonewave()
            .args(args)
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("APPDATA", home.join("roaming"))
            .env("LOCALAPPDATA", home.join("local"))
            .env("STONEWAVE_KEYCHAIN", "off")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("XDG_STATE_HOME")
            .stdin(std::process::Stdio::null())
            .output()
            .expect("the binary runs")
    };
    let de = run_home(&["agent", "status", "--json"]);
    let en = run_home(&["agent", "status", "--json", "--lang", "en"]);
    let en_front = run_home(&["--lang", "en", "agent", "status", "--json"]);
    let _ = std::fs::remove_dir_all(&home);
    assert_eq!(de.status.code(), en.status.code());
    assert_eq!(out(&de), out(&en));
    assert_eq!(out(&de), out(&en_front));
    assert!(out(&de).contains("\"connected\":false"), "{}", out(&de));
    assert!(out(&de).contains("no agent is connected"), "{}", out(&de));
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
    // a run of digits becomes one `#`: a number that gains a digit between two runs (an uptime of 99 s, then 100 s) is still the same shape
    let mut out = String::new();
    for c in v.to_string().chars() {
        if c.is_ascii_digit() {
            if !out.ends_with('#') {
                out.push('#');
            }
        } else {
            out.push(c);
        }
    }
    out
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

/// On a Windows PC `doctor` has checks of its own: German by default, English with `--lang en` before or after the command, and the JSON is
/// the same in both (a made-up value of one run, such as milliseconds, aside: see `shape`).
#[test]
fn the_pc_doctor_follows_lang_on_windows() {
    if !cfg!(windows) {
        return;
    }
    let de = out(&run(&["doctor"]));
    assert!(
        de.contains("Dieser Rechner · Windows-PC") && de.contains("Verbindung zu Stonewave"),
        "{de}"
    );
    assert!(de.contains("noch nicht verbunden") || de.contains("verbunden"));
    assert!(
        !de.contains("This computer") && !de.contains("Outbound"),
        "{de}"
    );
    for args in [
        &["doctor", "--lang", "en"][..],
        &["--lang", "en", "doctor"],
        &["server", "check", "--lang=en"],
    ] {
        let en = out(&run(args));
        assert!(
            en.contains("This computer · Windows PC") && en.contains("Outbound"),
            "{args:?}\n{en}"
        );
        assert!(
            !en.contains("Dieser Rechner") && !en.contains("Festplatte"),
            "{en}"
        );
    }
    // the JSON names the English words in every language, and nothing of the German text
    let j = out(&run(&["doctor", "--json", "--lang", "en"]));
    assert!(!j.contains("Festplatte") && !j.contains("frei auf"), "{j}");
    assert_eq!(
        shape(&run(&["doctor", "--json"])),
        shape(&run(&["doctor", "--json", "--lang", "en"]))
    );
}

/// On a Windows PC `status` is German by default and English with `--lang en` before or after the command, and its JSON is the same in
/// both. (The files of a connected PC are in `tests/pc_status.rs`; here the PC has nothing, so every runner gets the same answer.)
#[test]
fn the_pc_status_follows_lang_on_windows() {
    if !cfg!(windows) {
        return;
    }
    let de = out(&run(&["status"]));
    assert!(de.contains("noch nicht verbunden"), "{de}");
    assert!(!de.contains("not connected yet"), "{de}");
    for args in [
        &["status", "--lang", "en"][..],
        &["--lang", "en", "status"],
        &["server", "status", "--lang=en"],
    ] {
        let en = out(&run(args));
        assert!(
            en.contains("not connected yet"),
            "{args:?}
{en}"
        );
        assert!(
            !en.contains("noch nicht verbunden"),
            "{args:?}
{en}"
        );
    }
    assert_eq!(
        shape(&run(&["status", "--json"])),
        shape(&run(&["status", "--json", "--lang", "en"]))
    );
}

/// The object without its time, as one string: the two languages must give the same bytes.
fn without_ts(o: &Output) -> String {
    let mut v: serde_json::Value =
        serde_json::from_str(out(o).trim()).expect("one JSON object on stdout");
    v.as_object_mut().unwrap().remove("ts");
    v.to_string()
}

/// On a Windows PC `server updates` and `server logs` are German by default and English with `--lang en` before or after the command; their
/// JSON is the same bytes in both languages. (The files are made up: a profile folder with a log folder in it.)
#[test]
fn the_pc_logs_and_updates_follow_lang_on_windows() {
    if !cfg!(windows) {
        return;
    }
    let local = std::env::temp_dir().join(format!("sw-lang-pc-{}", std::process::id()));
    let logs = local.join("stonewave").join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    std::fs::write(
        logs.join("stonewaved.log"),
        "daemon: line without a time
daemon: connection failed
",
    )
    .unwrap();
    std::fs::write(
        logs.join("audit.jsonl"),
        "{\"event\":\"connect.start\",\"result\":\"ok\"}
",
    )
    .unwrap();
    let run_pc = |args: &[&str]| {
        common::stonewave()
            .args(args)
            .env("NO_COLOR", "1")
            .env("TERM", "dumb")
            .env("LANG", "en_US.UTF-8")
            .env("LC_ALL", "en_US.UTF-8")
            .env("LOCALAPPDATA", &local)
            .stdin(std::process::Stdio::null())
            .output()
            .expect("the binary runs")
    };
    // updates
    let de = out(&run_pc(&["server", "updates"]));
    assert!(
        de.contains("Es wird nichts eingespielt") && de.contains("Neustart nötig"),
        "{de}"
    );
    assert!(
        !de.contains("Nothing is installed") && !de.contains("Restart needed"),
        "{de}"
    );
    for args in [
        &["server", "updates", "--lang", "en"][..],
        &["--lang", "en", "server", "updates"],
        &["server", "--lang=en", "updates"],
    ] {
        let en = out(&run_pc(args));
        assert!(
            en.contains("Nothing is installed") && en.contains("Restart needed"),
            "{args:?}
{en}"
        );
        assert!(
            !en.contains("Es wird nichts") && !en.contains("Neustart"),
            "{en}"
        );
    }
    // logs
    let de = out(&run_pc(&["server", "logs", "--since", "1h"]));
    assert!(
        de.starts_with(
            "Logs · PC · letzte 1h
"
        ),
        "{de}"
    );
    assert!(de.contains("daemon: connection failed"), "{de}");
    for args in [
        &["server", "logs", "--since", "1h", "--lang", "en"][..],
        &["--lang", "en", "server", "logs", "--since", "1h"],
    ] {
        let en = out(&run_pc(args));
        assert!(
            en.starts_with(
                "Logs · PC · last 1h
"
            ),
            "{args:?}
{en}"
        );
        assert!(!en.contains("letzte"), "{en}");
        // the lines of the machine are its own words in both
        assert!(en.contains("daemon: connection failed"), "{en}");
    }
    // the JSON is the same bytes (apart from the time) in both languages, before and after the command
    for args in [
        &["server", "updates", "--json"][..],
        &["server", "logs", "--json"][..],
        &["server", "logs", "stonewaved", "--errors", "--json"][..],
    ] {
        let plain = run_pc(args);
        let mut back = args.to_vec();
        back.extend(["--lang", "en"]);
        let mut front = vec!["--lang", "en"];
        front.extend(args);
        let (en, en2) = (run_pc(&back), run_pc(&front));
        assert_eq!(plain.status.code(), en.status.code(), "{args:?}");
        assert_eq!(without_ts(&plain), without_ts(&en), "{args:?}");
        assert_eq!(without_ts(&plain), without_ts(&en2), "{args:?}");
        assert_eq!(shape(&plain), shape(&en), "{args:?}");
    }
    // a name that is not the PC's: the same exit code and a sentence in each language
    let o = run_pc(&["server", "logs", "nginx"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&o.stderr).contains("gibt es auf diesem PC nicht"));
    let o = run_pc(&["server", "logs", "nginx", "--lang", "en"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&o.stderr).contains("does not exist on this PC"));
    let _ = std::fs::remove_dir_all(&local);
}

/// `agent-shell` is the forced command of the agent sshd of a Linux server; on a Windows PC it has no meaning and says the calm sentence with
/// exit code 4, in the language of `--lang` (it has no JSON).
#[test]
fn agent_shell_on_a_windows_pc_says_the_calm_sentence_in_both_languages() {
    if !cfg!(windows) {
        return;
    }
    for (args, want, not) in [
        (&["agent-shell"][..], "Das ist ein Windows-PC.", "This is a"),
        (
            &["agent-shell", "--lang", "en"][..],
            "This is a Windows PC.",
            "Das ist ein",
        ),
        (
            &["--lang", "en", "agent-shell"][..],
            "This is a Windows PC.",
            "Das ist ein",
        ),
    ] {
        let o = run(args);
        assert_eq!(o.status.code(), Some(4), "{args:?}");
        let text = out(&o);
        assert!(
            text.contains(want) && !text.contains(not),
            "{args:?}: {text}"
        );
    }
}

/// The banner of `banner` and of `connect --demo` says its tagline in German by default and in English with `--lang en` (before 0.6.0 these
/// two screens always said it in English, because the language was read from a global flag nothing had set on this path). The demo
/// talks to nobody, and the program is started through `tests/common` anyway.
#[test]
fn the_banner_and_the_connect_demo_say_their_tagline_in_the_language_of_the_run() {
    let de_line = "Server einrichten für deinen Dev-Agenten";
    let en_line = "server setup for your dev agent";
    for args in [
        &["banner", "--no-anim", "--seed", "1"][..],
        &[
            "connect",
            "--demo",
            "--autoplay",
            "--no-anim",
            "--seed",
            "1",
        ][..],
    ] {
        let de = out(&run(args));
        assert!(
            de.contains(de_line) && !de.contains(en_line),
            "{args:?}: {de}"
        );
        let mut en_args = args.to_vec();
        en_args.extend(["--lang", "en"]);
        let en = out(&run(&en_args));
        assert!(
            en.contains(en_line) && !en.contains(de_line),
            "{en_args:?}: {en}"
        );
    }
}
