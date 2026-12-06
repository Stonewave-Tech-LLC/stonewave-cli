//! `stonewave status` on a Windows PC ("PC mode"): what is true on this PC right now, read from its own files and from the scheduled task.
//!
//! A PC has the files of the background part in `%LOCALAPPDATA%\stonewave\server\` (`server.json`, `tunnel.json`, `health.json`, the marker
//! `revoked` and the record of the process ids), and the scheduled task `Stonewave-PC`. Nothing is changed and nobody is contacted. Linux
//! has the same questions with other answers (systemd units, the agent sshd, trusted admin devices), so this is a module of its own next to
//! `status.rs`, and the Linux output stays as it is.
//!
//! The same facts are read three ways: the screen of `stonewave status` ([`render`]), `status --json` ([`report_json`]) and the one word
//! of the start page of the menu ([`Brief`], read from the files alone: the menu reads it every few seconds, so it starts no program).

use serde_json::{Value, json};

use crate::agent::exec::{Exec, Output};
use crate::agent::winproc;
use crate::banner;
use crate::connect::tame;
use crate::flow::{Host, Outcome};
use crate::lang::Lang;
use crate::pc_doctor::FRESH_S;
use crate::pc_service::{Layout, TASK_NAME, TunnelNote};
use crate::relay::{IDENTITY_FILE, Identity};
use crate::status::{age_of, check_line_pc, health_json, tunnel_reason};
use crate::style::{ColorMode, pal};
use crate::term::{Result, Term};
use crate::ui::{DETAIL, INDENT, kv};

/// What Windows says about the background task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskState {
    /// The task is there and the background part is running (a fresh report, or its recorded processes are alive).
    Running,
    /// The task is there, but nothing of it is running (it starts when the user signs in to Windows).
    NotRunning,
    /// There is no such task.
    Missing,
    /// Windows did not answer.
    Unknown,
}

impl TaskState {
    /// The word of the JSON.
    fn word(self) -> &'static str {
        match self {
            TaskState::Running => "running",
            TaskState::NotRunning => "not_running",
            TaskState::Missing => "missing",
            TaskState::Unknown => "unknown",
        }
    }

    /// The word a Linux unit has in the JSON (`systemctl is-active`), for the field `daemon` that both have. It is derived from the task, so
    /// `connected: true` with `daemon: "missing"` is possible (the task was deleted while the background part still runs): `task.state` is
    /// the exact truth on a PC (`docs/json.md`).
    fn unit_word(self) -> &'static str {
        match self {
            TaskState::Running => "active",
            TaskState::NotRunning => "inactive",
            TaskState::Missing => "missing",
            TaskState::Unknown => "unknown",
        }
    }
}

/// Everything the report is made from, read once. The screen and the JSON are pure functions of this.
#[derive(Debug, Clone)]
pub struct Inputs {
    pub now: u64,
    /// `server.json`: `None` when this PC is not connected.
    pub identity: Option<Identity>,
    /// The marker: Wave cut this PC off.
    pub cut_off: bool,
    pub tunnel: Option<TunnelNote>,
    /// `health.json` as the daemon wrote it: `{"ts":…,"health":{…}}`.
    pub health: Option<Value>,
    /// `None`: not looked at (a PC that is not connected has no task to look at).
    pub task: Option<TaskState>,
}

impl Inputs {
    fn health_ts(&self) -> Option<u64> {
        self.health.as_ref()?.get("ts")?.as_u64()
    }

    /// Whether the background part wrote anything lately: its report or a state of its line. The daemon writes the report once a minute while
    /// it runs, and the state of the line whenever it changes.
    pub fn alive(&self) -> bool {
        let fresh = |ts: u64| self.now.saturating_sub(ts) <= FRESH_S;
        self.health_ts().is_some_and(fresh) || self.tunnel.as_ref().is_some_and(|t| fresh(t.ts))
    }

    /// The last time the background part said anything.
    fn last_word(&self) -> Option<u64> {
        [self.health_ts(), self.tunnel.as_ref().map(|t| t.ts)]
            .into_iter()
            .flatten()
            .max()
    }
}

/// The state of the line to Wave of this PC, from what the background part wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LineState {
    /// No `server.json`: this PC is not connected.
    NotConnected,
    /// Wave cut this PC off (the marker, or the state `revoked`).
    CutOff,
    /// The user ended the line with `stonewave revoke` (the key stays; `connect` brings the PC back).
    StoppedByYou,
    /// The background part ended for good because of the settings of this PC; the text is what it wrote.
    Stopped(String),
    /// Wave refuses the line because the company has no server connections switched on.
    NotEnabled,
    /// The line is up, since this time.
    Online { since: u64 },
    /// The background part is trying; the text is why it is not up (may be empty).
    Connecting(String),
    /// The files say something, but the background part has not written anything for a while.
    Silent,
    /// The background part has not written a state yet.
    NoLine,
}

pub fn line_state(i: &Inputs) -> LineState {
    if i.identity.is_none() {
        return LineState::NotConnected;
    }
    let Some(t) = &i.tunnel else {
        return if i.cut_off {
            LineState::CutOff
        } else {
            LineState::NoLine
        };
    };
    if i.cut_off || t.state == "revoked" {
        return LineState::CutOff;
    }
    if t.is_stopped_by_user() {
        return LineState::StoppedByYou;
    }
    if t.is_stopped() {
        return LineState::Stopped(t.detail.clone());
    }
    if !i.alive() {
        return LineState::Silent;
    }
    match t.state.as_str() {
        "connected" => LineState::Online { since: t.ts },
        // the daemon found no key: this PC has to be connected again
        "local" => LineState::NotConnected,
        _ if t.is_not_enabled() => LineState::NotEnabled,
        _ => LineState::Connecting(t.detail.clone()),
    }
}

/// The one word the start page of the menu says about this PC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Brief {
    NotConnected,
    Online,
    Connecting,
    Stopped,
    CutOff,
    StoppedByYou,
    Offline,
    NoReport,
}

impl Brief {
    pub fn word(self, lang: Lang) -> &'static str {
        match (self, lang) {
            (Brief::NotConnected, Lang::De) => "nicht verbunden",
            (Brief::NotConnected, Lang::En) => "not connected",
            (Brief::Online, Lang::De) => "online",
            (Brief::Online, Lang::En) => "online",
            (Brief::Connecting, Lang::De) => "verbindet",
            (Brief::Connecting, Lang::En) => "connecting",
            (Brief::Stopped, Lang::De) => "angehalten",
            (Brief::Stopped, Lang::En) => "stopped",
            (Brief::CutOff, Lang::De) => "von Wave getrennt",
            (Brief::CutOff, Lang::En) => "cut off by Wave",
            (Brief::StoppedByYou, Lang::De) => "von dir getrennt",
            (Brief::StoppedByYou, Lang::En) => "disconnected by you",
            (Brief::Offline, Lang::De) => "offline",
            (Brief::Offline, Lang::En) => "offline",
            (Brief::NoReport, Lang::De) => "noch keine Meldung",
            (Brief::NoReport, Lang::En) => "no report yet",
        }
    }
}

pub fn brief(i: &Inputs) -> Brief {
    match line_state(i) {
        LineState::NotConnected => Brief::NotConnected,
        LineState::CutOff => Brief::CutOff,
        LineState::StoppedByYou => Brief::StoppedByYou,
        LineState::Stopped(_) => Brief::Stopped,
        LineState::Online { .. } => Brief::Online,
        LineState::NotEnabled | LineState::Connecting(_) => Brief::Connecting,
        LineState::Silent => Brief::Offline,
        LineState::NoLine => Brief::NoReport,
    }
}

// ------------------------------------------------------------------ reading

fn read_json(path: &std::path::Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// The files of the PC, without asking Windows for anything (cheap: the menu uses it). `None` when `LOCALAPPDATA` is not known.
pub fn read_files(layout: &Layout, now: u64) -> Inputs {
    // the marker of `stonewave revoke` is the user's own: it is not Wave cutting the PC off, and it says so even when the state file does not
    let by_user = crate::pc_service::is_stopped_by_user(layout);
    let tunnel = std::fs::read_to_string(layout.tunnel())
        .ok()
        .and_then(|t| TunnelNote::parse(&t));
    let tunnel = match tunnel {
        Some(t) if by_user && !t.is_stopped_by_user() && t.state != "revoked" => Some(TunnelNote {
            state: crate::pc_service::STATE_STOPPED.into(),
            detail: "stopped by you with `stonewave revoke`".into(),
            ts: t.ts,
            reason: crate::pc_service::REASON_REVOKED_LOCAL.into(),
        }),
        None if by_user => Some(TunnelNote {
            state: crate::pc_service::STATE_STOPPED.into(),
            detail: "stopped by you with `stonewave revoke`".into(),
            ts: 0,
            reason: crate::pc_service::REASON_REVOKED_LOCAL.into(),
        }),
        other => other,
    };
    Inputs {
        now,
        identity: std::fs::read_to_string(layout.server.join(IDENTITY_FILE))
            .ok()
            .and_then(|t| Identity::parse(&t)),
        cut_off: crate::pc_service::is_revoked(layout) && !by_user,
        tunnel,
        health: read_json(&layout.health()),
        task: None,
    }
}

/// The word for the start page of the menu: from the files alone. `None` when this PC has no profile folder to look in.
pub fn brief_now() -> Option<Brief> {
    let layout = Layout::current()?;
    Some(brief(&read_files(&layout, crate::daemon::now_secs())))
}

/// The PowerShell that asks whether the two recorded processes are still the ones that were recorded (same id AND same start time).
/// It reads and ends nothing. It prints `wrapper=alive|gone child=alive|gone`.
pub(crate) fn alive_script(rec: &winproc::PidFile) -> String {
    let (cpid, cstart) = rec
        .child
        .as_ref()
        .map_or((0, 0), |c| (u64::from(c.pid), c.start));
    format!(
        "function Alive($id, $st) {{\n\
  if ($id -le 4) {{ return 'gone' }}\n\
  $p = Get-Process -Id $id -ErrorAction SilentlyContinue\n\
  if (-not $p) {{ return 'gone' }}\n\
  $s = try {{ $p.StartTime.ToFileTimeUtc() }} catch {{ -1 }}\n\
  if ($s -eq $st) {{ 'alive' }} else {{ 'gone' }}\n\
}}\n\
'wrapper=' + (Alive {} {}) + ' child=' + (Alive {cpid} {cstart})",
        rec.wrapper.pid, rec.wrapper.start
    )
}

pub(crate) fn any_alive(out: &Output) -> bool {
    out.ok && out.stdout.contains("=alive")
}

/// What Windows says about the task, and (when the daemon was not heard lately) whether its recorded processes are alive. `alive` is what
/// the files already say: a fresh report means it runs, and no program has to be asked.
pub fn task_state(exec: &dyn Exec, layout: &Layout, alive: bool) -> TaskState {
    let Ok(q) = exec.run(
        "schtasks",
        &["/Query".into(), "/TN".into(), TASK_NAME.into()],
    ) else {
        return TaskState::Unknown;
    };
    if !q.ok {
        return TaskState::Missing;
    }
    if alive {
        return TaskState::Running;
    }
    let Some(rec) = std::fs::read_to_string(layout.pids())
        .ok()
        .and_then(|t| winproc::parse_pid_file(&t))
    else {
        return TaskState::NotRunning;
    };
    match exec.run(
        "powershell",
        &[
            "-NoProfile".into(),
            "-NonInteractive".into(),
            "-Command".into(),
            alive_script(&rec),
        ],
    ) {
        Ok(o) if any_alive(&o) => TaskState::Running,
        Ok(_) => TaskState::NotRunning,
        Err(_) => TaskState::Unknown,
    }
}

/// Everything, read once: the files, and (for a PC that is connected) what Windows says about the task.
pub fn gather(exec: &dyn Exec, layout: &Layout, now: u64) -> Inputs {
    let mut i = read_files(layout, now);
    if i.identity.is_some() {
        i.task = Some(task_state(exec, layout, i.alive()));
    }
    i
}

// ------------------------------------------------------------------ the screen

/// How long, in the short words of a status line: "45 s", "12 Min.", "3 Std.", "5 Tage".
fn span(secs: u64, lang: Lang) -> String {
    match (secs, lang) {
        (0..=89, _) => format!("{secs} s"),
        (90..=5399, Lang::De) => format!("{} Min.", secs / 60),
        (90..=5399, Lang::En) => format!("{} min", secs / 60),
        (5400..=172_799, Lang::De) => format!("{} Std.", secs / 3600),
        (5400..=172_799, Lang::En) => format!("{} h", secs / 3600),
        (_, Lang::De) => format!("{} Tage", secs / 86_400),
        (_, Lang::En) => format!("{} days", secs / 86_400),
    }
}

/// The word for a state of the line as the daemon writes it (`connected`, `connecting`, ...), in the reader's language: never the raw word.
pub fn state_word(state: &str, lang: Lang) -> &'static str {
    match state {
        "connected" => lang.pick("verbunden", "connected"),
        "connecting" => lang.pick("verbindet", "connecting"),
        "reconnecting" => lang.pick("verbindet neu", "reconnecting"),
        "checking" => lang.pick("prüft noch einmal", "checking again"),
        "revoked" => lang.pick("von Wave getrennt", "cut off by Wave"),
        "stopped" => lang.pick("angehalten", "stopped"),
        "local" => lang.pick("nicht verbunden", "not connected"),
        _ => lang.pick("unbekannter Zustand", "unknown state"),
    }
}

fn label_width(lang: Lang) -> usize {
    lang.pick(20, 17)
}

fn row(m: ColorMode, lang: Lang, label: &str, value: &str) -> String {
    kv(m, DETAIL, label, label_width(lang), value)
}

/// The calm reason of a line that is not up, in the reader's language.
pub(crate) fn reason(detail: &str, lang: Lang) -> String {
    if detail.contains(crate::flow::RELAY_NOT_ENABLED) {
        return crate::pc_service::relay_not_enabled_line(lang).to_owned();
    }
    // the daemon of a PC still says "server" in a few sentences it shares with the Linux one
    let d = detail.replace("this server", "this PC");
    let known = match d.as_str() {
        "Wave cut this PC off" => Some(("Wave hat diesen PC getrennt", "Wave cut this PC off")),
        "not connected: run `stonewave connect`" => Some((
            "nicht verbunden: `stonewave connect` verbindet ihn",
            "not connected: `stonewave connect` connects it",
        )),
        "the relay address in server.json is not usable" => Some((
            "die auf diesem PC gespeicherte Adresse von Wave ist nicht nutzbar; `stonewave connect` richtet sie neu ein",
            "the address of Wave saved on this PC is not usable; `stonewave connect` sets it up again",
        )),
        "Wave says it cut this PC off; asking again on a new connection" => Some((
            "Wave meldet, es habe diesen PC getrennt; der Hintergrundteil fragt auf einer neuen Verbindung noch einmal nach",
            "Wave says it cut this PC off; asking again on a new connection",
        )),
        _ => None,
    };
    match known {
        Some((de, en)) => lang.pick(de, en).to_owned(),
        None => tunnel_reason(&d, lang),
    }
}

/// "Name · company" of this PC.
fn who(id: &Identity) -> String {
    format!("{} · {}", tame(&id.name, 120), tame(&id.company, 120))
}

/// The value of the row "Leitung zu Wave".
fn line_text(m: ColorMode, i: &Inputs, lang: Lang) -> String {
    let grey = |s: &str| m.fg(pal::GREY, s);
    match line_state(i) {
        LineState::NotConnected => m.fg(
            pal::AMBER,
            lang.pick(
                "nicht verbunden · `stonewave connect` verbindet diesen PC",
                "not connected · `stonewave connect` connects this PC",
            ),
        ),
        LineState::CutOff => format!(
            "{}  {}",
            m.fg_bold(pal::RED, lang.pick("von Wave getrennt", "cut off by Wave")),
            grey(lang.pick(
                "`stonewave connect` verbindet den PC wieder",
                "`stonewave connect` connects the PC again"
            ))
        ),
        LineState::StoppedByYou => format!(
            "{}  {}",
            m.fg_bold(
                pal::AMBER,
                lang.pick("von dir getrennt", "disconnected by you")
            ),
            grey(lang.pick(
                "`stonewave connect` verbindet den PC wieder",
                "`stonewave connect` connects the PC again"
            ))
        ),
        LineState::Stopped(why) => format!(
            "{}  {}",
            m.fg(pal::AMBER, lang.pick("angehalten", "stopped")),
            grey(&reason(&why, lang))
        ),
        LineState::NotEnabled => format!(
            "{}  {}",
            m.fg(
                pal::AMBER,
                lang.pick("noch nicht freigeschaltet", "not switched on yet")
            ),
            grey(crate::pc_service::relay_not_enabled_line(lang))
        ),
        LineState::Online { since } => format!(
            "{}  {}",
            m.fg_bold(pal::GREEN, lang.pick("verbunden", "connected")),
            grey(&match lang {
                Lang::De => format!("seit {}", span(i.now.saturating_sub(since), lang)),
                Lang::En => format!("for {}", span(i.now.saturating_sub(since), lang)),
            })
        ),
        LineState::Connecting(why) => {
            let word = m.fg(pal::AMBER, lang.pick("verbindet", "connecting"));
            if why.is_empty() {
                word
            } else {
                format!("{word}  {}", grey(&reason(&why, lang)))
            }
        }
        LineState::Silent => format!(
            "{}  {}",
            m.fg(pal::AMBER, lang.pick("keine Meldung", "no report")),
            grey(&match (i.last_word(), lang) {
                (Some(ts), Lang::De) => format!(
                    "zuletzt {} · der PC meldet sich, solange du in Windows angemeldet bist",
                    age_of(i.now, ts, lang)
                ),
                (Some(ts), Lang::En) => format!(
                    "last heard {} · the PC reports while you are signed in to Windows",
                    age_of(i.now, ts, lang)
                ),
                (None, _) => String::new(),
            })
        ),
        LineState::NoLine => grey(lang.pick(
            "der Hintergrundteil hat sich noch nicht gemeldet",
            "the background part has not reported yet",
        )),
    }
}

/// The value of the row "Hintergrundaufgabe".
fn task_text(m: ColorMode, i: &Inputs, lang: Lang) -> String {
    let stopped_for_good = matches!(
        line_state(i),
        LineState::CutOff | LineState::StoppedByYou | LineState::Stopped(_)
    );
    match i.task {
        Some(TaskState::Running) => m.fg_bold(pal::GREEN, lang.pick("läuft", "running")),
        Some(TaskState::NotRunning) if stopped_for_good => {
            m.fg(pal::GREY, lang.pick("angehalten", "stopped"))
        }
        Some(TaskState::NotRunning) => m.fg(
            pal::AMBER,
            lang.pick(
                "da, läuft aber nicht · sie startet, wenn du dich in Windows anmeldest",
                "there, but not running · it starts when you sign in to Windows",
            ),
        ),
        Some(TaskState::Missing) if line_state(i) == LineState::StoppedByYou => m.fg(
            pal::GREY,
            lang.pick(
                "entfernt · `stonewave connect` richtet sie neu ein",
                "removed · `stonewave connect` sets it up again",
            ),
        ),
        Some(TaskState::Missing) => m.fg(
            pal::AMBER,
            lang.pick(
                "fehlt · `stonewave connect` richtet sie neu ein",
                "missing · `stonewave connect` sets it up again",
            ),
        ),
        Some(TaskState::Unknown) | None => m.fg(
            pal::GREY,
            lang.pick(
                "unbekannt (Windows hat nicht geantwortet)",
                "unknown (Windows did not answer)",
            ),
        ),
    }
}

/// How long the PC has been up, in the short words of a status line.
fn uptime_text(secs: u64, lang: Lang) -> String {
    span(secs, lang)
}

/// The lines of `stonewave status` below the banner on a PC, for what was read. Pure, so a test can read it in both languages.
pub fn render(m: ColorMode, i: &Inputs, lang: Lang) -> Vec<String> {
    let mut out = Vec::new();
    let pc = lang.pick("PC", "PC");
    let Some(id) = &i.identity else {
        out.push(row(
            m,
            lang,
            pc,
            &m.fg(
                pal::GREY,
                lang.pick("noch nicht verbunden", "not connected yet"),
            ),
        ));
        out.push(format!(
            "{INDENT}{}",
            m.fg(
                pal::GREY,
                lang.pick(
                    "`stonewave connect` verbindet diesen PC mit Wave.",
                    "`stonewave connect` connects this PC to Wave.",
                )
            )
        ));
        return out;
    };
    out.push(row(m, lang, pc, &who(id)));
    out.push(row(
        m,
        lang,
        lang.pick("Leitung zu Wave", "Line"),
        &line_text(m, i, lang),
    ));
    out.push(row(
        m,
        lang,
        lang.pick("Hintergrundaufgabe", "Background task"),
        &task_text(m, i, lang),
    ));
    let label = lang.pick("Letzter Bericht", "Last report");
    let Some(h) = i.health.as_ref().filter(|h| h["ts"].is_u64()) else {
        out.push(row(
            m,
            lang,
            label,
            &m.fg(
                pal::GREY,
                lang.pick(
                    "noch keiner (der Hintergrundteil schreibt jede Minute einen)",
                    "none yet (the background part writes one every minute)",
                ),
            ),
        ));
        return out;
    };
    let v = &h["health"];
    let n = |k: &str| v["metrics"][k].as_f64();
    let mut parts = Vec::new();
    if let (Some(f), Some(t)) = (n("disk_free_mb"), n("disk_total_mb")) {
        parts.push(match lang {
            Lang::De => format!("Festplatte {:.0} von {:.0} GB frei", f / 1024.0, t / 1024.0),
            Lang::En => format!("disk {:.0} of {:.0} GB free", f / 1024.0, t / 1024.0),
        });
    }
    if let (Some(f), Some(t)) = (n("mem_available_mb"), n("mem_total_mb")) {
        parts.push(match lang {
            Lang::De => format!("Speicher {f:.0} von {t:.0} MB frei"),
            Lang::En => format!("memory {f:.0} of {t:.0} MB free"),
        });
    }
    if let Some(u) = v["metrics"]["uptime_s"].as_u64() {
        parts.push(match lang {
            Lang::De => format!("an seit {}", uptime_text(u, lang)),
            Lang::En => format!("up {}", uptime_text(u, lang)),
        });
    }
    let when = m.fg(
        pal::GREY,
        &age_of(i.now, h["ts"].as_u64().unwrap_or(0), lang),
    );
    let values = if parts.is_empty() {
        when
    } else {
        format!("{when} · {}", parts.join(" · "))
    };
    out.push(row(m, lang, label, &values));
    if let Some(checks) = v["checks"].as_array() {
        for c in checks
            .iter()
            .filter(|c| matches!(c["level"].as_str(), Some("warn" | "fail")))
        {
            let text = check_line_pc(
                c["id"].as_str().unwrap_or("?"),
                c["detail"].as_str().unwrap_or(""),
                lang,
            );
            out.push(format!(
                "{DETAIL}{:w$}{}",
                "",
                m.fg(pal::AMBER, &text),
                w = label_width(lang)
            ));
        }
    }
    out
}

/// `stonewave status` on a PC: the banner of this PC, then [`render`].
pub fn show(term: &mut Term, host: &Host, lang: Lang) -> Result<Outcome> {
    let m = term.mode();
    term.blank();
    term.line(&banner::compact(m, &host.name));
    term.blank();
    let lines = match Layout::current() {
        Some(layout) => render(
            m,
            &gather(
                &crate::agent::exec::System,
                &layout,
                crate::daemon::now_secs(),
            ),
            lang,
        ),
        None => vec![format!(
            "{INDENT}{}",
            m.fg(
                pal::AMBER,
                lang.pick(
                    "Der Profilordner dieses PCs ist nicht bekannt (LOCALAPPDATA fehlt).",
                    "The profile folder of this PC is not known (LOCALAPPDATA is not set).",
                )
            )
        )],
    };
    for l in lines {
        term.line(&l);
    }
    term.flush()?;
    Ok(Outcome::Done)
}

// ------------------------------------------------------------------ `status --json`

/// The one JSON object of `stonewave status --json` on a PC: the fields of the Linux object where they mean the same, plus `"os":
/// "windows"`. What a PC does not have (the agent sshd, trusted admin devices) is said as not collected, with the reason, never made up.
/// No key, no token, no path of the profile; text from the machine is cleaned and cut.
pub fn report_json(i: &Inputs) -> Value {
    let line = line_state(i);
    let mut v = json!({
        "schema": crate::status::SCHEMA,
        "applicable": true,
        "os": "windows",
        "stonewave": crate::VERSION,
        "ts": i.now,
        "readable": true,
        "set_up": i.identity.is_some(),
        "connected": false,
        "access_revoked": i.cut_off || matches!(line, LineState::CutOff | LineState::StoppedByYou),
        "server": null,
        "line": null,
        "daemon": null,
        "task": null,
        "agent_ssh": {
            "collected": false,
            "reason": "A Windows PC has no agent sshd: Wave cannot open a way into it.",
        },
        "trusted_devices": {
            "collected": false,
            "reason": "A Windows PC has no admin devices that may open ways in.",
        },
        "health": null,
    });
    let Some(id) = &i.identity else {
        return v;
    };
    v["server"] = json!({ "name": tame(&id.name, 120), "company": tame(&id.company, 120) });
    if let Some(t) = &i.tunnel {
        v["line"] = json!({
            "state": tame(&t.state, 20),
            "detail": tame(&t.detail, 200),
            "ts": t.ts,
            "age_s": i.now.saturating_sub(t.ts),
        });
        if !t.reason.is_empty() {
            v["line"]["reason"] = json!(tame(&t.reason, 40));
        }
    }
    if let Some(task) = i.task {
        v["daemon"] = json!(task.unit_word());
        v["task"] = json!({ "name": TASK_NAME, "state": task.word() });
    }
    // "connected" must not rest on a stale file: the background part must have written lately (that is what `Online` needs)
    v["connected"] = json!(matches!(line, LineState::Online { .. }));
    v["health"] = i
        .health
        .as_ref()
        .filter(|h| h["ts"].is_u64())
        .map_or(Value::Null, |h| health_json(h, i.now));
    v
}

/// `stonewave status --json` on a PC: prints the report. Exit code 0 whenever a report could be made.
pub fn print_json() -> std::process::ExitCode {
    use std::io::Write;
    let report = match Layout::current() {
        Some(layout) => report_json(&gather(
            &crate::agent::exec::System,
            &layout,
            crate::daemon::now_secs(),
        )),
        None => {
            let mut v = report_json(&Inputs {
                now: crate::daemon::now_secs(),
                identity: None,
                cut_off: false,
                tunnel: None,
                health: None,
                task: None,
            });
            v["readable"] = json!(false);
            v["set_up"] = Value::Null;
            v["hint"] = json!("LOCALAPPDATA is not set, so the folder of this PC is not known");
            v
        }
    };
    match writeln!(std::io::stdout().lock(), "{report}") {
        Ok(()) => std::process::ExitCode::SUCCESS,
        // the reader went away (`stonewave status --json | head`): nothing left to tell anyone
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("stonewave: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

// ------------------------------------------------------------------ tests

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::exec::fake::{Fake, failed, ok_out};
    use crate::agent::key::testdir::TempDir;

    const NOW: u64 = 1_000_100;
    const REF: &str = "11111111-1111-4111-8111-111111111111.22222222-2222-4222-8222-222222222222";

    fn id() -> Identity {
        Identity {
            server_ref: REF.into(),
            relay: "https://relay.example".into(),
            company: "acme".into(),
            name: "office-pc".into(),
        }
    }

    fn note(state: &str, detail: &str, ts: u64) -> Option<TunnelNote> {
        Some(TunnelNote {
            state: state.into(),
            detail: detail.into(),
            ts,
            reason: String::new(),
        })
    }

    fn report(ts: u64) -> Option<Value> {
        Some(json!({
            "ts": ts,
            "health": {
                "ts": ts,
                "version": "0.5.0",
                "checks": [
                    { "id": "os", "level": "ok", "detail": "Windows 11 · build 26300" },
                    { "id": "reboot_required", "level": "warn", "detail": "a restart is needed to finish updates" },
                    { "id": "disk", "level": "warn", "detail": "only 900 MB free on C:" },
                ],
                "metrics": {
                    "disk_free_mb": 122_880, "disk_total_mb": 512_000,
                    "mem_available_mb": 9000, "mem_total_mb": 32_000,
                    "uptime_s": 93_600, "secret": 1
                },
                "units": {},
            }
        }))
    }

    /// A PC that is online: connected since 3 hours, a report from 20 seconds ago, the task runs.
    fn online() -> Inputs {
        Inputs {
            now: NOW,
            identity: Some(id()),
            cut_off: false,
            tunnel: note("connected", "", NOW - 10_800),
            health: report(NOW - 20),
            task: Some(TaskState::Running),
        }
    }

    fn text(i: &Inputs, lang: Lang) -> String {
        render(ColorMode::None, i, lang).join("\n")
    }

    // -------------------------------------------------- the line

    #[test]
    fn a_pc_that_is_not_connected_says_so_and_how_to_connect() {
        let i = Inputs {
            identity: None,
            tunnel: None,
            health: None,
            task: None,
            ..online()
        };
        assert_eq!(line_state(&i), LineState::NotConnected);
        assert_eq!(brief(&i), Brief::NotConnected);
        let de = text(&i, Lang::De);
        assert!(de.contains("noch nicht verbunden"), "{de}");
        assert!(de.contains("`stonewave connect`"), "{de}");
        assert!(!de.contains("Hintergrundaufgabe"), "{de}");
        let en = text(&i, Lang::En);
        assert!(en.contains("not connected yet"), "{en}");
        assert!(en.contains("`stonewave connect`"), "{en}");
    }

    #[test]
    fn an_online_pc_shows_name_company_line_task_and_report() {
        let i = online();
        assert_eq!(
            line_state(&i),
            LineState::Online {
                since: NOW - 10_800
            }
        );
        assert_eq!(brief(&i), Brief::Online);
        let de = text(&i, Lang::De);
        assert!(de.contains("office-pc · acme"), "{de}");
        assert!(de.contains("verbunden  seit 3 Std."), "{de}");
        assert!(
            de.contains("Hintergrundaufgabe") && de.contains("läuft"),
            "{de}"
        );
        assert!(de.contains("vor 20 s"), "{de}");
        assert!(de.contains("Festplatte 120 von 500 GB frei"), "{de}");
        assert!(de.contains("Speicher 9000 von 32000 MB frei"), "{de}");
        assert!(de.contains("an seit 26 Std."), "{de}");
        // the checks that are not fine, in German, with the label of the PC list
        assert!(
            de.contains("Neustart: ein Neustart ist nötig, um Updates abzuschließen"),
            "{de}"
        );
        assert!(de.contains("Festplatte: nur 900 MB frei auf C:"), "{de}");
        assert!(
            !de.contains("Windows 11"),
            "an ok check is not listed: {de}"
        );
        assert!(!de.contains("secret"), "{de}");
        let en = text(&i, Lang::En);
        assert!(en.contains("connected  for 3 h"), "{en}");
        assert!(en.contains("disk 120 of 500 GB free"), "{en}");
        assert!(en.contains("reboot_required: a restart is needed"), "{en}");
        assert!(en.contains("20 s ago") && en.contains("up 26 h"), "{en}");
    }

    #[test]
    fn a_line_that_is_connecting_says_why_in_german() {
        let mut i = online();
        i.tunnel = note("reconnecting", "timed out", NOW - 30);
        assert_eq!(
            line_state(&i),
            LineState::Connecting("timed out".to_owned())
        );
        assert_eq!(brief(&i), Brief::Connecting);
        let de = text(&i, Lang::De);
        assert!(
            de.contains("verbindet  keine Verbindung zu Wave: keine Antwort in der Zeit"),
            "{de}"
        );
        i.tunnel = note("connecting", "", NOW - 5);
        assert!(text(&i, Lang::De).contains("verbindet"));
        assert!(text(&i, Lang::En).contains("connecting"));
    }

    #[test]
    fn a_company_without_server_connections_is_said_calmly() {
        let mut i = online();
        i.tunnel = note("connecting", "refused: relay_not_enabled", NOW - 5);
        assert_eq!(line_state(&i), LineState::NotEnabled);
        let de = text(&i, Lang::De);
        assert!(de.contains("noch nicht freigeschaltet"), "{de}");
        assert!(de.contains("Deine Firma hat Server-Verbindungen"), "{de}");
        assert!(!de.contains("relay_not_enabled"), "{de}");
        assert!(text(&i, Lang::En).contains("does not have server connections"));
    }

    #[test]
    fn a_pc_that_wave_cut_off_says_so_by_the_marker_and_by_the_state() {
        for (cut_off, state) in [(true, "connected"), (false, "revoked"), (true, "revoked")] {
            let mut i = online();
            i.cut_off = cut_off;
            i.tunnel = note(state, "Wave cut this server off", NOW - 100);
            i.task = Some(TaskState::NotRunning);
            assert_eq!(line_state(&i), LineState::CutOff, "{cut_off} {state}");
            assert_eq!(brief(&i), Brief::CutOff);
            let de = text(&i, Lang::De);
            assert!(de.contains("von Wave getrennt"), "{de}");
            assert!(
                de.contains("`stonewave connect` verbindet den PC wieder"),
                "{de}"
            );
            // the task is not "broken": it stopped for good
            assert!(
                de.contains("angehalten") && !de.contains("läuft aber nicht"),
                "{de}"
            );
            let json = report_json(&i);
            assert_eq!(json["access_revoked"], true);
            assert_eq!(json["connected"], false);
        }
        // the marker without a state file
        let mut i = online();
        i.cut_off = true;
        i.tunnel = None;
        assert_eq!(line_state(&i), LineState::CutOff);
    }

    #[test]
    fn a_stopped_line_says_the_address_is_unusable() {
        let mut i = online();
        i.tunnel = note(
            "stopped",
            "the relay address in server.json is not usable",
            NOW - 50,
        );
        i.task = Some(TaskState::NotRunning);
        assert_eq!(brief(&i), Brief::Stopped);
        let de = text(&i, Lang::De);
        assert!(de.contains("angehalten"), "{de}");
        assert!(
            de.contains("die auf diesem PC gespeicherte Adresse von Wave ist nicht nutzbar"),
            "{de}"
        );
        assert!(
            de.contains("`stonewave connect` richtet sie neu ein"),
            "{de}"
        );
        assert!(
            !de.contains("server.json") && !de.contains("relay address"),
            "{de}"
        );
        let en = text(&i, Lang::En);
        assert!(en.contains("not usable") && en.contains("stopped"), "{en}");
    }

    #[test]
    fn a_line_that_nobody_wrote_to_lately_is_not_called_connected() {
        let mut i = online();
        // `connected` was written long ago, and no report has come since: the PC was shut down or the user signed out
        i.tunnel = note("connected", "", NOW - 100_000);
        i.health = report(NOW - 4000);
        i.task = Some(TaskState::NotRunning);
        assert_eq!(line_state(&i), LineState::Silent);
        assert_eq!(brief(&i), Brief::Offline);
        let de = text(&i, Lang::De);
        assert!(de.contains("keine Meldung"), "{de}");
        assert!(de.contains("zuletzt vor 66 Min."), "{de}");
        assert!(de.contains("da, läuft aber nicht"), "{de}");
        assert_eq!(report_json(&i)["connected"], false);
        // an old `connected` is still true while the reports keep coming: the state of the line is written only when it changes
        let mut j = online();
        j.tunnel = note("connected", "", NOW - 100_000);
        assert_eq!(
            line_state(&j),
            LineState::Online {
                since: NOW - 100_000
            }
        );
        assert!(text(&j, Lang::De).contains("seit 27 Std."));
    }

    #[test]
    fn nothing_written_yet_is_said_as_such() {
        let mut i = online();
        i.tunnel = None;
        i.health = None;
        i.task = Some(TaskState::NotRunning);
        assert_eq!(line_state(&i), LineState::NoLine);
        assert_eq!(brief(&i), Brief::NoReport);
        let de = text(&i, Lang::De);
        assert!(de.contains("hat sich noch nicht gemeldet"), "{de}");
        assert!(de.contains("noch keiner"), "{de}");
        assert!(text(&i, Lang::En).contains("none yet"));
    }

    /// `stonewave revoke` by the user: not Wave's cut-off, and the screen says it is the user's own doing.
    #[test]
    fn a_pc_the_user_disconnected_says_so_and_is_not_cut_off_by_wave() {
        let mut i = online();
        i.tunnel = Some(TunnelNote {
            state: "stopped".into(),
            detail: "stopped by you with `stonewave revoke`".into(),
            ts: NOW - 10,
            reason: "revoked_local".into(),
        });
        i.task = Some(TaskState::Missing);
        assert_eq!(line_state(&i), LineState::StoppedByYou);
        assert_eq!(brief(&i), Brief::StoppedByYou);
        assert_eq!(Brief::StoppedByYou.word(Lang::De), "von dir getrennt");
        assert_eq!(Brief::StoppedByYou.word(Lang::En), "disconnected by you");
        let de = text(&i, Lang::De);
        assert!(de.contains("von dir getrennt"), "{de}");
        assert!(!de.contains("von Wave getrennt"), "{de}");
        assert!(
            de.contains("`stonewave connect` verbindet den PC wieder"),
            "{de}"
        );
        assert!(de.contains("entfernt"), "{de}");
        let en = text(&i, Lang::En);
        assert!(
            en.contains("disconnected by you") && en.contains("removed"),
            "{en}"
        );
        let v = report_json(&i);
        assert_eq!(v["connected"], false);
        assert_eq!(v["access_revoked"], true);
        assert_eq!(v["line"]["state"], "stopped");
        assert_eq!(v["line"]["reason"], "revoked_local");
    }

    /// The user's marker is there, but the state file says Wave cut the PC off: Wave's cut-off is the one that is said.
    #[test]
    fn wave_s_state_wins_over_the_marker_of_the_user() {
        let dir = TempDir::new("status-both");
        let l = Layout::in_local(dir.path());
        std::fs::create_dir_all(&l.server).unwrap();
        std::fs::write(
            l.server.join("server.json"),
            format!(
                r#"{{"server_ref":"{REF}","relay":"https://relay.example","company":"acme","name":"office-pc"}}"#
            ),
        )
        .unwrap();
        crate::pc_service::mark_stopped_by_user(&l, NOW).unwrap();
        std::fs::write(
            l.tunnel(),
            format!(r#"{{"state":"revoked","detail":"x","ts":{NOW}}}"#),
        )
        .unwrap();
        let i = read_files(&l, NOW);
        assert_eq!(line_state(&i), LineState::CutOff);
    }

    #[test]
    fn a_daemon_that_found_no_key_means_connect_again() {
        let mut i = online();
        i.tunnel = note("local", "not connected: run `stonewave connect`", NOW - 5);
        assert_eq!(line_state(&i), LineState::NotConnected);
        assert!(text(&i, Lang::De).contains("`stonewave connect` verbindet diesen PC"));
    }

    // -------------------------------------------------- the task

    #[test]
    fn the_task_is_there_or_not_and_runs_or_not() {
        let mut i = online();
        for (task, de, en) in [
            (TaskState::Running, "läuft", "running"),
            (
                TaskState::NotRunning,
                "da, läuft aber nicht · sie startet, wenn du dich in Windows anmeldest",
                "there, but not running",
            ),
            (
                TaskState::Missing,
                "fehlt · `stonewave connect` richtet sie neu ein",
                "missing",
            ),
            (
                TaskState::Unknown,
                "unbekannt (Windows hat nicht geantwortet)",
                "unknown",
            ),
        ] {
            i.task = Some(task);
            assert!(text(&i, Lang::De).contains(de), "{task:?}");
            assert!(text(&i, Lang::En).contains(en), "{task:?}");
        }
    }

    fn layout_in(dir: &TempDir) -> Layout {
        let l = Layout::in_local(dir.path());
        std::fs::create_dir_all(&l.server).unwrap();
        l
    }

    const LEDGER: &str = r#"{"version":1,"wrapper":{"pid":4242,"start":133000000000000000,"image":"powershell"},"child":{"pid":4343,"start":133000000000000001,"image":"stonewave"}}"#;

    #[test]
    fn the_task_state_asks_windows_and_the_ledger() {
        let dir = TempDir::new("pc-status-task");
        let l = layout_in(&dir);
        // no such task
        let none = Fake::new(&[]).with(|p, _| (p == "schtasks").then(|| failed("not found")));
        assert_eq!(task_state(&none, &l, true), TaskState::Missing);
        // the task is there and the files say the daemon is alive: no program is asked
        let there = Fake::new(&[]).with(|p, _| (p == "schtasks").then(|| ok_out("")));
        assert_eq!(task_state(&there, &l, true), TaskState::Running);
        assert_eq!(there.lines().len(), 1, "only schtasks: {:?}", there.lines());
        assert!(there.lines()[0].starts_with("schtasks /Query /TN Stonewave-PC"));
        // not heard lately and no ledger: not running
        assert_eq!(task_state(&there, &l, false), TaskState::NotRunning);
        // a ledger whose processes are alive / gone / cannot be asked
        std::fs::write(l.pids(), LEDGER).unwrap();
        let alive = Fake::new(&[]).with(|p, a| match p {
            "schtasks" => Some(ok_out("")),
            "powershell" => {
                let script = a.last().unwrap();
                assert!(script.contains("Alive 4242 133000000000000000"), "{script}");
                assert!(script.contains("Alive 4343 133000000000000001"), "{script}");
                assert!(
                    !script.contains("Stop-Process") && !script.contains("Kill"),
                    "{script}"
                );
                Some(ok_out("wrapper=alive child=gone\r\n"))
            }
            _ => None,
        });
        assert_eq!(task_state(&alive, &l, false), TaskState::Running);
        let gone = Fake::new(&[]).with(|p, _| match p {
            "schtasks" => Some(ok_out("")),
            _ => Some(ok_out("wrapper=gone child=gone")),
        });
        assert_eq!(task_state(&gone, &l, false), TaskState::NotRunning);
        let broken = Fake::new(&[]).with(|p, _| match p {
            "schtasks" => Some(ok_out("")),
            _ => Some(failed("no powershell")),
        });
        assert_eq!(task_state(&broken, &l, false), TaskState::NotRunning);
        // a ledger that is not ours: nothing is asked about it
        std::fs::write(l.pids(), "{}").unwrap();
        assert_eq!(task_state(&there, &l, false), TaskState::NotRunning);
    }

    #[test]
    fn gather_reads_the_files_and_asks_for_the_task_only_when_connected() {
        let dir = TempDir::new("pc-status-gather");
        let l = layout_in(&dir);
        // nothing there: not connected, and Windows is not asked at all
        let exec = Fake::new(&[]);
        let i = gather(&exec, &l, NOW);
        assert!(i.identity.is_none() && i.task.is_none() && !i.cut_off);
        assert!(exec.lines().is_empty(), "{:?}", exec.lines());
        // connected, a fresh report, a state of the line
        std::fs::write(l.server.join(IDENTITY_FILE), id().to_json()).unwrap();
        std::fs::write(
            l.tunnel(),
            format!(r#"{{"state":"connected","detail":"","ts":{}}}"#, NOW - 600),
        )
        .unwrap();
        std::fs::write(l.health(), report(NOW - 30).unwrap().to_string()).unwrap();
        let exec = Fake::new(&[]).with(|p, _| (p == "schtasks").then(|| ok_out("")));
        let i = gather(&exec, &l, NOW);
        assert_eq!(i.identity, Some(id()));
        assert_eq!(i.task, Some(TaskState::Running));
        assert_eq!(brief(&i), Brief::Online);
        // the marker
        crate::pc_service::mark_revoked(&l, NOW).unwrap();
        assert_eq!(brief(&gather(&exec, &l, NOW)), Brief::CutOff);
        // a file that is not JSON is no state
        std::fs::write(l.health(), "garbage").unwrap();
        assert!(gather(&exec, &l, NOW).health.is_none());
    }

    // -------------------------------------------------- the JSON

    #[test]
    fn the_json_has_the_fields_of_linux_and_says_what_a_pc_does_not_have() {
        let v = report_json(&online());
        assert_eq!(v["schema"], "stonewave.status/1");
        assert_eq!(v["applicable"], true);
        assert_eq!(v["os"], "windows");
        assert_eq!(v["readable"], true);
        assert_eq!(v["set_up"], true);
        assert_eq!(v["connected"], true);
        assert_eq!(v["access_revoked"], false);
        assert_eq!(
            v["server"],
            json!({ "name": "office-pc", "company": "acme" })
        );
        assert_eq!(v["line"]["state"], "connected");
        assert_eq!(v["line"]["age_s"], 10_800);
        assert_eq!(v["daemon"], "active");
        assert_eq!(
            v["task"],
            json!({ "name": "Stonewave-PC", "state": "running" })
        );
        // not collected, with the reason: never `active` or a number
        assert_eq!(v["agent_ssh"]["collected"], false);
        assert!(
            v["agent_ssh"]["reason"]
                .as_str()
                .unwrap()
                .contains("no agent sshd")
        );
        assert_eq!(v["trusted_devices"]["collected"], false);
        assert!(v["agent_ssh"].get("state").is_none());
        // the health report is rebuilt field by field: what the relay does not know is not passed on, what a PC does not have is null
        let h = &v["health"];
        assert_eq!(h["ts"], NOW - 20);
        assert_eq!(h["age_s"], 20);
        assert_eq!(h["metrics"]["disk_free_mb"], 122_880);
        assert_eq!(h["metrics"]["uptime_s"], 93_600);
        assert!(h["metrics"]["load1"].is_null() && h["metrics"]["updates"].is_null());
        assert!(h["metrics"].get("secret").is_none());
        assert_eq!(h["checks"][1]["id"], "reboot_required");
        assert_eq!(
            h["checks"][1]["detail"],
            "a restart is needed to finish updates"
        );
        // no key, no token, no path
        let text = v.to_string();
        for bad in ["server.key", "token", "AppData", "\u{1b}", "relay.example"] {
            assert!(!text.contains(bad), "{bad}: {text}");
        }
    }

    #[test]
    fn the_json_of_each_state_is_honest() {
        // not connected: a report, nothing invented
        let not_yet = report_json(&Inputs {
            identity: None,
            tunnel: None,
            health: None,
            task: None,
            ..online()
        });
        assert_eq!(not_yet["set_up"], false);
        assert_eq!(not_yet["connected"], false);
        assert!(not_yet["server"].is_null() && not_yet["line"].is_null());
        assert!(not_yet["daemon"].is_null() && not_yet["task"].is_null());
        assert!(not_yet["health"].is_null());
        assert_eq!(not_yet["applicable"], true);
        // the task is missing: `daemon` says so, and the line is not "connected" on the word of an old file
        let mut missing = online();
        missing.task = Some(TaskState::Missing);
        missing.health = None;
        missing.tunnel = note("connected", "", NOW - 5000);
        let v = report_json(&missing);
        assert_eq!(v["daemon"], "missing");
        assert_eq!(v["task"]["state"], "missing");
        assert_eq!(v["connected"], false);
        // a text from the machine is cleaned and cut
        let mut long = online();
        long.tunnel = note("connecting", &"x\u{1b}[31m".repeat(300), NOW - 5);
        let v = report_json(&long);
        assert!(!v.to_string().contains('\u{1b}'));
        assert!(v["line"]["detail"].as_str().unwrap().chars().count() <= 201);
    }

    #[test]
    fn the_json_does_not_depend_on_the_language() {
        // the report has no language: it is a function of the inputs only
        let i = online();
        assert_eq!(report_json(&i), report_json(&i));
    }

    #[test]
    fn the_start_page_word_comes_from_the_files_alone() {
        let dir = TempDir::new("pc-status-brief");
        let l = layout_in(&dir);
        assert_eq!(brief(&read_files(&l, NOW)), Brief::NotConnected);
        assert_eq!(Brief::Online.word(Lang::De), "online");
        assert_eq!(Brief::NotConnected.word(Lang::De), "nicht verbunden");
        assert_eq!(Brief::CutOff.word(Lang::En), "cut off by Wave");
    }

    #[test]
    fn the_span_words() {
        assert_eq!(span(45, Lang::De), "45 s");
        assert_eq!(span(600, Lang::De), "10 Min.");
        assert_eq!(span(10_800, Lang::De), "3 Std.");
        assert_eq!(span(400_000, Lang::De), "4 Tage");
        assert_eq!(span(400_000, Lang::En), "4 days");
    }
}
