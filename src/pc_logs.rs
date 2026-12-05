//! `stonewave server logs` on a Windows PC ("PC mode"): the two files this program keeps in the private log folder of the PC, read only.
//!
//! A PC has no journal. What there is to read is `stonewaved.log` (the log of the background part, with `stonewaved.log.old` once it was
//! moved aside) and `audit.jsonl` (the audit log of `connect` and `revoke`), both under `%LOCALAPPDATA%\stonewave\logs\`. Nothing else is
//! opened: not the Windows event log, not any other folder. The files are read through the same safe reader as on Linux
//! ([`crate::logs::RealFiles`]: plain names, the last 128 KiB, no link followed). `--since` and `--errors` choose the lines first (as on
//! Linux); the chosen lines go through [`crate::redact`], the newest 200 are cut after that, and control characters become `?`.
//!
//! The JSON is the object of Linux (`stonewave.logs/1`, same field names) plus `"os": "windows"`; the journal is one source that says it
//! is not collected, and why (`docs/json.md`, rule 7). The reasons and notes in it are German sentences in both languages; the text for
//! people follows `--lang`.

use std::path::Path;
use std::process::ExitCode;

use serde_json::Value;

use crate::lang::Lang;
use crate::logs::{self, LogFiles, Part, Since};
use crate::pc_audit::AUDIT_FILE;
use crate::pc_service::{LOG_FILE, Layout};

/// The log of the background part moved aside once (`PcLog` keeps one older file).
const DAEMON_OLD: &str = "stonewaved.log.old";

/// What the journal says on a PC: it does not exist. German, like every reason in the JSON.
pub const NO_JOURNAL: &str =
    "Windows hat kein Journal (journald). Gelesen werden nur die eigenen Dateien dieses PCs.";
/// A file that is not there (yet).
pub const NO_FILE: &str = "Die Datei gibt es noch nicht.";
const NO_FOLDER: &str = "Der Profilordner dieses PCs ist nicht bekannt (LOCALAPPDATA fehlt).";

/// Where the lines come from. The names are what `server logs <service>` takes on a PC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// The background part (`stonewaved.log`, and `.old` when the window reaches back that far).
    Daemon,
    /// The audit log of `connect` and `revoke` (`audit.jsonl`).
    Audit,
}

/// Every source, in the order they are shown.
pub const SOURCES: [Source; 2] = [Source::Daemon, Source::Audit];

impl Source {
    /// The name of the "service" on a PC.
    pub fn name(self) -> &'static str {
        match self {
            Source::Daemon => "stonewaved",
            Source::Audit => "audit",
        }
    }

    /// The file whose name the source shows in the JSON.
    fn file(self) -> &'static str {
        match self {
            Source::Daemon => LOG_FILE,
            Source::Audit => AUDIT_FILE,
        }
    }

    /// The files, the oldest first.
    fn files(self) -> &'static [&'static str] {
        match self {
            Source::Daemon => &[DAEMON_OLD, LOG_FILE],
            Source::Audit => &[AUDIT_FILE],
        }
    }

    fn about(self, lang: Lang) -> &'static str {
        match self {
            Source::Daemon => lang.pick(
                "das Log der Hintergrundaufgabe",
                "the log of the background task",
            ),
            Source::Audit => lang.pick(
                "das Prüfprotokoll von connect und revoke",
                "the audit log of connect and revoke",
            ),
        }
    }

    /// A line that counts as an error for `--errors`: the words of the Linux reader, and, in the audit log, a step that ended with attention.
    fn is_error(self, line: &str) -> bool {
        logs::looks_like_error(line)
            || (self == Source::Audit && line.contains("\"result\":\"attention\""))
    }
}

/// The source with this name, `None` for any other name (a PC has two).
pub fn source_named(name: &str) -> Option<Source> {
    SOURCES.iter().copied().find(|s| s.name() == name)
}

/// The calm refusal of a name that is not one of the PC's: what it said, and the list of what there is.
pub fn unknown_service(name: &str, lang: Lang) -> String {
    let shown: String = name
        .chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .take(20)
        .collect();
    let list = SOURCES
        .iter()
        .map(|s| format!("{} ({})", s.name(), s.about(lang)))
        .collect::<Vec<_>>()
        .join(", ");
    match lang {
        Lang::De => format!("\"{shown}\" gibt es auf diesem PC nicht. Es gibt: {list}."),
        Lang::En => format!("\"{shown}\" does not exist on this PC. There is: {list}."),
    }
}

// ---------------------------------------------------------------- reading

/// A log folder that is not there: nothing to list, nothing to read.
struct NoFolder;

impl LogFiles for NoFolder {
    fn names(&self) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
    fn tail(&self, _name: &str) -> Result<String, String> {
        Err("Die Datei lässt sich nicht öffnen.".into())
    }
}

/// The files of the log folder of this PC, through the reader of Linux. A folder that is not there is a folder with no files.
pub fn files_in(dir: &Path) -> Box<dyn LogFiles> {
    if dir.is_dir() {
        Box::new(logs::RealFiles {
            dir: dir.to_path_buf(),
        })
    } else {
        Box::new(NoFolder)
    }
}

fn no_file_part(src: Source) -> Part {
    Part {
        id: src.file().to_owned(),
        kind: "file",
        readable: true,
        reason: None,
        note: Some(NO_FILE.to_owned()),
        lines: Vec::new(),
        redacted: 0,
    }
}

/// The lines of one file that belong to the window (and, with `errors`, to the errors).
fn window(
    text: &str,
    stale: bool,
    oldest: u64,
    errors: bool,
    src: Source,
) -> impl Iterator<Item = &str> {
    text.lines()
        .filter(move |l| !stale && !l.trim().is_empty())
        .filter(move |l| logs::line_ts(l).is_none_or(|t| t >= oldest))
        .filter(move |l| !errors || src.is_error(l))
}

/// One source as a part: its files joined (the older one only when the newer one does not reach back to the start of the window), the
/// lines blacked out first and cut to the newest [`logs::MAX_LINES`] afterwards.
fn read_source(
    files: &dyn LogFiles,
    present: &[String],
    src: Source,
    since: Since,
    errors: bool,
    now: u64,
) -> Part {
    let names: Vec<&str> = src
        .files()
        .iter()
        .copied()
        .filter(|n| present.iter().any(|p| p == n))
        .collect();
    let Some((current, older)) = names.split_last() else {
        return no_file_part(src);
    };
    let id = src.file();
    let oldest = now.saturating_sub(since.minutes() * 60);
    let unreadable = |why: &str| Part::unreadable(id, "file", why);
    let text = match files.tail(current) {
        Ok(t) => t,
        Err(why) => return unreadable(&why),
    };
    // the file is long enough when it holds a dated line from before the window: then the older file has nothing more to add
    let reaches_back = text
        .lines()
        .any(|l| logs::line_ts(l).is_some_and(|t| t < oldest));
    let mut joined = String::new();
    if !reaches_back {
        for name in older {
            let stale = files.modified(name).is_some_and(|m| m < oldest);
            match files.tail(name) {
                Ok(t) => {
                    for l in window(&t, stale, oldest, errors, src) {
                        joined.push_str(l);
                        joined.push('\n');
                    }
                }
                Err(why) => return unreadable(&why),
            }
        }
    }
    let stale = files.modified(current).is_some_and(|m| m < oldest);
    for l in window(&text, stale, oldest, errors, src) {
        joined.push_str(l);
        joined.push('\n');
    }
    let (lines, redacted) = logs::finish(joined.lines().collect(), true);
    Part {
        id: id.to_owned(),
        kind: "file",
        readable: true,
        reason: None,
        note: None,
        lines,
        redacted,
    }
}

/// What `server logs` shows on a PC: the journal as "not collected" (all of the PC), then one part per source asked for.
pub fn collect(
    files: &dyn LogFiles,
    scope: Option<Source>,
    since: Since,
    errors: bool,
    now: u64,
) -> Vec<Part> {
    let mut parts = Vec::new();
    if scope.is_none() {
        parts.push(Part::unreadable("journal", "journal", NO_JOURNAL));
    }
    let present = match files.names() {
        Ok(n) => n,
        Err(why) => {
            parts.push(Part::unreadable("logs", "file", &why));
            return parts;
        }
    };
    for src in SOURCES
        .iter()
        .copied()
        .filter(|s| scope.is_none_or(|w| w == *s))
    {
        parts.push(read_source(files, &present, src, since, errors, now));
    }
    parts
}

// ---------------------------------------------------------------- saying it

/// The JSON: the object of Linux, with the words of a PC. The lines are blacked out, always.
pub fn to_json(
    host: &str,
    now: u64,
    scope: Option<Source>,
    since: Since,
    errors: bool,
    parts: &[Part],
) -> Value {
    let scope_name = scope.map_or("system".to_owned(), |s| format!("unit:{}", s.name()));
    let mut v = logs::to_json(host, now, &scope_name, since, errors, true, parts);
    v["os"] = "windows".into();
    v["journal_note"] = if scope.is_none() {
        Value::String(NO_JOURNAL.to_owned())
    } else {
        Value::Null
    };
    v
}

const SENTENCES: [(&str, &str); 3] = [
    (
        NO_JOURNAL,
        "Windows has no journal (journald). Only the own files of this PC are read.",
    ),
    (NO_FILE, "The file is not there yet."),
    (
        NO_FOLDER,
        "The profile folder of this PC is not known (LOCALAPPDATA is not set).",
    ),
];

fn said(sentence: &str, lang: Lang) -> String {
    if lang == Lang::En
        && let Some((_, en)) = SENTENCES.iter().find(|(de, _)| *de == sentence)
    {
        return (*en).to_owned();
    }
    logs::said(sentence, lang)
}

/// The text for people, in German or English. The log lines are the machine's own words in both.
pub fn to_text(
    scope: Option<Source>,
    since: Since,
    errors: bool,
    parts: &[Part],
    lang: Lang,
) -> String {
    let what = scope.map_or("PC", Source::name);
    let mut out = match lang {
        Lang::De => format!(
            "Logs · {what} · letzte {}{}\n",
            since.label(),
            if errors { " · nur Fehler" } else { "" }
        ),
        Lang::En => format!(
            "Logs · {what} · last {}{}\n",
            since.label(),
            if errors { " · errors only" } else { "" }
        ),
    };
    let files: Vec<&Part> = parts.iter().filter(|p| p.kind == "file").collect();
    if !files.is_empty()
        && files
            .iter()
            .all(|p| p.readable && p.note.as_deref() == Some(NO_FILE))
    {
        out.push('\n');
        out.push_str(lang.pick(
            "Auf diesem PC gibt es noch keine Logs. Sie entstehen, sobald der PC verbunden ist (`stonewave connect`) und die Hintergrundaufgabe läuft.",
            "There are no logs on this PC yet. They appear once the PC is connected (`stonewave connect`) and the background task runs.",
        ));
        out.push('\n');
        return out;
    }
    for part in files {
        out.push_str(&format!("\n{}\n", part.id));
        if let Some(why) = &part.reason {
            out.push_str(&format!(
                "{}: {}\n",
                lang.pick("nicht lesbar", "not readable"),
                said(why, lang)
            ));
        } else if let Some(note) = &part.note {
            out.push_str(&said(note, lang));
            out.push('\n');
        } else if part.lines.is_empty() {
            out.push_str(match (errors, lang) {
                (true, Lang::De) => "Keine Fehler in diesem Zeitraum.\n",
                (false, Lang::De) => "Keine Einträge in diesem Zeitraum.\n",
                (true, Lang::En) => "No errors in this period.\n",
                (false, Lang::En) => "No entries in this period.\n",
            });
        } else {
            for l in &part.lines {
                out.push_str(l);
                out.push('\n');
            }
        }
    }
    out
}

/// `stonewave server logs [<service>] [--since 1h] [--errors] [--json]` on a Windows PC. 0 also when there is nothing to read yet; 2 for a name
/// this PC does not have.
pub fn run(unit: Option<&str>, since: Since, errors: bool, json: bool, lang: Lang) -> ExitCode {
    let scope = match unit {
        None => None,
        Some(name) => match source_named(name) {
            Some(s) => Some(s),
            None => {
                eprintln!("stonewave: {}", unknown_service(name, lang));
                return ExitCode::from(2);
            }
        },
    };
    let now = crate::daemon::now_secs();
    let parts = match Layout::current() {
        Some(layout) => collect(&*files_in(&layout.logs), scope, since, errors, now),
        None => {
            let mut p = Vec::new();
            if scope.is_none() {
                p.push(Part::unreadable("journal", "journal", NO_JOURNAL));
            }
            p.push(Part::unreadable("logs", "file", NO_FOLDER));
            p
        }
    };
    if json {
        let host = crate::flow::Host::detect(None, None, None);
        println!("{}", to_json(&host.name, now, scope, since, errors, &parts));
    } else {
        print!("{}", to_text(scope, since, errors, &parts, lang));
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::key::testdir::TempDir;
    use std::fs;

    const NOW: u64 = 1_780_000_000;

    fn since(t: &str) -> Since {
        Since::parse(t).unwrap()
    }

    /// `<iso time of NOW - ago_s> text`: a line of the log of the background part.
    fn line(ago_s: u64, text: &str) -> String {
        let t = i64::try_from(NOW - ago_s).unwrap();
        format!("{} {text}", crate::agent::timefmt::format_iso(t))
    }

    fn audit_line(ago_s: u64, event: &str, result: &str) -> String {
        format!(
            "{{\"ts\":{},\"event\":\"{event}\",\"result\":\"{result}\",\"detail\":\"d\",\"by\":\"stonewave-cli\"}}",
            NOW - ago_s
        )
    }

    /// A made-up PC: a profile folder with a log folder.
    fn pc() -> (TempDir, Layout) {
        let dir = TempDir::new("pclogs");
        let layout = Layout::in_local(dir.path());
        fs::create_dir_all(&layout.logs).unwrap();
        (dir, layout)
    }

    fn put(layout: &Layout, name: &str, lines: &[String]) {
        fs::write(layout.logs.join(name), lines.join("\n") + "\n").unwrap();
    }

    fn parts(layout: &Layout, scope: Option<Source>, t: &str, errors: bool) -> Vec<Part> {
        collect(&*files_in(&layout.logs), scope, since(t), errors, NOW)
    }

    fn file<'a>(parts: &'a [Part], id: &str) -> &'a Part {
        parts.iter().find(|p| p.id == id).expect(id)
    }

    #[test]
    fn names_are_the_two_sources_of_the_pc_and_nothing_else() {
        assert_eq!(source_named("stonewaved"), Some(Source::Daemon));
        assert_eq!(source_named("audit"), Some(Source::Audit));
        for bad in ["nginx", "stonewave-sshd", "stonewaved.service", "", "Audit"] {
            assert_eq!(source_named(bad), None, "{bad}");
        }
        let de = unknown_service("nginx", Lang::De);
        assert!(
            de.contains("gibt es auf diesem PC nicht")
                && de.contains("stonewaved")
                && de.contains("audit"),
            "{de}"
        );
        let en = unknown_service("ng\u{1b}inx", Lang::En);
        assert!(
            en.contains("does not exist on this PC") && !en.contains('\u{1b}'),
            "{en}"
        );
    }

    #[test]
    fn a_missing_folder_or_missing_files_are_calm_and_say_so() {
        let dir = TempDir::new("pclogs-none");
        let layout = Layout::in_local(dir.path());
        // no folder at all: the PC was never connected
        let p = parts(&layout, None, "1h", false);
        assert_eq!(p[0].id, "journal");
        assert!(!p[0].readable && p[0].reason.as_deref() == Some(NO_JOURNAL));
        for id in ["stonewaved.log", "audit.jsonl"] {
            let f = file(&p, id);
            assert!(f.readable && f.lines.is_empty(), "{id}");
            assert_eq!(f.note.as_deref(), Some(NO_FILE));
        }
        let de = to_text(None, since("1h"), false, &p, Lang::De);
        assert!(de.starts_with("Logs · PC · letzte 1h\n"), "{de}");
        assert!(de.contains("Auf diesem PC gibt es noch keine Logs"), "{de}");
        let en = to_text(None, since("1h"), false, &p, Lang::En);
        assert!(en.contains("There are no logs on this PC yet"), "{en}");
        // a folder with no files is the same
        fs::create_dir_all(&layout.logs).unwrap();
        assert_eq!(parts(&layout, None, "1h", false), p);
    }

    #[test]
    fn the_lines_of_the_window_come_back_and_a_secret_is_blacked_out() {
        let (_d, layout) = pc();
        put(
            &layout,
            "stonewaved.log",
            &[
                line(7200, "daemon: too old for the window"),
                line(600, "daemon: line is up"),
                line(
                    300,
                    "daemon: token wak_abcdefghijklmnop1234567890 in a line",
                ),
                line(60, "daemon: authorization: Bearer abc.def.ghi-secret"),
            ],
        );
        let p = parts(&layout, Some(Source::Daemon), "1h", false);
        assert_eq!(p.len(), 1, "a service asked for is the only source: {p:?}");
        let f = &p[0];
        assert_eq!(f.lines.len(), 3, "{:?}", f.lines);
        let all = f.lines.join("\n");
        assert!(!all.contains("too old"), "{all}");
        assert!(!all.contains("wak_abcdefghijklmnop"), "{all}");
        assert!(!all.contains("abc.def.ghi-secret"), "{all}");
        assert!(f.redacted >= 2, "{}", f.redacted);
        // a wider window brings the old line in
        let wide = parts(&layout, Some(Source::Daemon), "3h", false);
        assert_eq!(wide[0].lines.len(), 4);
        // the minutes are the same as on Linux
        let short = parts(&layout, Some(Source::Daemon), "4m", false);
        assert_eq!(short[0].lines.len(), 1, "{:?}", short[0].lines);
        assert!(
            short[0].lines[0].contains("authorization: Bearer"),
            "{:?}",
            short[0].lines
        );
    }

    #[test]
    fn errors_only_keeps_the_errors_and_the_audit_steps_that_needed_attention() {
        let (_d, layout) = pc();
        put(
            &layout,
            "stonewaved.log",
            &[
                line(100, "daemon: line is up"),
                line(90, "daemon: connection failed: timed out"),
            ],
        );
        put(
            &layout,
            "audit.jsonl",
            &[
                audit_line(80, "connect.start", "ok"),
                audit_line(70, "revoke.task_end", "attention"),
            ],
        );
        let p = parts(&layout, None, "1h", true);
        let d = file(&p, "stonewaved.log");
        assert_eq!(d.lines.len(), 1, "{:?}", d.lines);
        assert!(d.lines[0].contains("failed"));
        let a = file(&p, "audit.jsonl");
        assert_eq!(a.lines.len(), 1, "{:?}", a.lines);
        assert!(a.lines[0].contains("revoke.task_end"));
        let all = parts(&layout, None, "1h", false);
        assert_eq!(file(&all, "audit.jsonl").lines.len(), 2);
        // nothing wrong in the window is a sentence, not an empty page
        let none = parts(&layout, Some(Source::Daemon), "1m", true);
        let text = to_text(Some(Source::Daemon), since("1m"), true, &none, Lang::De);
        assert!(text.contains("Keine Fehler in diesem Zeitraum."), "{text}");
        assert!(
            text.starts_with("Logs · stonewaved · letzte 1m · nur Fehler\n"),
            "{text}"
        );
    }

    #[test]
    fn the_old_file_is_read_only_when_the_window_reaches_back_into_it() {
        let (_d, layout) = pc();
        put(
            &layout,
            "stonewaved.log.old",
            &[
                line(3000, "old: before the move"),
                line(2000, "old: just before the move"),
            ],
        );
        // the new file starts 600 s ago: a window of an hour reaches into the old one
        put(
            &layout,
            "stonewaved.log",
            &[line(600, "new: after the move"), line(10, "new: now")],
        );
        let p = parts(&layout, Some(Source::Daemon), "1h", false);
        let l = &p[0].lines;
        assert_eq!(l.len(), 4, "{l:?}");
        assert!(
            l[0].contains("old: before") && l[3].contains("new: now"),
            "{l:?}"
        );
        // a window of five minutes does not need it, and a file that holds an older line than the window makes the old one unnecessary
        put(
            &layout,
            "stonewaved.log",
            &[line(4000, "new: long ago"), line(10, "new: now")],
        );
        let q = parts(&layout, Some(Source::Daemon), "1h", false);
        assert_eq!(q[0].lines.len(), 1, "{:?}", q[0].lines);
        assert!(q[0].lines[0].contains("new: now"));
        // only the old file there: it is read
        fs::remove_file(layout.logs.join("stonewaved.log")).unwrap();
        let r = parts(&layout, Some(Source::Daemon), "1h", false);
        assert_eq!(r[0].lines.len(), 2, "{:?}", r[0].lines);
    }

    #[test]
    fn a_file_nobody_wrote_to_in_the_window_has_nothing_and_other_files_are_not_looked_at() {
        let (_d, layout) = pc();
        // other files in the folder are not ours to read
        fs::write(layout.logs.join("other.log"), "TOP SECRET\n").unwrap();
        fs::write(layout.logs.join("stonewaved.log.gz"), "TOP SECRET").unwrap();
        put(
            &layout,
            "audit.jsonl",
            &[audit_line(10, "connect.start", "ok")],
        );
        let p = parts(&layout, None, "1h", false);
        let ids: Vec<&str> = p.iter().map(|x| x.id.as_str()).collect();
        assert_eq!(ids, ["journal", "stonewaved.log", "audit.jsonl"]);
        let json = to_json("pc", NOW, None, since("1h"), false, &p).to_string();
        assert!(!json.contains("SECRET"), "{json}");
        // the file is dated by its lines and by its last write: written just now, so the line of 10 s ago is in a 1 h window, but not in a
        // window that ended before it
        let none = collect(
            &*files_in(&layout.logs),
            Some(Source::Audit),
            since("1m"),
            false,
            NOW + 7200,
        );
        assert!(none[0].lines.is_empty(), "{:?}", none[0].lines);
    }

    #[test]
    fn the_json_is_the_object_of_linux_with_os_and_a_journal_that_says_why_not() {
        let (_d, layout) = pc();
        put(&layout, "stonewaved.log", &[line(5, "daemon: up")]);
        let p = parts(&layout, None, "1h", false);
        let v = to_json("office-pc", NOW, None, since("1h"), false, &p);
        assert_eq!(v["schema"], "stonewave.logs/1");
        assert_eq!(v["applicable"], true);
        assert_eq!(v["os"], "windows");
        assert_eq!(v["scope"], "system");
        assert_eq!(v["since"], "1h");
        assert_eq!(v["errors_only"], false);
        assert_eq!(v["max_lines"], 200);
        assert_eq!(v["secrets_blacked_out"], true);
        assert_eq!(v["journal_note"], NO_JOURNAL);
        let s = v["sources"].as_array().unwrap();
        assert_eq!(s[0]["id"], "journal");
        assert_eq!(s[0]["kind"], "journal");
        assert_eq!(s[0]["readable"], false);
        assert_eq!(s[0]["reason"], NO_JOURNAL);
        assert_eq!(s[1]["id"], "stonewaved.log");
        assert_eq!(s[1]["kind"], "file");
        assert_eq!(s[1]["line_count"], 1);
        assert_eq!(s[2]["id"], "audit.jsonl");
        assert_eq!(s[2]["note"], NO_FILE);
        // the same keys as Linux
        let linux = logs::to_json("h", NOW, "system", since("1h"), false, true, &p);
        for key in linux.as_object().unwrap().keys() {
            assert!(v.get(key).is_some(), "{key}");
        }
        // a service asked for: no journal row, its own scope name
        let one = to_json(
            "h",
            NOW,
            Some(Source::Audit),
            since("2d"),
            true,
            &parts(&layout, Some(Source::Audit), "2d", true),
        );
        assert_eq!(one["scope"], "unit:audit");
        assert_eq!(one["since"], "2d");
        assert_eq!(one["errors_only"], true);
        assert_eq!(one["sources"].as_array().unwrap().len(), 1);
        assert!(one["journal_note"].is_null());
    }

    #[test]
    fn the_text_follows_the_language_and_the_json_does_not() {
        let (_d, layout) = pc();
        put(&layout, "stonewaved.log", &[line(5, "daemon: up")]);
        let p = parts(&layout, None, "1h", false);
        let de = to_text(None, since("1h"), false, &p, Lang::De);
        let en = to_text(None, since("1h"), false, &p, Lang::En);
        assert!(
            de.contains("letzte 1h")
                && de.contains("stonewaved.log\n")
                && de.contains("daemon: up"),
            "{de}"
        );
        assert!(
            de.contains("audit.jsonl\nDie Datei gibt es noch nicht."),
            "{de}"
        );
        assert!(
            en.contains("last 1h") && en.contains("audit.jsonl\nThe file is not there yet."),
            "{en}"
        );
        assert!(!en.contains("letzte") && !en.contains("Die Datei"), "{en}");
        // the text names no journal
        assert!(!de.contains("journal") && !de.contains("Journal"), "{de}");
    }

    #[test]
    fn control_characters_in_a_line_cannot_reach_the_terminal() {
        let (_d, layout) = pc();
        put(
            &layout,
            "stonewaved.log",
            &[line(5, "daemon: \u{1b}[31mred\u{202e}x\r")],
        );
        let p = parts(&layout, Some(Source::Daemon), "1h", false);
        let l = &p[0].lines[0];
        assert!(
            !l.contains('\u{1b}') && !l.contains('\u{202e}') && !l.contains('\r'),
            "{l:?}"
        );
    }

    /// Files in memory, each with the time it was last written.
    struct Mem(Vec<(&'static str, String, u64)>);

    impl LogFiles for Mem {
        fn names(&self) -> Result<Vec<String>, String> {
            Ok(self.0.iter().map(|f| f.0.to_owned()).collect())
        }
        fn tail(&self, name: &str) -> Result<String, String> {
            self.0
                .iter()
                .find(|f| f.0 == name)
                .map(|f| f.1.clone())
                .ok_or_else(|| "Die Datei lässt sich nicht öffnen.".to_owned())
        }
        fn modified(&self, name: &str) -> Option<u64> {
            self.0.iter().find(|f| f.0 == name).map(|f| f.2)
        }
    }

    #[test]
    fn a_file_last_written_before_the_window_has_nothing_even_when_its_lines_have_no_time() {
        let undated = "daemon: no time on this line
"
        .to_owned();
        let files = Mem(vec![
            ("stonewaved.log", undated.clone(), NOW - 7200),
            ("audit.jsonl", undated, NOW - 10),
        ]);
        let p = collect(&files, None, since("1h"), false, NOW);
        assert!(file(&p, "stonewaved.log").lines.is_empty());
        assert_eq!(file(&p, "audit.jsonl").lines.len(), 1);
        // the service asked for has no file here: a note, not an error
        let broken = Mem(vec![("audit.jsonl", String::new(), NOW)]);
        let p = collect(&broken, Some(Source::Daemon), since("1h"), false, NOW);
        assert_eq!(p[0].note.as_deref(), Some(NO_FILE));
    }

    #[test]
    fn a_link_is_not_followed() {
        let (d, layout) = pc();
        let outside = d.path().join("outside.txt");
        fs::write(&outside, "TOP SECRET\n").unwrap();
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file(&outside, layout.logs.join("stonewaved.log"));
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&outside, layout.logs.join("stonewaved.log"));
        // creating a link needs a right that an ordinary Windows account may not have: then this test proves nothing, and says so
        if let Err(e) = made {
            eprintln!(
                "SKIPPED a_link_is_not_followed: this account cannot create a link ({e}); nothing was proved about links here"
            );
            return;
        }
        let p = parts(&layout, Some(Source::Daemon), "1h", false);
        let all = format!("{:?}", p[0]);
        assert!(!all.contains("SECRET"), "{all}");
    }

    #[test]
    fn a_long_file_is_read_from_its_end_and_cut_to_the_newest_lines() {
        let (_d, layout) = pc();
        let many: Vec<String> = (0..1500)
            .map(|i| line(1000 - i / 2, &format!("daemon: n{i}")))
            .collect();
        put(&layout, "stonewaved.log", &many);
        let p = parts(&layout, Some(Source::Daemon), "1h", false);
        assert_eq!(p[0].lines.len(), logs::MAX_LINES);
        assert!(
            p[0].lines.last().unwrap().ends_with("n1499"),
            "{:?}",
            p[0].lines.last()
        );
    }
}
