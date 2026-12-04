//! Honest texts: no screen, help text or demo names a `stonewave ...` command that does not exist, and the plain menu speaks the language of
//! the full-screen menu (German) unless `--lang en` is given.
//!
//! The command list is not repeated here: a command exists when the real binary accepts `<command> --help` (the parser is the authority).
//! `--help` is checked because it never runs anything.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const EXE: &str = env!("CARGO_BIN_EXE_stonewave");

/// A scratch folder that serves as HOME (and PATH, so no coding agent of whoever runs the tests is found).
struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> Scratch {
        let p = std::env::temp_dir().join(format!("sw-honest-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Scratch(p)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn stonewave(home: &Path, args: &[&str]) -> Output {
    Command::new(EXE)
        .args(args)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("LOCALAPPDATA", home)
        .env("PATH", home)
        .env("NO_COLOR", "1")
        .env("STONEWAVE_KEYCHAIN", "off")
        .env("TERM", "dumb")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_STATE_HOME")
        .stdin(std::process::Stdio::null())
        .output()
        .expect("the binary runs")
}

fn text_of(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

// ------------------------------------------------------------------ which commands a text names

/// The command words after each `stonewave ` in a text: `stonewave agent station run --agent x` gives `[agent, station, run]`; a bare
/// `stonewave` gives nothing. Options and prose after the command words are cut.
fn commands_in(text: &str) -> BTreeSet<Vec<String>> {
    let mut found = BTreeSet::new();
    let needle = "stonewave ";
    let mut from = 0;
    while let Some(at) = text[from..].find(needle) {
        let start = from + at;
        from = start + needle.len();
        // Anywhere it stands as a word: at the start of a text or line, after a space, a colon, a bracket or a quote. Inside
        // a path (`/var/lib/stonewave `), a name (`x-stonewave `) or a word it is not a command. Prose that starts with the
        // program's name ("a stonewave marker") is read too; the words that follow there are in PROSE below, so a screen
        // that writes "Protokoll: stonewave log" or "mit stonewave log" is still caught.
        let before = &text[..start];
        let as_command = matches!(
            before.chars().next_back(),
            None | Some('`' | '"' | '\'' | '\n' | ' ' | ':' | '(' | '[')
        );
        if !as_command {
            continue;
        }
        let rest = &text[from..];
        let segment: String = rest
            .chars()
            .take_while(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || " -".contains(*c))
            .collect();
        let mut words: Vec<String> = Vec::new();
        for token in segment.split_whitespace() {
            let is_word = token.starts_with(|c: char| c.is_ascii_lowercase())
                && !token.ends_with('-')
                && token.chars().all(|c| c.is_ascii_lowercase() || c == '-');
            if !is_word {
                break;
            }
            words.push(token.to_owned());
        }
        // how deep command words go: `agent <sub>` and `agent station <sub>`
        let depth = match words.first().map(String::as_str) {
            Some("agent") if words.get(1).map(String::as_str) == Some("station") => 3,
            Some("agent" | "server") => 2,
            _ => 1,
        };
        words.truncate(depth);
        // a sentence that starts with the program's name ("stonewave is not installed ...") is prose, not a command
        const PROSE: [&str; 14] = [
            "is", "was", "has", "does", "can", "cannot", "will", "needs", "and", "itself", "begin",
            "end", "block", "marker",
        ];
        if words.first().is_some_and(|w| !PROSE.contains(&w.as_str())) {
            found.insert(words);
        }
    }
    found
}

#[test]
fn the_finder_reads_commands_and_leaves_prose_alone() {
    let t = "Run `sudo stonewave setup --dry-run` or `stonewave agent station run --agent x`, then a stonewave begin marker. See /var/lib/stonewave and Stonewave connect. `stonewave agent --help` and sudo stonewave";
    let got: Vec<String> = commands_in(t).iter().map(|w| w.join(" ")).collect();
    // the line the connect demo used to show: a column of text, then a command that does not exist
    assert!(commands_in("Log          stonewave log").contains(&vec!["log".to_owned()]));
    assert!(commands_in(r#"m.fg(pal::CYAN, "stonewave log")"#).contains(&vec!["log".to_owned()]));
    // written as prose on a screen, it is still a command the person would type
    assert!(commands_in("Protokoll: stonewave log").contains(&vec!["log".to_owned()]));
    assert!(
        commands_in("q beenden · Protokoll mit stonewave log").contains(&vec!["log".to_owned()])
    );
    assert_eq!(got, ["agent", "agent station run", "setup"], "{got:?}");
}

/// Whether the real binary knows this command.
fn exists(home: &Path, words: &[String]) -> bool {
    if words == ["agents"] {
        // `agents` is the menu: it is not a parser word, `--plain` is its non-interactive form
        return stonewave(home, &["agents", "--plain"]).status.success();
    }
    let mut args: Vec<&str> = words.iter().map(String::as_str).collect();
    args.push("--help");
    let o = stonewave(home, &args);
    // the help is German unless `--lang en` is given: "Aufruf: stonewave ..." (the help of `agent` and `update` is still English)
    let out = String::from_utf8_lossy(&o.stdout);
    o.status.success() && (out.contains("Usage: stonewave") || out.contains("Aufruf: stonewave"))
}

fn check_all(home: &Path, what: &str, text: &str) {
    for words in commands_in(text) {
        assert!(
            exists(home, &words),
            "{what} names `stonewave {}`, which does not exist",
            words.join(" ")
        );
    }
}

fn source_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            source_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

#[test]
fn every_command_the_help_and_the_demos_name_exists() {
    let home = Scratch::new("cmds");
    let h = &home.0;
    let screens: &[(&str, &[&str])] = &[
        ("--help", &["--help"]),
        ("agent --help", &["agent", "--help"]),
        ("agent station --help", &["agent", "station", "--help"]),
        (
            "connect --demo",
            &[
                "connect",
                "--demo",
                "--autoplay",
                "--no-anim",
                "--seed",
                "1",
            ],
        ),
        (
            "status --demo",
            &["status", "--demo", "--no-anim", "--seed", "1"],
        ),
        ("banner", &["banner", "--no-anim", "--seed", "1"]),
        ("--plain", &["--plain"]),
        ("--plain --lang en", &["--plain", "--lang", "en"]),
    ];
    for (what, args) in screens {
        let o = stonewave(h, args);
        assert!(o.status.success(), "{what} failed: {}", text_of(&o));
        check_all(h, what, &text_of(&o));
    }
}

#[test]
fn every_command_named_in_the_program_text_exists() {
    // the texts of the demos, the help, the full-screen menu and the plain menu all live in `src/`: read them all
    let home = Scratch::new("src");
    let mut files = Vec::new();
    source_files(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut files,
    );
    assert!(files.len() > 20, "found the sources");
    let mut all: BTreeSet<Vec<String>> = BTreeSet::new();
    for f in &files {
        for words in commands_in(&std::fs::read_to_string(f).unwrap()) {
            all.insert(words);
        }
    }
    assert!(all.len() > 8, "found the commands: {all:?}");
    for words in all {
        assert!(
            exists(&home.0, &words),
            "the program's text names `stonewave {}`, which does not exist",
            words.join(" ")
        );
    }
}

#[test]
fn the_help_says_what_is_real_and_what_is_a_demo() {
    let home = Scratch::new("help");
    let o = stonewave(&home.0, &["--help", "--lang", "en"]);
    let t = text_of(&o);
    assert!(!t.contains("the rest is a demo"), "{t}");
    for real in [
        "doctor", "connect", "setup", "revoke", "status", "daemon", "agent", "agents", "login",
        "logout", "whoami", "company", "fleet",
    ] {
        assert!(
            t.lines().any(|l| l.starts_with("Real") && l.contains(real)),
            "{real} is real: {t}"
        );
    }
    // and every word the "Real" line lists is a command the parser knows (a word added there must exist)
    let real_line = t
        .lines()
        .find(|l| l.starts_with("Real"))
        .expect("a real line");
    let listed = real_line
        .split_once("):")
        .expect("a list after the colon")
        .1;
    let mut n = 0;
    for item in listed.split(',') {
        let word = item.trim().trim_end_matches('…').trim();
        assert!(
            exists(&home.0, &[word.to_owned()]),
            "the help lists `{word}` as real, which does not exist"
        );
        n += 1;
    }
    assert!(n >= 8, "read the real line: {real_line}");
    let demo = t
        .lines()
        .find(|l| l.starts_with("Demo only"))
        .expect("a demo line");
    assert!(demo.contains("--demo") && demo.contains("banner"), "{demo}");
    assert!(
        !demo.contains("doctor") && !demo.contains("revoke"),
        "{demo}"
    );
    // the German help (the default) lists the same real commands and the same demos
    let de = text_of(&stonewave(&home.0, &["--help"]));
    let de_real = de
        .lines()
        .find(|l| l.starts_with("Echt ("))
        .expect("a German real line");
    assert_eq!(de_real.split_once("):").unwrap().1, listed);
    let de_demo = de
        .lines()
        .find(|l| l.starts_with("Nur Demo ("))
        .expect("a German demo line");
    assert_eq!(
        de_demo.split_once("):").unwrap().1,
        demo.split_once("):").unwrap().1
    );
    // the connect demo no longer shows a command that does not exist
    let d = stonewave(
        &home.0,
        &[
            "connect",
            "--demo",
            "--autoplay",
            "--no-anim",
            "--seed",
            "1",
        ],
    );
    assert!(!text_of(&d).contains("stonewave log"));
    // ... but it may show the real one now (the command exists: `check_all` and the help test above run it)
    assert!(text_of(&d).contains("stonewave server logs"));
}

// ------------------------------------------------------------------ the plain menu's language

#[test]
fn plain_is_german_by_default_and_english_when_asked() {
    let home = Scratch::new("lang");
    let de = text_of(&stonewave(&home.0, &["agents", "--plain"]));
    if de.contains("Du bist als root angemeldet") {
        return; // running as root: the menu shows only the root page
    }
    for word in [
        "Agenten auf diesem Computer",
        "nicht gefunden",
        "Noch kein Agent verbunden.",
        "Beenden",
    ] {
        assert!(de.contains(word), "{word} in {de}");
    }
    assert!(
        !de.contains("coding agents") && !de.contains("not found"),
        "{de}"
    );

    let en = text_of(&stonewave(&home.0, &["agents", "--plain", "--lang", "en"]));
    for word in [
        "coding agents on this computer",
        "not found on this computer",
        "Nothing is connected to Wave yet",
    ] {
        assert!(en.contains(word), "{word} in {en}");
    }
    assert!(
        !en.contains("Agenten") && !en.contains("nicht gefunden"),
        "{en}"
    );

    // `--lang=en` works too, `agents --plain --lang de` says German, a wrong language is refused
    assert_eq!(
        text_of(&stonewave(&home.0, &["--lang=en", "agents", "--plain"])),
        en
    );
    assert_eq!(
        text_of(&stonewave(&home.0, &["agents", "--plain", "--lang", "de"])),
        de
    );
    let bad = stonewave(&home.0, &["--plain", "--lang", "fr"]);
    assert_eq!(bad.status.code(), Some(2));
    assert!(text_of(&bad).contains("--lang: de or en"));
    // `--lang` is global: every command takes it, before or after the command (here: not a wrong command line, so not exit 2)
    for args in [["status", "--lang", "en"], ["--lang", "en", "status"]] {
        assert_ne!(stonewave(&home.0, &args).status.code(), Some(2), "{args:?}");
    }
}

#[test]
fn the_plain_start_page_names_the_six_areas_in_both_languages() {
    let home = Scratch::new("start");
    let de = text_of(&stonewave(&home.0, &["--plain"]));
    if de.contains("Du bist als root angemeldet") {
        return; // running as root: only the server area is shown
    }
    for word in [
        "Was möchtest du tun?",
        "Agenten",
        "Server",
        "Firma",
        "Flotte",
        "Anmelden",
        "Werkzeug",
        "nicht angemeldet",
    ] {
        assert!(de.contains(word), "{word} in {de}");
    }
    let en = text_of(&stonewave(&home.0, &["--plain", "--lang", "en"]));
    for word in ["Agents", "Server", "Company", "Fleet", "Sign in", "Tool"] {
        assert!(en.contains(word), "{word} in {en}");
    }
    assert!(
        !en.contains("Firma") && !en.contains("Flotte") && !en.contains("nicht angemeldet"),
        "{en}"
    );
    // no question is asked: it ends by itself, with nothing on stdin
    assert!(stonewave(&home.0, &["--plain"]).status.success());
}

#[test]
fn the_plain_start_page_says_where_the_sign_in_stands_and_that_there_is_no_keychain() {
    let home = Scratch::new("signin-state");
    let de = text_of(&stonewave(&home.0, &["--plain"]));
    if de.contains("Du bist als root angemeldet") {
        return;
    }
    // (the helper switches the keychain off: the same words on every machine)
    assert!(de.contains("nicht angemeldet · kein Schlüsselbund"), "{de}");
    let en = text_of(&stonewave(&home.0, &["--plain", "--lang", "en"]));
    assert!(en.contains("not signed in · no keychain"), "{en}");
}
