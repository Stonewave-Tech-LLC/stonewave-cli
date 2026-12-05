//! Logs, read only: `stonewave server logs` for the person at the server, and the same reader for `stonewave agent-shell logs`.
//!
//! * `journalctl` is the only command, never through a shell, never with sudo, never with an argument that came from outside as it was:
//!   the unit name and the time are checked strictly and written into fixed argument shapes (see [`allowed_argv`]), and the call is refused
//!   when it does not have one of those shapes. It runs with the deadline and the output cap of the health checks (`Probe::run_checked`).
//! * Lines and time are limited ([`MAX_LINES`], [`MAX_SINCE_MINUTES`]); control characters are replaced. The journal is read with a
//!   time and size bound and **blacked out first, cut afterwards**: no `--lines` window is applied before the redaction.
//! * What this user may not read is one sentence ("nicht lesbar" / "not readable", with the reason), not an error. The sentences in the
//!   JSON are German; the text says them in the language of `--lang` (German by default).
//! * For the agent, [`own_service`] reads **only** our own service: the units [`OWN_UNITS`] and the files in [`OWN_LOG_DIR`], with the
//!   secrets blacked out ([`crate::redact`]) before a line is returned. The caller names nothing.

use serde_json::{Value, json};

use crate::doctor::{Probe, Ran};
use crate::lang::Lang;
use crate::redact::Redactor;

/// The schema name of the JSON. Changes that break readers get a new number.
pub const SCHEMA: &str = "stonewave.logs/1";
/// Most lines per source (the newest ones).
pub const MAX_LINES: usize = 200;
/// The longest line, in characters; the rest is cut.
const MAX_LINE_CHARS: usize = 400;
/// What `server logs` looks at without `--since`.
pub const DEFAULT_SINCE: &str = "1h";
/// The furthest back anyone may look: seven days.
pub const MAX_SINCE_MINUTES: u64 = 7 * 24 * 60;
/// What the agent gets (it names no time).
pub const AGENT_SINCE: &str = "24h";
/// The units of our own service: the daemon and the agent sshd of this CLI (see `setup`).
pub const OWN_UNITS: [&str; 2] = ["stonewaved", "stonewave-sshd"];
/// The folder of our own log files (the audit log lives here).
pub const OWN_LOG_DIR: &str = "/var/log/stonewave";
/// Files of that folder that are looked at, at most.
const MAX_FILES: usize = 8;
/// The files the agent reads, by these names and no others: the audit log, and what the optional own-logs step of `setup` lets the
/// daemon and the agent sshd write.
pub const OWN_FILES: [&str; 3] = ["audit.jsonl", "stonewaved.log", "stonewave-sshd.log"];
/// How many journal lines are read before the secrets are blacked out and the window is cut (the output has its own size cap).
const JOURNAL_READ_LINES: usize = 2000;
/// How much of the end of a file is read.
const MAX_FILE_BYTES: u64 = 128 * 1024;

// ---------------------------------------------------------------- what may be asked

/// How far back, in whole minutes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Since {
    minutes: u64,
}

impl Since {
    /// `30m`, `1h`, `2d`: a number from 1, and one letter. At most seven days. The refusal is in English.
    pub fn parse(text: &str) -> Result<Since, String> {
        Since::parse_in(text, Lang::En)
    }

    /// [`Since::parse`], with the refusal in the language of the person's text.
    pub fn parse_in(text: &str, lang: Lang) -> Result<Since, String> {
        let bad = || match lang {
            Lang::De => format!(
                "--since: \"{}\" ist keine Zeitangabe (nimm 30m, 1h oder 2d, höchstens 7d)",
                shown(text)
            ),
            Lang::En => format!(
                "--since: \"{}\" is not a time (use 30m, 1h or 2d, up to 7d)",
                shown(text)
            ),
        };
        // char-safe: the last character may be more than one byte
        let Some(last) = text.chars().last() else {
            return Err(bad());
        };
        let (digits, unit) = text.split_at(text.len() - last.len_utf8());
        if digits.is_empty()
            || digits.len() > 4
            || digits.starts_with('0')
            || !digits.chars().all(|c| c.is_ascii_digit())
        {
            return Err(bad());
        }
        let n: u64 = digits.parse().map_err(|_| bad())?;
        let minutes = match unit {
            "m" => n,
            "h" => n * 60,
            "d" => n * 24 * 60,
            _ => return Err(bad()),
        };
        if minutes > MAX_SINCE_MINUTES {
            return Err(bad());
        }
        Ok(Since { minutes })
    }

    pub fn minutes(self) -> u64 {
        self.minutes
    }

    /// The argument for `journalctl`: a fixed shape, a number in it.
    fn argument(self) -> String {
        format!("--since=-{}min", self.minutes)
    }

    /// `30m`, `1h`, `2d`: the shortest honest way to write it.
    pub fn label(self) -> String {
        match self.minutes {
            m if m % (24 * 60) == 0 => format!("{}d", m / (24 * 60)),
            m if m % 60 == 0 => format!("{}h", m / 60),
            m => format!("{m}m"),
        }
    }
}

fn shown(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .take(20)
        .collect()
}

/// A unit name as the person typed it: letters, digits and `_ . @ -`, starting with a letter or digit, at most 64 characters. No pattern
/// characters, no spaces, nothing that `journalctl` could take for an option.
pub fn valid_unit(text: &str) -> Result<String, String> {
    valid_unit_in(text, Lang::En)
}

/// [`valid_unit`], with the refusal in the language of the person's text.
pub fn valid_unit_in(text: &str, lang: Lang) -> Result<String, String> {
    let ok = !text.is_empty()
        && text.len() <= 64
        && text
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '@' | '-'));
    if ok {
        Ok(text.to_owned())
    } else {
        Err(match lang {
            Lang::De => format!(
                "\"{}\" ist kein Dienstname (nur Buchstaben, Ziffern und _ . @ -)",
                shown(text)
            ),
            Lang::En => format!(
                "\"{}\" is not a service name (letters, digits and _ . @ - only)",
                shown(text)
            ),
        })
    }
}

/// What is looked at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Everything this user may read.
    System,
    /// One unit (name checked by [`valid_unit`]).
    Unit(String),
}

/// The arguments of the one `journalctl` call. Only this shape exists.
fn journal_args(scope: &Scope, since: Since, errors: bool) -> Vec<String> {
    let mut a = vec![
        "--no-pager".to_owned(),
        "--output=short-iso".to_owned(),
        "--utc".to_owned(),
        format!("--lines={JOURNAL_READ_LINES}"),
        since.argument(),
    ];
    if errors {
        a.push("--priority=err".to_owned());
    }
    if let Scope::Unit(u) = scope {
        a.push(format!("--unit={u}"));
    }
    a
}

/// The allowlist for `journalctl`: exactly `--no-pager --output=short-iso --utc --lines=<n> --since=-<n>min [--priority=err]
/// [--unit=<name>]`, in this order, with the numbers and the name in range. Anything else is refused before it runs.
pub fn allowed_argv(args: &[String]) -> bool {
    let n = |a: &str, prefix: &str, suffix: &str, max: u64| -> bool {
        a.strip_prefix(prefix)
            .and_then(|r| r.strip_suffix(suffix))
            .is_some_and(|d| {
                !d.is_empty()
                    && d.len() <= 6
                    && !d.starts_with('0')
                    && d.chars().all(|c| c.is_ascii_digit())
                    && d.parse::<u64>().is_ok_and(|v| (1..=max).contains(&v))
            })
    };
    let [a0, a1, a2, a3, a4, rest @ ..] = args else {
        return false;
    };
    if a0 != "--no-pager"
        || a1 != "--output=short-iso"
        || a2 != "--utc"
        || !n(a3, "--lines=", "", JOURNAL_READ_LINES as u64)
        || !n(a4, "--since=-", "min", MAX_SINCE_MINUTES)
    {
        return false;
    }
    let mut rest = rest;
    if let [first, tail @ ..] = rest
        && first == "--priority=err"
    {
        rest = tail;
    }
    match rest {
        [] => true,
        [unit] => unit
            .strip_prefix("--unit=")
            .is_some_and(|u| valid_unit(u).is_ok()),
        _ => false,
    }
}

// ---------------------------------------------------------------- what comes back

/// One place the lines came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    /// The unit or the file name.
    pub id: String,
    /// `"journal"` or `"file"`.
    pub kind: &'static str,
    pub readable: bool,
    /// Why not, in one German sentence (when `readable` is false).
    pub reason: Option<String>,
    /// A remark about what was read (for example that only this user's own entries are visible).
    pub note: Option<String>,
    pub lines: Vec<String>,
    /// How many lines had a secret blacked out.
    pub redacted: usize,
}

impl Part {
    pub(crate) fn unreadable(id: &str, kind: &'static str, reason: &str) -> Part {
        Part {
            id: id.to_owned(),
            kind,
            readable: false,
            reason: Some(reason.to_owned()),
            note: None,
            lines: Vec::new(),
            redacted: 0,
        }
    }

    fn json(&self) -> Value {
        json!({
            "id": self.id,
            "kind": self.kind,
            "readable": self.readable,
            "reason": self.reason,
            "note": self.note,
            "line_count": self.lines.len(),
            "redacted_lines": self.redacted,
            "lines": self.lines,
        })
    }
}

/// Control characters (line breaks, escape codes) and invisible direction marks become `?`; the line is cut. Text from the machine is data.
pub fn sanitize(line: &str) -> String {
    let mut out: String = line
        .chars()
        .map(|c| {
            if c.is_control()
                || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}')
            {
                '?'
            } else {
                c
            }
        })
        .take(MAX_LINE_CHARS + 1)
        .collect();
    if out.chars().count() > MAX_LINE_CHARS {
        out = out.chars().take(MAX_LINE_CHARS).collect();
        out.push('…');
    }
    out.trim_end().to_owned()
}

/// The newest [`MAX_LINES`] lines, redacted when asked, then cleaned. **Everything that was read is redacted first, then the window is
/// cut**: a PEM block whose first line lies before the window is still seen as a block.
pub(crate) fn finish(raw: Vec<&str>, redact: bool) -> (Vec<String>, usize) {
    let mut r = Redactor::new();
    let done: Vec<(String, bool)> = raw
        .iter()
        .map(|l| {
            if redact {
                r.line(l)
            } else {
                ((*l).to_owned(), false)
            }
        })
        .collect();
    let start = done.len().saturating_sub(MAX_LINES);
    let hits = done[start..].iter().filter(|d| d.1).count();
    let lines = done[start..].iter().map(|d| sanitize(&d.0)).collect();
    (lines, hits)
}

const NOT_ALLOWED: &str = "Der Aufruf von journalctl hatte keine erlaubte Form (innerer Fehler).";
const NO_JOURNALCTL: &str = "journalctl hat nicht geantwortet (es fehlt, oder es war zu langsam). Das Journal gibt es nur auf Linux mit systemd.";
const NO_RIGHT: &str = "Dieser Benutzer darf das Journal nicht lesen. Das dürfen nur root und Mitglieder der Gruppen systemd-journal oder adm.";

const JOURNALCTL_FAILED: &str = "journalctl hat mit einem Fehler geendet.";
/// What stands before the first line journalctl said on its error output.
const JOURNALCTL_SAYS: &str = "journalctl meldet: ";
const ONLY_OWN: &str = "Es sind nur die eigenen Einträge dieses Benutzers sichtbar.";

/// What `journalctl` printed, as a part: lines, or a sentence about why not.
fn interpret(id: &str, ran: &Ran, scope: &Scope, redact: bool) -> Part {
    let both = format!("{}\n{}", ran.stderr, ran.stdout).to_lowercase();
    let hint =
        both.contains("not seeing messages from other users") || both.contains("users in groups");
    let denied = both.contains("insufficient permissions")
        || both.contains("permission denied")
        || both.contains("access denied")
        || both.contains("not permitted");
    let raw: Vec<&str> = ran
        .stdout
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.is_empty() && !l.starts_with("-- "))
        .collect();
    if denied || (hint && (raw.is_empty() || matches!(scope, Scope::Unit(_)))) {
        return Part::unreadable(id, "journal", NO_RIGHT);
    }
    if ran.code != Some(0) && raw.is_empty() {
        let why = ran
            .stderr
            .lines()
            .find(|l| !l.trim().is_empty())
            .map(sanitize)
            .unwrap_or_default();
        let reason = if why.is_empty() {
            JOURNALCTL_FAILED.to_owned()
        } else {
            format!("{JOURNALCTL_SAYS}{why}")
        };
        return Part::unreadable(id, "journal", &reason);
    }
    let (lines, redacted) = finish(raw, redact);
    Part {
        id: id.to_owned(),
        kind: "journal",
        readable: true,
        reason: None,
        note: hint.then(|| ONLY_OWN.to_owned()),
        lines,
        redacted,
    }
}

/// Reads the journal for one scope. Never sudo, never another command.
pub fn read_journal(
    p: &dyn Probe,
    id: &str,
    scope: &Scope,
    since: Since,
    errors: bool,
    redact: bool,
) -> Part {
    let args = journal_args(scope, since, errors);
    if !allowed_argv(&args) {
        return Part::unreadable(id, "journal", NOT_ALLOWED);
    }
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    match p.run_checked("journalctl", &refs) {
        Some(ran) => interpret(id, &ran, scope, redact),
        None => Part::unreadable(id, "journal", NO_JOURNALCTL),
    }
}

// ---------------------------------------------------------------- our own log files

/// The files of [`OWN_LOG_DIR`], as far as they are safe to read. A made-up one stands in for tests.
pub trait LogFiles {
    /// The names of the files that may be read (plain files, no links, a plain name), sorted.
    fn names(&self) -> Result<Vec<String>, String>;
    /// The end of one of those files (at most [`MAX_FILE_BYTES`]; a first line cut in the middle is dropped).
    fn tail(&self, name: &str) -> Result<String, String>;
    /// When the file was last written (seconds since 1970), for files whose lines carry no time. None when unknown.
    fn modified(&self, _name: &str) -> Option<u64> {
        None
    }
}

/// A name that may be read: letters, digits and `_ . -`, not hidden, not packed.
pub fn plain_log_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
        && ![".gz", ".xz", ".zst", ".bz2", ".tmp"]
            .iter()
            .any(|e| name.ends_with(e))
}

/// Windows: open the reparse point (a symbolic link or a junction) itself instead of what it points to.
#[cfg(windows)]
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

/// The real folder.
pub struct RealFiles {
    pub dir: std::path::PathBuf,
}

impl LogFiles for RealFiles {
    fn names(&self) -> Result<Vec<String>, String> {
        let rd = std::fs::read_dir(&self.dir).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => {
                "Den Ordner gibt es auf diesem Server nicht.".to_owned()
            }
            std::io::ErrorKind::PermissionDenied => {
                "Dieser Benutzer darf den Ordner nicht lesen.".to_owned()
            }
            _ => "Der Ordner lässt sich nicht lesen.".to_owned(),
        })?;
        let mut names: Vec<String> = rd
            .flatten()
            // `file_type` of a directory entry does not follow a link: a link is not a file here
            .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| plain_log_name(n))
            .collect();
        names.sort();
        names.truncate(MAX_FILES);
        Ok(names)
    }

    fn tail(&self, name: &str) -> Result<String, String> {
        use std::io::{Read, Seek, SeekFrom};
        if !plain_log_name(name) {
            return Err("Der Dateiname ist nicht erlaubt.".into());
        }
        let path = self.dir.join(name);
        let mut opts = std::fs::OpenOptions::new();
        opts.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        // a link is opened as the link itself, not followed (it is then "not a plain file" below); other programs may keep writing
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        }
        let mut f = opts.open(&path).map_err(|e| match e.kind() {
            std::io::ErrorKind::PermissionDenied => {
                "Dieser Benutzer darf die Datei nicht lesen.".to_owned()
            }
            _ => "Die Datei lässt sich nicht öffnen.".to_owned(),
        })?;
        let meta = f
            .metadata()
            .map_err(|_| "Die Datei lässt sich nicht ansehen.".to_owned())?;
        if !meta.is_file() {
            return Err("Das ist keine einfache Datei.".into());
        }
        let cut = meta.len() > MAX_FILE_BYTES;
        if cut {
            f.seek(SeekFrom::Start(meta.len() - MAX_FILE_BYTES))
                .map_err(|_| "Die Datei lässt sich nicht lesen.".to_owned())?;
        }
        let mut bytes = Vec::new();
        f.take(MAX_FILE_BYTES)
            .read_to_end(&mut bytes)
            .map_err(|_| "Die Datei lässt sich nicht lesen.".to_owned())?;
        let text = String::from_utf8_lossy(&bytes).into_owned();
        Ok(if cut {
            text.split_once('\n')
                .map_or(String::new(), |(_, r)| r.to_owned())
        } else {
            text
        })
    }

    fn modified(&self, name: &str) -> Option<u64> {
        if !plain_log_name(name) {
            return None;
        }
        // `symlink_metadata` does not follow a link
        let meta = std::fs::symlink_metadata(self.dir.join(name)).ok()?;
        meta.modified()
            .ok()?
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .map(|d| d.as_secs())
    }
}

/// A line that looks like an error (for `errors` on a file that has no priorities).
pub(crate) fn looks_like_error(line: &str) -> bool {
    let l = line.to_lowercase();
    [
        "error", "fail", "fatal", "critical", "panic", "refused", "denied",
    ]
    .iter()
    .any(|w| l.contains(w))
}

/// The time of a line, if it has one: the `"ts":<seconds>` of a JSON line, or an ISO time at its start (`2026-12-03T10:00:01Z`, with
/// fractions or an offset too), as the daemon and sshd write it.
pub(crate) fn line_ts(line: &str) -> Option<u64> {
    if let Some(first) = line.split_whitespace().next()
        && let Some(t) = crate::agent::timefmt::parse_iso(first)
    {
        return u64::try_from(t).ok();
    }
    let rest = &line[line.find("\"ts\":")? + 5..];
    let digits: String = rest
        .trim_start()
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

/// One part per file of [`OWN_LOG_DIR`]. Lines with a `"ts"` older than `since` are left out; lines without one cannot be dated and stay.
pub fn read_files(
    files: &dyn LogFiles,
    dir_label: &str,
    since: Since,
    errors: bool,
    now: u64,
    redact: bool,
) -> Vec<Part> {
    let names = match files.names() {
        Ok(n) => n,
        Err(why) => return vec![Part::unreadable(dir_label, "file", &why)],
    };
    let oldest = now.saturating_sub(since.minutes() * 60);
    names
        .iter()
        .map(|name| match files.tail(name) {
            Err(why) => Part::unreadable(name, "file", &why),
            Ok(text) => {
                // a file nobody wrote to inside the window has nothing for it, whether its lines carry a time or not
                let stale = files.modified(name).is_some_and(|m| m < oldest);
                let kept: Vec<&str> = text
                    .lines()
                    .filter(|l| !stale && !l.trim().is_empty())
                    .filter(|l| line_ts(l).is_none_or(|t| t >= oldest))
                    .filter(|l| !errors || looks_like_error(l))
                    .collect();
                let (lines, redacted) = finish(kept, redact);
                Part {
                    id: name.clone(),
                    kind: "file",
                    readable: true,
                    reason: None,
                    note: None,
                    lines,
                    redacted,
                }
            }
        })
        .collect()
}

// ---------------------------------------------------------------- the two readers

/// `stonewave server logs`: one scope, as the person at the server may read it. Nothing is blacked out.
pub fn local(p: &dyn Probe, scope: &Scope, since: Since, errors: bool) -> Vec<Part> {
    let id = match scope {
        Scope::System => "journal".to_owned(),
        Scope::Unit(u) => u.clone(),
    };
    vec![read_journal(p, &id, scope, since, errors, false)]
}

/// What a person gets for a log file they may not read.
const ROOT_ONLY: &str = "Diese Log-Datei kann nur root lesen. Starte den Befehl mit sudo.";

/// [`local`], and, when the optional own-logs step is in place (`own_files`), the file the unit writes to instead of the journal
/// (`stonewaved.log`, `stonewave-sshd.log`; for the whole system both). Unredacted, as the journal is. Whoever may not read a file
/// gets one sentence for it.
pub fn local_with_files(
    p: &dyn Probe,
    files: &dyn LogFiles,
    own_files: bool,
    scope: &Scope,
    since: Since,
    errors: bool,
    now: u64,
) -> Vec<Part> {
    let mut parts = local(p, scope, since, errors);
    if !own_files {
        return parts;
    }
    let names: Vec<&str> = match scope {
        Scope::System => vec!["stonewaved.log", "stonewave-sshd.log"],
        Scope::Unit(u) => match u.trim_end_matches(".service") {
            "stonewaved" => vec!["stonewaved.log"],
            "stonewave-sshd" => vec!["stonewave-sshd.log"],
            _ => Vec::new(),
        },
    };
    if names.is_empty() {
        return parts;
    }
    for mut part in read_files(&Only(files, &names), OWN_LOG_DIR, since, errors, now, false) {
        if !part.readable
            && part
                .reason
                .as_deref()
                .is_some_and(|r| r.contains("nicht lesen"))
        {
            part.reason = Some(ROOT_ONLY.to_owned());
        }
        parts.push(part);
    }
    parts
}

/// Only the named files of the folder, whatever else lies there.
struct Only<'a>(&'a dyn LogFiles, &'a [&'a str]);

impl LogFiles for Only<'_> {
    fn names(&self) -> Result<Vec<String>, String> {
        self.0.names().map(|n| {
            n.into_iter()
                .filter(|f| self.1.contains(&f.as_str()))
                .collect()
        })
    }
    fn tail(&self, name: &str) -> Result<String, String> {
        if self.1.contains(&name) {
            self.0.tail(name)
        } else {
            Err("Der Dateiname ist nicht erlaubt.".into())
        }
    }
    fn modified(&self, name: &str) -> Option<u64> {
        self.1
            .contains(&name)
            .then(|| self.0.modified(name))
            .flatten()
    }
}

/// `stonewave agent-shell logs [errors]`: our own service only, secrets blacked out, fixed limits. The caller names nothing.
pub fn own_service(
    p: &dyn Probe,
    files: &dyn LogFiles,
    errors: bool,
    now: u64,
) -> (Since, Vec<Part>) {
    let since = Since::parse(AGENT_SINCE).expect("the agent's window is a valid time");
    let mut parts: Vec<Part> = OWN_UNITS
        .iter()
        .map(|u| {
            read_journal(
                p,
                &format!("{u}.service"),
                &Scope::Unit((*u).to_owned()),
                since,
                errors,
                true,
            )
        })
        .collect();
    parts.extend(read_files(
        &Only(files, &OWN_FILES),
        OWN_LOG_DIR,
        since,
        errors,
        now,
        true,
    ));
    (since, parts)
}

/// The report as one JSON value: [`SCHEMA`].
pub fn to_json(
    host: &str,
    now: u64,
    scope_name: &str,
    since: Since,
    errors: bool,
    redacted: bool,
    parts: &[Part],
) -> Value {
    json!({
        "schema": SCHEMA,
        "applicable": true,
        "stonewave": crate::VERSION,
        "host": crate::health_checks::clean(host),
        "ts": now,
        "scope": scope_name,
        "since": since.label(),
        "errors_only": errors,
        "max_lines": MAX_LINES,
        "secrets_blacked_out": redacted,
        "journal_note": if redacted { journal_note(parts) } else { None },
        "sources": parts.iter().map(Part::json).collect::<Vec<_>>(),
    })
}

/// One line when a journal part could not be read, so nobody takes the files alone for the whole picture.
pub fn journal_note(parts: &[Part]) -> Option<&'static str> {
    parts
        .iter()
        .any(|p| p.kind == "journal" && !p.readable)
        .then_some("Das Journal ist für diesen Benutzer nicht lesbar: Es kommen nur die Dateien in /var/log/stonewave/ zurück (audit.jsonl, und die Logs der eigenen Dienste, wenn `sudo stonewave setup --own-logs` sie dort ablegt).")
}

/// The same sentence in English, for `--lang en`. The reasons and notes in a [`Part`] are German (they are in the JSON, which does not
/// change with the language); the text for people says them in its own language. A reason that is not in this table is shown as it is.
const SENTENCES: &[(&str, &str)] = &[
    (
        NOT_ALLOWED,
        "The call to journalctl did not have an allowed form (internal error).",
    ),
    (
        NO_JOURNALCTL,
        "journalctl did not answer (it is missing, or it was too slow). The journal exists only on Linux with systemd.",
    ),
    (
        NO_RIGHT,
        "This user may not read the journal. Only root and members of the groups systemd-journal or adm may.",
    ),
    (JOURNALCTL_FAILED, "journalctl ended with an error."),
    (
        ROOT_ONLY,
        "Only root can read this log file. Run the command with sudo.",
    ),
    (ONLY_OWN, "Only this user's own entries are visible."),
    (
        "Den Ordner gibt es auf diesem Server nicht.",
        "This folder does not exist on this server.",
    ),
    (
        "Dieser Benutzer darf den Ordner nicht lesen.",
        "This user may not read the folder.",
    ),
    (
        "Der Ordner lässt sich nicht lesen.",
        "The folder cannot be read.",
    ),
    (
        "Der Dateiname ist nicht erlaubt.",
        "The file name is not allowed.",
    ),
    (
        "Dieser Benutzer darf die Datei nicht lesen.",
        "This user may not read the file.",
    ),
    (
        "Die Datei lässt sich nicht öffnen.",
        "The file cannot be opened.",
    ),
    (
        "Die Datei lässt sich nicht ansehen.",
        "The file cannot be looked at.",
    ),
    ("Das ist keine einfache Datei.", "This is not a plain file."),
    (
        "Die Datei lässt sich nicht lesen.",
        "The file cannot be read.",
    ),
];

/// A reason or a note of a [`Part`] in the language of the text.
pub(crate) fn said(sentence: &str, lang: Lang) -> String {
    if lang == Lang::De {
        return sentence.to_owned();
    }
    if let Some(&(_, en)) = SENTENCES.iter().find(|(de, _)| *de == sentence) {
        return en.to_owned();
    }
    match sentence.strip_prefix(JOURNALCTL_SAYS) {
        Some(why) => format!("journalctl says: {why}"),
        None => sentence.to_owned(),
    }
}

/// Plain text for the person at the server, in German or English. The log lines are the machine's own words, in both.
pub fn to_text(scope_name: &str, since: Since, errors: bool, parts: &[Part], lang: Lang) -> String {
    let mut out = match lang {
        Lang::De => format!(
            "Logs · {scope_name} · letzte {}{}\n",
            since.label(),
            if errors { " · nur Fehler" } else { "" }
        ),
        Lang::En => format!(
            "Logs · {scope_name} · last {}{}\n",
            since.label(),
            if errors { " · errors only" } else { "" }
        ),
    };
    for part in parts {
        if let Some(why) = &part.reason {
            out.push_str(&format!(
                "\n{}: {}\n",
                lang.pick("nicht lesbar", "not readable"),
                said(why, lang)
            ));
            if part.reason.as_deref() == Some(NO_RIGHT) {
                out.push_str(lang.pick(
                    "Mit `sudo stonewave server logs` geht es als root.\n",
                    "As root it works: `sudo stonewave server logs`.\n",
                ));
            }
            continue;
        }
        if let Some(note) = &part.note {
            out.push_str(&format!("\n{}\n", said(note, lang)));
        }
        if part.lines.is_empty() {
            out.push_str(match (errors, lang) {
                (true, Lang::De) => "\nKeine Fehler in diesem Zeitraum.\n",
                (false, Lang::De) => "\nKeine Einträge in diesem Zeitraum.\n",
                (true, Lang::En) => "\nNo errors in this period.\n",
                (false, Lang::En) => "\nNo entries in this period.\n",
            });
        } else {
            out.push('\n');
            for l in &part.lines {
                out.push_str(l);
                out.push('\n');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::time::Duration;

    /// A made-up server: `journalctl …` answers by its whole argument line; every call is recorded.
    #[derive(Default)]
    struct Fake {
        answers: HashMap<String, Ran>,
        calls: Mutex<Vec<String>>,
    }

    impl Fake {
        fn answer(mut self, args_contain: &str, ran: Ran) -> Self {
            self.answers.insert(args_contain.to_owned(), ran);
            self
        }
    }

    fn ok(text: &str) -> Ran {
        Ran {
            code: Some(0),
            stdout: text.to_owned(),
            stderr: String::new(),
        }
    }

    impl Probe for Fake {
        fn read(&self, _: &str) -> Option<String> {
            None
        }
        fn exists(&self, _: &str) -> bool {
            false
        }
        fn run(&self, _: &str, _: &[&str]) -> Option<String> {
            None
        }
        fn run_checked(&self, cmd: &str, args: &[&str]) -> Option<Ran> {
            let line = format!("{cmd} {}", args.join(" "));
            self.calls.lock().unwrap().push(line.clone());
            self.answers
                .iter()
                .find(|(k, _)| line.contains(k.as_str()))
                .map(|(_, v)| v.clone())
        }
        fn connect(&self, _: &str, _: u16) -> std::result::Result<Duration, String> {
            Err("no".into())
        }
        fn env(&self, _: &str) -> Option<String> {
            None
        }
    }

    struct Files(Vec<(&'static str, String)>);

    impl LogFiles for Files {
        fn names(&self) -> Result<Vec<String>, String> {
            Ok(self.0.iter().map(|f| f.0.to_owned()).collect())
        }
        fn tail(&self, name: &str) -> Result<String, String> {
            self.0
                .iter()
                .find(|f| f.0 == name)
                .map(|f| f.1.clone())
                .ok_or_else(|| "weg".to_owned())
        }
    }

    const NOW: u64 = 1_800_000_000;

    #[test]
    fn the_time_is_checked_strictly() {
        assert_eq!(Since::parse("1h").unwrap().minutes(), 60);
        assert_eq!(Since::parse("30m").unwrap().minutes(), 30);
        assert_eq!(Since::parse("7d").unwrap().minutes(), 7 * 24 * 60);
        assert_eq!(Since::parse("2d").unwrap().label(), "2d");
        assert_eq!(Since::parse("90m").unwrap().label(), "90m");
        for bad in [
            "",
            "h",
            "0h",
            "01h",
            "8d",
            "169h",
            "10081m",
            "1",
            "1x",
            "1 h",
            "-1h",
            "1h;id",
            "1h\n",
            "１h",
            "99999h",
            "1.5h",
            "yesterday",
            "1hour",
            "--all",
        ] {
            assert!(Since::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_unit_name_is_plain_or_refused() {
        for good in [
            "nginx",
            "nginx.service",
            "stonewave-sshd",
            "user@1000.service",
            "a_b.c",
        ] {
            assert_eq!(valid_unit(good).unwrap(), good);
        }
        for bad in [
            "",
            "-p",
            "--follow",
            ".hidden",
            "a b",
            "a;b",
            "a|b",
            "a$(id)",
            "a`id`",
            "a*",
            "a?",
            "a[b]",
            "a/b",
            "../x",
            "a\nb",
            "a&b",
            "ä",
            &"x".repeat(65),
        ] {
            assert!(valid_unit(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn only_the_fixed_shapes_of_journalctl_are_allowed() {
        let s = |v: &[&str]| v.iter().map(|x| (*x).to_owned()).collect::<Vec<String>>();
        let base = [
            "--no-pager",
            "--output=short-iso",
            "--utc",
            "--lines=2000",
            "--since=-60min",
        ];
        assert!(allowed_argv(&s(&base)));
        let mut with = base.to_vec();
        with.push("--priority=err");
        assert!(allowed_argv(&s(&with)));
        with.push("--unit=nginx.service");
        assert!(allowed_argv(&s(&with)));
        // what is not a shape
        for bad in [
            s(&[]),
            s(&base[..4]),
            s(&[
                "--no-pager",
                "--output=export",
                "--utc",
                "--lines=2000",
                "--since=-60min",
            ]),
            s(&[
                "--no-pager",
                "--output=short-iso",
                "--utc",
                "--lines=2001",
                "--since=-60min",
            ]),
            s(&[
                "--no-pager",
                "--output=short-iso",
                "--utc",
                "--lines=2000",
                "--since=-10081min",
            ]),
            s(&[
                "--no-pager",
                "--output=short-iso",
                "--utc",
                "--lines=2000",
                "--since=-1min;id",
            ]),
            s(&[&base[..], &["--unit=-x"]].concat()),
            s(&[&base[..], &["--unit=a b"]].concat()),
            s(&[&base[..], &["--follow"]].concat()),
            s(&[&base[..], &["--file=/etc/shadow"]].concat()),
            s(&[&base[..], &["--directory=/x"]].concat()),
            s(&[&base[..], &["--priority=err", "--priority=err"]].concat()),
            s(&[&base[..], &["--unit=a", "--unit=b"]].concat()),
            s(&[&base[..], &["--unit=a", "--priority=err"]].concat()),
            s(&[&base[..], &["-u", "a"]].concat()),
            s(&[&base[..], &["--grep=x"]].concat()),
            s(&[&base[..], &["--output=json"]].concat()),
        ] {
            assert!(!allowed_argv(&bad), "{bad:?}");
        }
    }

    #[test]
    fn every_call_that_is_made_has_an_allowed_shape_and_nothing_else_is_run() {
        let rec = Fake::default();
        for scope in [Scope::System, Scope::Unit("nginx".into())] {
            for errors in [false, true] {
                for since in ["1m", "1h", "7d"] {
                    let _ = read_journal(
                        &rec,
                        "x",
                        &scope,
                        Since::parse(since).unwrap(),
                        errors,
                        false,
                    );
                }
            }
        }
        let _ = own_service(&rec, &Files(vec![]), true, NOW);
        let calls = rec.calls.lock().unwrap().clone();
        assert!(calls.len() >= 14, "{}", calls.len());
        for c in &calls {
            let words: Vec<String> = c.split(' ').map(str::to_owned).collect();
            assert_eq!(words[0], "journalctl", "{c}");
            assert!(allowed_argv(&words[1..]), "{c}");
            assert!(!c.contains("sudo"), "{c}");
        }
    }

    #[test]
    fn no_other_source_file_runs_journalctl() {
        // `journalctl` stands in this file only; the health checks must not run it (they have their own test), and nothing else may
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut stack = vec![dir];
        let mut seen = 0;
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    let text = std::fs::read_to_string(&p).unwrap();
                    let production = text.split("#[cfg(test)]").next().unwrap();
                    if production.contains("\"journalctl\"") {
                        assert!(p.ends_with("logs.rs"), "{} runs journalctl", p.display());
                        seen += 1;
                    }
                }
            }
        }
        assert_eq!(seen, 1);
    }

    #[test]
    fn lines_come_back_newest_last_cut_and_without_control_characters() {
        let mut text = String::new();
        for i in 0..250 {
            text.push_str(&format!("2026-12-03T10:00:00+0000 h app[1]: line {i}\n"));
        }
        text.push_str(
            "2026-12-03T10:01:00+0000 h app[1]: bad \u{1b}[31mred\u{1b}[0m \u{202e}x\r\n",
        );
        text.push_str(&format!(
            "2026-12-03T10:02:00+0000 h app[1]: {}\n",
            "y".repeat(1000)
        ));
        text.push_str("-- No entries --\n");
        let fake = Fake::default().answer("--priority=err", ok(&text));
        let part = read_journal(
            &fake,
            "journal",
            &Scope::System,
            Since::parse("1h").unwrap(),
            true,
            false,
        );
        assert!(part.readable);
        assert_eq!(part.lines.len(), MAX_LINES);
        assert!(part.lines.last().unwrap().ends_with('…'));
        assert!(part.lines.last().unwrap().chars().count() <= MAX_LINE_CHARS + 1);
        let all = part.lines.join("\n");
        assert!(!all.contains('\u{1b}') && !all.contains('\u{202e}') && !all.contains('\r'));
        assert!(all.contains("bad ?[31mred?[0m ?x"));
        assert!(!all.contains("-- No entries"));
        assert!(
            !all.contains("line 0\n") && all.contains("line 249") || part.lines.len() == MAX_LINES
        );
    }

    #[test]
    fn a_user_without_the_right_gets_one_sentence_and_not_an_error() {
        let hint = Ran {
            code: Some(0),
            stdout: "-- No entries --\n".into(),
            stderr: "Hint: You are currently not seeing messages from other users and the system.\n      Users in groups 'adm', 'systemd-journal' can see all messages.\n".into(),
        };
        let denied = Ran {
            code: Some(1),
            stdout: String::new(),
            stderr: "No journal files were opened due to insufficient permissions.\n".into(),
        };
        for ran in [hint.clone(), denied] {
            let fake = Fake::default().answer("journalctl", ran);
            let p = &local(
                &fake,
                &Scope::Unit("nginx".into()),
                Since::parse("1h").unwrap(),
                true,
            )[0];
            assert!(!p.readable);
            assert!(
                p.reason
                    .as_deref()
                    .unwrap()
                    .contains("darf das Journal nicht lesen")
            );
            let text = to_text(
                "nginx",
                Since::parse("1h").unwrap(),
                true,
                std::slice::from_ref(p),
                Lang::De,
            );
            assert!(
                text.contains("nicht lesbar: Dieser Benutzer darf"),
                "{text}"
            );
            assert!(text.contains("sudo stonewave server logs"));
            // the same in English: no German word is left in it
            let en = to_text(
                "nginx",
                Since::parse("1h").unwrap(),
                true,
                std::slice::from_ref(p),
                Lang::En,
            );
            assert!(
                en.contains("not readable: This user may not read the journal."),
                "{en}"
            );
            assert!(en.contains("As root it works: `sudo stonewave server logs`."));
            assert!(!en.contains("Benutzer") && !en.contains("lesbar"), "{en}");
        }
        // the hint with some own lines: readable, with the remark
        let some = Ran {
            stdout: "2026-12-03T10:00:00+0000 h me[1]: hello\n".into(),
            ..hint
        };
        let fake = Fake::default().answer("journalctl", some);
        let p = &local(&fake, &Scope::System, Since::parse("1h").unwrap(), false)[0];
        assert!(p.readable && p.lines.len() == 1 && p.note.is_some());
    }

    #[test]
    fn no_journalctl_and_no_entries_are_told_plainly() {
        let none = Fake::default();
        let p = &local(&none, &Scope::System, Since::parse("1h").unwrap(), false)[0];
        assert!(!p.readable && p.reason.as_deref().unwrap().contains("journalctl"));
        let empty = Fake::default().answer("journalctl", ok("-- No entries --"));
        let p = &local(&empty, &Scope::System, Since::parse("1h").unwrap(), true)[0];
        assert!(p.readable && p.lines.is_empty());
        let t = to_text(
            "journal",
            Since::parse("1h").unwrap(),
            true,
            std::slice::from_ref(p),
            Lang::De,
        );
        assert!(t.contains("Keine Fehler in diesem Zeitraum."));
        let t = to_text(
            "journal",
            Since::parse("1h").unwrap(),
            true,
            std::slice::from_ref(p),
            Lang::En,
        );
        assert!(t.contains("No errors in this period."), "{t}");
        assert!(
            t.starts_with("Logs · journal · last 1h · errors only"),
            "{t}"
        );
        let failed = Fake::default().answer(
            "journalctl",
            Ran {
                code: Some(1),
                stdout: String::new(),
                stderr: "Failed to open: boom\u{1b}\n".into(),
            },
        );
        let p = &local(&failed, &Scope::System, Since::parse("1h").unwrap(), false)[0];
        assert!(!p.readable && p.reason.as_deref().unwrap().contains("boom?"));
    }

    #[test]
    fn the_agent_reads_our_own_units_and_files_and_secrets_never_leave() {
        let journal = "2026-12-03T10:00:00+0000 h stonewaved[1]: relay up\n\
                       2026-12-03T10:00:01+0000 h stonewaved[1]: Authorization: Bearer abcDEF123456789xyzTOKEN\n\
                       2026-12-03T10:00:02+0000 h stonewaved[1]: connect password=hunter2 failed\n";
        let fake = Fake::default()
            .answer("--unit=stonewaved", ok(journal))
            .answer(
                "--unit=stonewave-sshd",
                ok("2026-12-03T10:00:03+0000 h sshd[2]: key=3f9a1c7e5b2d4f60a8c9e1b3d5f70a2c\n"),
            );
        let files = Files(vec![(
            "audit.jsonl",
            format!(
                "{{\"ts\":{},\"event\":\"agent-command\",\"command\":\"old\",\"result\":\"refused\"}}\n{{\"ts\":{},\"event\":\"agent-command\",\"command\":\"api_key=0123456789abcdef0123456789abcdef\",\"result\":\"refused\"}}\nno date but error here\n",
                NOW - 3 * 86_400,
                NOW - 60
            ),
        )]);
        let (since, parts) = own_service(&fake, &files, false, NOW);
        assert_eq!(since.label(), "1d");
        let calls = fake.calls.lock().unwrap().clone();
        assert_eq!(calls.len(), 2);
        assert!(
            calls[0].contains("--unit=stonewaved") && calls[1].contains("--unit=stonewave-sshd")
        );
        let all = serde_json::to_string(&to_json(
            "h",
            NOW,
            "own-service",
            since,
            false,
            true,
            &parts,
        ))
        .unwrap();
        for secret in [
            "abcDEF123456789xyzTOKEN",
            "hunter2",
            "3f9a1c7e5b2d4f60a8c9e1b3d5f70a2c",
            "0123456789abcdef0123456789abcdef",
        ] {
            assert!(!all.contains(secret), "{secret} left in {all}");
        }
        assert!(all.contains("relay up"));
        // the file: the old line is outside the window, the undated one stays
        let file = parts.iter().find(|p| p.id == "audit.jsonl").unwrap();
        assert_eq!(file.lines.len(), 2, "{:?}", file.lines);
        assert!(file.redacted >= 1);
        let unit = parts.iter().find(|p| p.id == "stonewaved.service").unwrap();
        assert_eq!(unit.redacted, 2);
        // errors only on a file keeps the lines that look like errors
        let (_, parts) = own_service(&fake, &files, true, NOW);
        let file = parts.iter().find(|p| p.id == "audit.jsonl").unwrap();
        assert_eq!(file.lines.len(), 2);
        assert!(calls.iter().all(|c| !c.contains("--priority")));
        assert!(
            fake.calls
                .lock()
                .unwrap()
                .iter()
                .skip(2)
                .all(|c| c.contains("--priority=err"))
        );
    }

    #[test]
    fn a_missing_folder_or_file_is_a_sentence_for_that_part() {
        struct Gone;
        impl LogFiles for Gone {
            fn names(&self) -> Result<Vec<String>, String> {
                Err("Den Ordner gibt es auf diesem Server nicht.".into())
            }
            fn tail(&self, _: &str) -> Result<String, String> {
                Err("x".into())
            }
        }
        let parts = read_files(
            &Gone,
            OWN_LOG_DIR,
            Since::parse("1h").unwrap(),
            false,
            NOW,
            true,
        );
        assert_eq!(parts.len(), 1);
        assert!(!parts[0].readable && parts[0].id == OWN_LOG_DIR);
        assert!(plain_log_name("audit.jsonl") && plain_log_name("daemon.log"));
        for bad in ["", ".x", "a/b", "a b", "a.gz", "..", "a\n", "ä.log"] {
            assert!(!plain_log_name(bad), "{bad:?}");
        }
    }

    /// What Linux prints is what it printed before a Windows PC had its own reader: no `os` field, the journal first, the same words.
    #[test]
    fn the_linux_output_is_unchanged() {
        let parts = vec![
            Part {
                id: "journal".into(),
                kind: "journal",
                readable: true,
                reason: None,
                note: None,
                lines: vec!["2026-12-03T10:00:01+0000 h a[1]: boom".into()],
                redacted: 0,
            },
            Part::unreadable("stonewaved.log", "file", ROOT_ONLY),
        ];
        let since = Since::parse("1h").unwrap();
        let v = to_json("box", 7, "system", since, true, false, &parts);
        assert_eq!(
            v.to_string(),
            r#"{"applicable":true,"errors_only":true,"host":"box","journal_note":null,"max_lines":200,"schema":"stonewave.logs/1","scope":"system","secrets_blacked_out":false,"since":"1h","sources":[{"id":"journal","kind":"journal","line_count":1,"lines":["2026-12-03T10:00:01+0000 h a[1]: boom"],"note":null,"readable":true,"reason":null,"redacted_lines":0},{"id":"stonewaved.log","kind":"file","line_count":0,"lines":[],"note":null,"readable":false,"reason":"Diese Log-Datei kann nur root lesen. Starte den Befehl mit sudo.","redacted_lines":0}],"stonewave":""#.to_owned()
                + crate::VERSION
                + r#"","ts":7}"#
        );
        assert!(v.get("os").is_none());
        assert_eq!(
            to_text("Journal", since, true, &parts, Lang::De),
            "Logs · Journal · letzte 1h · nur Fehler

2026-12-03T10:00:01+0000 h a[1]: boom

nicht lesbar: Diese Log-Datei kann nur root lesen. Starte den Befehl mit sudo.
"
        );
        assert_eq!(
            to_text("Journal", since, false, &parts[1..], Lang::En),
            "Logs · Journal · last 1h

not readable: Only root can read this log file. Run the command with sudo.
"
        );
    }

    /// The reader of the own log files takes a folder as a path, on every system: plain names only, the end of a big file, and a name that is
    /// not plain is refused even when asked for by name.
    #[test]
    fn the_real_reader_works_on_a_path_of_any_system() {
        let dir = std::env::temp_dir().join(format!("sw-logs-path-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(
            dir.join("a.log"),
            "one
two
",
        )
        .unwrap();
        std::fs::write(dir.join("old.log.gz"), "x").unwrap();
        let big: String = (0..40_000)
            .map(|i| {
                format!(
                    "line {i}
"
                )
            })
            .collect();
        std::fs::write(dir.join("big.log"), &big).unwrap();
        let files = RealFiles { dir: dir.clone() };
        assert_eq!(files.names().unwrap(), ["a.log", "big.log"]);
        assert_eq!(
            files.tail("a.log").unwrap(),
            "one
two
"
        );
        assert!(files.tail("sub").is_err());
        assert!(files.tail("../a.log").is_err());
        assert!(files.tail("missing.log").is_err());
        let tail = files.tail("big.log").unwrap();
        assert!(tail.len() as u64 <= MAX_FILE_BYTES);
        assert!(
            tail.ends_with(
                "line 39999
"
            ) && tail.starts_with("line ")
        );
        assert!(files.modified("a.log").is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn the_real_folder_skips_links_and_other_folders_and_reads_only_the_end() {
        let dir = std::env::temp_dir().join(format!("sw-logs-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a.log"), "one\ntwo\n").unwrap();
        std::fs::write(dir.join("old.log.gz"), "x").unwrap();
        // a link to a file outside the folder
        let other = std::env::temp_dir().join(format!("sw-logs-outside-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&other);
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("secret.txt"), "TOP SECRET").unwrap();
        std::os::unix::fs::symlink(other.join("secret.txt"), dir.join("link.log")).unwrap();
        let big: String = (0..40_000).map(|i| format!("line {i}\n")).collect();
        std::fs::write(dir.join("big.log"), &big).unwrap();
        let files = RealFiles { dir: dir.clone() };
        assert_eq!(files.names().unwrap(), ["a.log", "big.log"]);
        assert_eq!(files.tail("a.log").unwrap(), "one\ntwo\n");
        // a name that is a link is refused even when asked for by name
        assert!(files.tail("link.log").is_err());
        assert!(files.tail("sub").is_err());
        assert!(files.tail("../a.log").is_err());
        let tail = files.tail("big.log").unwrap();
        assert!(tail.len() as u64 <= MAX_FILE_BYTES);
        assert!(tail.ends_with("line 39999\n") && tail.starts_with("line "));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&other);
    }

    #[test]
    fn the_journal_is_blacked_out_before_it_is_cut() {
        // a key block starts 240 lines before the end and runs on into the window of the newest 200 lines
        let mut text = String::new();
        for i in 0..40 {
            text.push_str(&format!("2026-12-03T10:00:00+0000 h app[1]: early {i}\n"));
        }
        text.push_str("2026-12-03T10:00:01+0000 h app[1]: -----BEGIN OPENSSH PRIVATE KEY-----\n");
        for i in 0..100 {
            text.push_str(&format!(
                "2026-12-03T10:00:02+0000 h app[1]: b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAAB{i:04}\n"
            ));
        }
        text.push_str("2026-12-03T10:00:03+0000 h app[1]: -----END OPENSSH PRIVATE KEY-----\n");
        for i in 0..160 {
            text.push_str(&format!("2026-12-03T10:00:04+0000 h app[1]: late {i}\n"));
        }
        let fake = Fake::default().answer("--unit=stonewaved", ok(&text));
        let (_, parts) = own_service(&fake, &Files(vec![]), false, NOW);
        let unit = parts.iter().find(|p| p.id == "stonewaved.service").unwrap();
        assert_eq!(unit.lines.len(), MAX_LINES);
        let all = unit.lines.join("\n");
        assert!(!all.contains("b3BlbnNz"), "a key line reached the agent");
        assert!(all.contains("late 159"));
        // the call asks for a wide read, never for the final window
        let calls = fake.calls.lock().unwrap().clone();
        assert!(calls[0].contains("--lines=2000") && !calls[0].contains("--lines=200 "));
    }

    #[test]
    fn the_agent_reads_the_fixed_file_names_only_and_dates_the_lines_it_can() {
        let files = Files(vec![
            (
                "stonewaved.log",
                format!(
                    "2026-11-01T10:00:00Z stonewaved: very old\n{} stonewaved: fresh password=hunter2\nundated line\n",
                    crate::agent::timefmt::format_iso(NOW as i64 - 30)
                ),
            ),
            (
                "stonewave-sshd.log",
                "2026-12-03T10:00:00.123456+00:00 h sshd[2]: x\n".into(),
            ),
            ("other.log", "SHOULD NOT BE READ\n".into()),
            ("stonewaved.log.1", "SHOULD NOT BE READ\n".into()),
        ]);
        let fake = Fake::default();
        let (_, parts) = own_service(&fake, &files, false, NOW);
        let ids: Vec<&str> = parts
            .iter()
            .filter(|p| p.kind == "file")
            .map(|p| p.id.as_str())
            .collect();
        assert_eq!(ids, ["stonewaved.log", "stonewave-sshd.log"]);
        let all = serde_json::to_string(&parts.iter().map(Part::json).collect::<Vec<_>>()).unwrap();
        assert!(
            !all.contains("SHOULD NOT") && !all.contains("very old") && !all.contains("hunter2")
        );
        let d = parts.iter().find(|p| p.id == "stonewaved.log").unwrap();
        assert_eq!(d.lines.len(), 2, "{:?}", d.lines);
    }

    /// A folder where one file may not be read (a person who is not root).
    struct Denied(Files);

    impl LogFiles for Denied {
        fn names(&self) -> Result<Vec<String>, String> {
            self.0.names()
        }
        fn tail(&self, name: &str) -> Result<String, String> {
            if name == "stonewave-sshd.log" {
                Err("Dieser Benutzer darf die Datei nicht lesen.".into())
            } else {
                self.0.tail(name)
            }
        }
    }

    #[test]
    fn server_logs_shows_the_own_files_when_the_step_is_on_and_one_sentence_when_it_may_not() {
        let line = format!(
            "{} stonewaved: hello password=hunter2xyz",
            crate::agent::timefmt::format_iso(NOW as i64 - 30)
        );
        let files = Files(vec![
            ("stonewaved.log", line.clone()),
            ("stonewave-sshd.log", "x".into()),
            ("audit.jsonl", "NOT FOR THIS".into()),
        ]);
        let fake = Fake::default().answer("--unit=stonewaved", ok("journal line\n"));
        let since = Since::parse("1h").unwrap();
        let ids = |parts: &[Part]| parts.iter().map(|p| p.id.clone()).collect::<Vec<_>>();
        // step off: the journal only
        let off = local_with_files(
            &fake,
            &files,
            false,
            &Scope::Unit("stonewaved".into()),
            since,
            false,
            NOW,
        );
        assert_eq!(ids(&off), ["stonewaved"]);
        // step on: the journal and the file of that unit, as written (nothing blacked out), and no other file
        let on = local_with_files(
            &fake,
            &files,
            true,
            &Scope::Unit("stonewaved".into()),
            since,
            false,
            NOW,
        );
        assert_eq!(ids(&on), ["stonewaved", "stonewaved.log"]);
        assert_eq!(on[1].lines, [line]);
        assert_eq!(on[1].redacted, 0);
        // another unit gets nothing from the files; the system gets both, never the audit log
        let other = local_with_files(
            &fake,
            &files,
            true,
            &Scope::Unit("nginx".into()),
            since,
            false,
            NOW,
        );
        assert_eq!(ids(&other), ["nginx"]);
        let all = local_with_files(&fake, &files, true, &Scope::System, since, false, NOW);
        assert_eq!(
            ids(&all),
            ["journal", "stonewaved.log", "stonewave-sshd.log"]
        );
        // not root: one sentence for the file, the rest stays
        let denied = Denied(Files(vec![
            ("stonewaved.log", "a".into()),
            ("stonewave-sshd.log", "b".into()),
        ]));
        let d = local_with_files(
            &fake,
            &denied,
            true,
            &Scope::Unit("stonewave-sshd".into()),
            since,
            false,
            NOW,
        );
        let f = d.iter().find(|p| p.id == "stonewave-sshd.log").unwrap();
        assert!(!f.readable);
        assert_eq!(
            f.reason.as_deref(),
            Some("Diese Log-Datei kann nur root lesen. Starte den Befehl mit sudo.")
        );
    }

    /// A sentence of the English text for each German reason or note a part can carry; none is left German under `--lang en`.
    #[test]
    fn every_german_reason_has_an_english_sentence() {
        let part = |reason: &str, note: Option<&str>| Part {
            id: "x".into(),
            kind: "journal",
            readable: false,
            reason: Some(reason.to_owned()),
            note: note.map(str::to_owned),
            lines: Vec::new(),
            redacted: 0,
        };
        for (de, en) in SENTENCES {
            assert_eq!(said(de, Lang::De), *de);
            assert_eq!(said(de, Lang::En), *en);
            assert_ne!(de, en);
            // English words only: no umlaut and none of the German function words
            assert!(!en.contains(['ä', 'ö', 'ü', 'ß']), "{en}");
            for w in [" der ", " die ", " nicht ", " kann ", " darf "] {
                assert!(!en.contains(w), "{en}");
            }
        }
        // every reason the readers can produce
        for reason in [
            NOT_ALLOWED,
            NO_JOURNALCTL,
            NO_RIGHT,
            JOURNALCTL_FAILED,
            ROOT_ONLY,
            ONLY_OWN,
        ] {
            assert!(
                SENTENCES.iter().any(|(de, _)| *de == reason),
                "{reason} has no English"
            );
        }
        assert_eq!(
            said("journalctl meldet: Failed to open: boom", Lang::En),
            "journalctl says: Failed to open: boom"
        );
        let en = to_text(
            "journal",
            Since::parse("1h").unwrap(),
            false,
            &[part(ROOT_ONLY, None)],
            Lang::En,
        );
        assert!(en.contains("Only root can read this log file."), "{en}");
        // the JSON keeps its German sentence whatever the text says
        assert_eq!(
            part(ROOT_ONLY, None).json()["reason"],
            Value::String(ROOT_ONLY.into())
        );
    }

    #[test]
    fn a_wrong_time_or_service_name_is_refused_in_the_language_of_the_text() {
        assert!(
            Since::parse_in("2x", Lang::De)
                .unwrap_err()
                .contains("ist keine Zeitangabe")
        );
        assert!(
            Since::parse_in("2x", Lang::En)
                .unwrap_err()
                .contains("is not a time")
        );
        assert!(
            valid_unit_in("a b", Lang::De)
                .unwrap_err()
                .contains("ist kein Dienstname")
        );
        assert!(
            valid_unit_in("a b", Lang::En)
                .unwrap_err()
                .contains("is not a service name")
        );
    }

    /// Rendered samples of the Linux text output in both languages (run with `--nocapture` to read them).
    #[test]
    fn samples_in_both_languages() {
        let lines = |n: &str| Part {
            id: n.into(),
            kind: "journal",
            readable: true,
            reason: None,
            note: Some(ONLY_OWN.into()),
            lines: vec!["2026-12-03T10:00:00+0000 h me[1]: hello".into()],
            redacted: 0,
        };
        let parts = [
            lines("journal"),
            Part::unreadable("stonewaved.log", "file", ROOT_ONLY),
        ];
        let since = Since::parse("2h").unwrap();
        for lang in [Lang::De, Lang::En] {
            let t = to_text("Journal", since, false, &parts, lang);
            println!(
                "--- logs, {}
{t}",
                lang.code()
            );
        }
        let de = to_text("Journal", since, false, &parts, Lang::De);
        let en = to_text("Journal", since, false, &parts, Lang::En);
        assert!(
            de.contains("letzte 2h") && de.contains("kann nur root lesen"),
            "{de}"
        );
        assert!(en.contains("last 2h") && en.contains("Only this user's own entries"));
    }
}
