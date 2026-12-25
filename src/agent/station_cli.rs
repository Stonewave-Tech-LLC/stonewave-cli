//! `stonewave agent station ...`: the station that wakes a coding agent by continuing its session.
//!
//! ```text
//! stonewave agent station run [--agent <name>] [--workdir <folder>] [--rooms "A,B"] [--key-env NAME] [--wave <url>] [--dry-run] [--once]
//! stonewave agent station pause | resume | status [--agent <name>]
//! ```

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use super::dirs::Dirs;
use super::exec::{Exec, System};
use super::key::scrub;
use super::reach::{self, Said};
use super::spawn::{RealSpawn, Spawn};
use super::station_run::{self, Config, Deps, KeySource, Report, Station};
use crate::connect::{Account, Curl, Http};
use crate::lang::Lang;

/// The help of `stonewave agent station`, in the language of the text for people (German unless `--lang en`).
pub fn help(lang: Lang) -> &'static str {
    lang.pick(HELP_DE, HELP_EN)
}

/// The help in German, the language of the program unless `--lang en` is given. Same commands, options and order as [`HELP_EN`].
const HELP_DE: &str = "\
Aufruf: stonewave agent station <Befehl> [Optionen]

Die Station hält für einen Agenten pro Raum eine lange Sitzung und führt sie weiter, wenn jemand aus der Firma den Agenten in Wave erwähnt.
Sie startet Claude Code ohne Befehlswerkzeuge und mit einem MCP-Server (Wave), im eigenen Arbeitsordner des Agenten, mit Grenzen für jeden Weckruf.

Befehle:
  run        Den Posteingang von Wave beobachten und den Agenten wecken (bleibt laufen; Strg-C beendet es)
  pause      Keine neuen Weckrufe mehr starten (die Station läuft weiter); `resume` beendet die Pause
  resume     Eine Pause beenden
  status     Die Sitzungen, die Weckrufe des letzten Tages und ob pausiert ist zeigen

Optionen für run:
  --agent <Name>          Der Agent: sein Kurzname oder der Name, den Wave zeigt (Standard: der einzige, der hier verbunden ist)
  --wave <url>            Adresse der Wave-API (oder STONEWAVE_WAVE_URL); bei einem verbundenen Agenten nur die gemerkte
  --key-env <NAME>        Den Schlüssel des Agenten aus dieser Umgebungsvariable nehmen (zum Beispiel aus dem Befehl eines Geheimnis-Speichers), nie aus einer Datei
  --workdir <Ordner>      Der eigene Ordner des Agenten, der einzige Ort, an dem er lesen und schreiben darf (Standard ~/wave-agents/<Agent>)
  --rooms \"A,B\"           Nur diese Räume bedienen (freiwillig; ohne die Option: jeder Raum, in dem der Agent schreiben darf, auch später
                          dazugekommene). Namen, Kurznamen oder Ids; Groß/klein, Leerzeichen und Bindestriche zählen nicht
  --poll-secs <n>         Sekunden zwischen zwei Blicken in den Posteingang (Standard 15)
  --timeout-min <n>       Minuten, die ein Weckruf höchstens dauern darf (Standard 20)
  --max-turns <n>         Züge, die ein Weckruf höchstens machen darf (Standard 40)
  --max-budget-usd <x>    Kostengrenze eines Weckrufs in Dollar, eine Schätzung von Claude Code; `none` für keine Grenze (Standard 2)
  --per-hour <n>          Höchstens so viele Weckrufe pro Stunde (Standard 10)
  --per-day <n>           Höchstens so viele Weckrufe pro Tag (Standard 50)
  --session-max-wakes <n> Die Sitzung eines Raums nach so vielen Weckrufen mit einer Übergabenotiz beenden (Standard 200)
  --claude <Pfad>         Das Programm Claude Code (Standard: `claude` auf dem PATH)
  --model <Name>          Modell für die Weckrufe (Standard: das von Claude Code)
  --dry-run               Den genauen Befehl eines Weckrufs und alles drumherum zeigen; nichts starten, niemanden fragen
  --once                  Den Posteingang einmal ansehen und aufhören

Weckrufe kommen nur von Menschen aus der Firma, nie von Agenten oder von Text fremder Herkunft.
";

const HELP_EN: &str = "\
Usage: stonewave agent station <command> [options]

The station keeps one long session per room for an agent and continues it when a person of the company mentions the agent in Wave.
It starts Claude Code with no command tools and one MCP server (Wave), in the agent's own working folder, with limits for every wake.

Commands:
  run        Watch Wave's inbox and wake the agent (stays running; Ctrl-C stops it)
  pause      Stop starting new wakes (the station keeps running); `resume` ends the pause
  resume     End a pause
  status     Show the sessions, the wakes of the last day and whether it is paused

Options for run:
  --agent <name>          The agent: its short name or the name Wave shows (default: the only one connected here)
  --wave <url>            Address of Wave's API (or STONEWAVE_WAVE_URL); for a connected agent only the recorded one
  --key-env <NAME>        Take the agent's key from this environment variable (for example from a secret-store command), never from a file
  --workdir <folder>      The agent's own folder, the only place it can read and write (default ~/wave-agents/<agent>)
  --rooms \"A,B\"           Serve only these rooms (optional; without it: every room the agent may write in, also ones it is added to
                          later). Names, short names or ids; capitals, spaces and hyphens do not matter
  --poll-secs <n>         Seconds between looks at the inbox (default 15)
  --timeout-min <n>       Minutes one wake may take (default 20)
  --max-turns <n>         Turns one wake may take (default 40)
  --max-budget-usd <x>    Cost cap of one wake in dollars, an estimate by Claude Code; `none` for no cap (default 2)
  --per-hour <n>          Wakes per hour at most (default 10)
  --per-day <n>           Wakes per day at most (default 50)
  --session-max-wakes <n> End a room's session after this many wakes, with a handover note (default 200)
  --claude <path>         Claude Code program (default: `claude` on the PATH)
  --model <name>          Model for the wakes (default: Claude Code's own)
  --dry-run               Show the exact command of a wake and everything around it; start nothing, ask nobody
  --once                  Look at the inbox once and stop

Wakes only come from people of the company, never from agents or text of outside origin.
";

#[derive(Debug, Default)]
pub struct Args {
    pub sub: String,
    pub agent: Option<String>,
    pub wave: Option<String>,
    pub key_env: Option<String>,
    pub workdir: Option<PathBuf>,
    pub rooms: Vec<String>,
    pub poll_secs: Option<u64>,
    pub timeout_min: Option<u64>,
    pub max_turns: Option<u32>,
    pub budget: Option<Option<f64>>,
    pub per_hour: Option<u32>,
    pub per_day: Option<u32>,
    pub session_max_wakes: Option<u32>,
    pub claude: Option<PathBuf>,
    pub model: Option<String>,
    pub dry_run: bool,
    pub once: bool,
    pub json: bool,
}

pub(crate) fn env_name_ok(s: &str) -> bool {
    (1..=100).contains(&s.len())
        && s.chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        && !s.starts_with(|c: char| c.is_ascii_digit())
}

/// The words after `stonewave agent station`, or what is wrong with them in words of `lang`.
#[cfg(test)]
pub fn parse(raw: &[String], lang: Lang) -> Result<Args, String> {
    let a = read(raw, lang)?;
    check(&a, lang)?;
    Ok(a)
}

/// The words and options. Whether they go together is [`check`]'s.
pub(crate) fn read(raw: &[String], lang: Lang) -> Result<Args, String> {
    let mut a = Args::default();
    let mut it = raw.iter().cloned();
    while let Some(arg) = it.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f.to_owned(), Some(v.to_owned())),
            _ => (arg.clone(), None),
        };
        let mut value = |name: &str| -> Result<String, String> {
            inline
                .clone()
                .or_else(|| it.next())
                .filter(|v| !v.is_empty())
                .ok_or_else(|| {
                    lang.pick(
                        format!("{name} braucht einen Wert"),
                        format!("{name} needs a value"),
                    )
                })
        };
        let num = |name: &str, v: String| {
            v.parse::<u64>().ok().filter(|n| *n >= 1).ok_or_else(|| {
                lang.pick(
                    format!("{name}: eine ganze Zahl ab 1"),
                    format!("{name}: a whole number of at least 1"),
                )
            })
        };
        match flag.as_str() {
            "-h" | "--help" | "help" => {
                // help carries nothing else
                return Ok(Args {
                    sub: "help".into(),
                    ..Args::default()
                });
            }
            "--agent" => {
                // the short name or the name Wave shows; which agent it is, is looked up where the agents are known
                let v = value("--agent")?;
                if v.chars().count() > 120 || v.chars().any(char::is_control) {
                    return Err(lang
                        .pick("--agent: ein Agentenname", "--agent: an agent name")
                        .into());
                }
                a.agent = Some(v);
            }
            "--wave" => a.wave = Some(value("--wave")?),
            "--key-env" => {
                let v = value("--key-env")?;
                if !env_name_ok(&v) {
                    return Err(lang
                        .pick(
                            "--key-env: der NAME einer Umgebungsvariable (Großbuchstaben, Ziffern, Unterstriche), nicht der Schlüssel",
                            "--key-env: the NAME of an environment variable (capital letters, digits, underscores), not the key",
                        )
                        .into());
                }
                a.key_env = Some(v);
            }
            "--workdir" => a.workdir = Some(PathBuf::from(value("--workdir")?)),
            "--rooms" => {
                a.rooms = value("--rooms")?
                    .split(',')
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .collect();
                if a.rooms.is_empty()
                    || a.rooms
                        .iter()
                        .any(|r| r.chars().count() > 80 || r.chars().any(char::is_control))
                {
                    return Err(lang
                        .pick(
                            "--rooms: Raumnamen, durch Kommas getrennt",
                            "--rooms: room names separated by commas",
                        )
                        .into());
                }
            }
            "--poll-secs" => {
                a.poll_secs = Some(num("--poll-secs", value("--poll-secs")?)?.clamp(5, 3600))
            }
            "--timeout-min" => {
                a.timeout_min = Some(num("--timeout-min", value("--timeout-min")?)?.min(240))
            }
            "--max-turns" => {
                a.max_turns = Some(num("--max-turns", value("--max-turns")?)?.min(500) as u32)
            }
            "--max-budget-usd" => {
                let v = value("--max-budget-usd")?;
                a.budget = Some(if v == "none" {
                    None
                } else {
                    Some(
                        v.parse::<f64>()
                            .ok()
                            .filter(|x| x.is_finite() && *x > 0.0 && *x <= 1000.0)
                            .ok_or(lang.pick(
                                "--max-budget-usd: eine Zahl über 0 (oder `none`)",
                                "--max-budget-usd: a number above 0 (or `none`)",
                            ))?,
                    )
                });
            }
            "--per-hour" => {
                a.per_hour = Some(num("--per-hour", value("--per-hour")?)?.min(10_000) as u32)
            }
            "--per-day" => {
                a.per_day = Some(num("--per-day", value("--per-day")?)?.min(100_000) as u32)
            }
            "--session-max-wakes" => {
                a.session_max_wakes = Some(
                    num("--session-max-wakes", value("--session-max-wakes")?)?.min(100_000) as u32,
                )
            }
            "--claude" => a.claude = Some(PathBuf::from(value("--claude")?)),
            "--model" => {
                let v = value("--model")?;
                if v.len() > 80
                    || !v
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "-_.:[]".contains(c))
                {
                    return Err(lang
                        .pick("--model: ein Modellname", "--model: a model name")
                        .into());
                }
                a.model = Some(v);
            }
            "--dry-run" => a.dry_run = true,
            "--once" => a.once = true,
            "--json" => a.json = true,
            s if s.starts_with('-') => {
                return Err(lang.pick(
                    format!("unbekannte Option {s}"),
                    format!("unknown option {s}"),
                ));
            }
            word if a.sub.is_empty() => {
                a.sub = match word {
                    "run" | "pause" | "resume" | "status" => word.to_owned(),
                    other => {
                        return Err(lang.pick(
                            format!("unbekannter Befehl {other}"),
                            format!("unknown command {other}"),
                        ));
                    }
                }
            }
            extra => {
                return Err(lang.pick(
                    format!("unerwartetes Argument {extra}"),
                    format!("unexpected argument {extra}"),
                ));
            }
        }
    }
    if a.sub.is_empty() {
        a.sub = "help".into();
    }
    Ok(a)
}

/// Whether the options fit the command.
pub(crate) fn check(a: &Args, lang: Lang) -> Result<(), String> {
    // there is no JSON form; it is turned down here, after the command is known
    if a.json {
        return Err(lang.pick(
            "unbekannte Option --json".into(),
            "unknown option --json".into(),
        ));
    }
    if a.sub != "run"
        && (a.dry_run
            || a.once
            || a.wave.is_some()
            || a.key_env.is_some()
            || a.workdir.is_some()
            || !a.rooms.is_empty()
            || a.claude.is_some())
    {
        return Err(lang.pick(
            format!("diese Optionen gehören zu `run`, nicht zu `{}`", a.sub),
            format!("these options belong to `run`, not to `{}`", a.sub),
        ));
    }
    Ok(())
}

static STOP: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
extern "C" fn on_signal(_: i32) {
    STOP.store(true, Ordering::SeqCst);
}

#[cfg(windows)]
unsafe extern "system" {
    fn SetConsoleCtrlHandler(
        handler: Option<unsafe extern "system" fn(u32) -> i32>,
        add: i32,
    ) -> i32;
}

#[cfg(windows)]
unsafe extern "system" fn on_console_event(kind: u32) -> i32 {
    // CTRL_C_EVENT = 0 and CTRL_BREAK_EVENT = 1: handled here, so the station ends in order; closing the window keeps its normal course
    if kind > 1 {
        return 0;
    }
    STOP.store(true, Ordering::SeqCst);
    1
}

/// While the station runs, Ctrl-C and SIGTERM only ask it to stop (a wake that is going is ended too); afterwards the signals work as before,
/// so the menu can be left with Ctrl-C again.
struct Signals;

impl Signals {
    fn install() -> Signals {
        #[cfg(unix)]
        {
            // SAFETY: the handler only stores into an atomic.
            unsafe {
                libc::signal(libc::SIGINT, on_signal as extern "C" fn(i32) as usize);
                libc::signal(libc::SIGTERM, on_signal as extern "C" fn(i32) as usize);
            }
        }
        #[cfg(windows)]
        // SAFETY: the handler only stores into an atomic.
        unsafe {
            SetConsoleCtrlHandler(Some(on_console_event), 1);
        }
        Signals
    }
}

impl Drop for Signals {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            // SAFETY: restoring the default action.
            unsafe {
                libc::signal(libc::SIGINT, libc::SIG_DFL);
                libc::signal(libc::SIGTERM, libc::SIG_DFL);
            }
        }
        #[cfg(windows)]
        // SAFETY: removes the handler added in `install`.
        unsafe {
            SetConsoleCtrlHandler(Some(on_console_event), 0);
        }
    }
}

fn say(line: &str) {
    eprintln!("{}", say_line(line));
}

/// The prefix of every line the station says is the same in both languages.
fn say_line(line: &str) -> String {
    format!("station: {}", scrub(line))
}

fn short(id: &str) -> String {
    id.chars().take(8).collect()
}

fn print_report(rep: &Report, last_wait: &mut Option<String>, lang: Lang) {
    for line in report_lines(rep, last_wait, lang) {
        say(&line);
    }
}

/// What one cycle of the station tells, line by line (the notes and the reasons come from the station as it wrote them).
fn report_lines(rep: &Report, last_wait: &mut Option<String>, lang: Lang) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut say = |line: &str| lines.push(line.to_owned());
    for n in &rep.notes {
        say(n);
    }
    for (room, how) in &rep.woke {
        say(&lang.pick(
            format!("Sitzung von Raum {} geweckt ({how})", short(room)),
            format!("woke the session of room {} ({how})", short(room)),
        ));
    }
    if !rep.skipped.is_empty() && rep.waiting.is_none() {
        let mut counts: Vec<(&str, usize)> = Vec::new();
        for s in &rep.skipped {
            match counts.iter_mut().find(|(k, _)| k == s) {
                Some(c) => c.1 += 1,
                None => counts.push((s, 1)),
            }
        }
        for (why, n) in counts {
            say(&lang.pick(
                if n == 1 {
                    format!("nicht geweckt für 1 Eintrag: {why}")
                } else {
                    format!("nicht geweckt für {n} Einträge: {why}")
                },
                if n == 1 {
                    format!("did not wake for 1 item: {why}")
                } else {
                    format!("did not wake for {n} items: {why}")
                },
            ));
        }
    }
    if rep.waiting != *last_wait {
        if let Some(w) = &rep.waiting {
            say(&lang.pick(format!("wartet: {w}"), format!("waiting: {w}")));
        } else if last_wait.is_some() {
            say(lang.pick("läuft wieder", "running again"));
        }
        *last_wait = rep.waiting.clone();
    }
    lines
}

pub(crate) fn run_args(args: Args, lang: Lang) -> ExitCode {
    if args.sub == "help" {
        print!("{}", help(lang));
        return ExitCode::SUCCESS;
    }
    if super::running_as_root() {
        eprintln!(
            "stonewave agent station: {}",
            lang.pick(
                "Starte das als dein normaler Benutzer, nicht als root.",
                "run this as your normal user, not as root."
            )
        );
        return ExitCode::from(2);
    }
    let dirs = match Dirs::system() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("stonewave agent station: {e}");
            return ExitCode::from(2);
        }
    };
    match command(&args, &dirs, lang) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("stonewave agent station: {}", scrub(&e));
            ExitCode::from(2)
        }
    }
}

fn agent_of(args: &Args, dirs: &Dirs, lang: Lang) -> Result<String, String> {
    super::manage::pick_agent(dirs, args.agent.as_deref(), true, lang)
}

/// Builds the configuration from the flags, the saved state of `agent connect` and the environment.
pub fn build_config(
    args: &Args,
    dirs: &Dirs,
    env: &dyn Fn(&str) -> Option<String>,
    lang: Lang,
) -> Result<Config, String> {
    let agent = agent_of(args, dirs, lang)?;
    let saved = super::state::State::load(&dirs.state_file(&agent)).ok();
    let wave_raw = args
        .wave
        .clone()
        .or_else(|| env("STONEWAVE_WAVE_URL").filter(|v| !v.is_empty()))
        .or_else(|| {
            saved
                .as_ref()
                .map(|s| s.wave_url.clone())
                .filter(|v| !v.is_empty())
        })
        .ok_or(lang.pick(
            "keine Adresse von Wave: gib --wave <url> an (oder STONEWAVE_WAVE_URL)",
            "no address of Wave: give --wave <url> (or STONEWAVE_WAVE_URL)",
        ))?;
    let wave = Account::parse_as("Wave", &wave_raw).map_err(|e| e.to_string())?;
    let mcp_url = super::wave::mcp_address(&wave, None).map_err(|e| e.to_string())?;
    let key = match &args.key_env {
        Some(n) => KeySource::Env(n.clone()),
        None => KeySource::File(dirs.key_file(&agent)),
    };
    let workdir = args
        .workdir
        .clone()
        .unwrap_or_else(|| dirs.home.join("wave-agents").join(&agent));
    let mut cfg = Config::new(&agent, &mcp_url, key, workdir);
    cfg.rooms = args.rooms.clone();
    if let Some(n) = args.poll_secs {
        cfg.poll = Duration::from_secs(n);
    }
    if let Some(n) = args.timeout_min {
        cfg.timeout = Duration::from_secs(n * 60);
    }
    if let Some(n) = args.max_turns {
        cfg.settings.max_turns = n;
    }
    if let Some(b) = args.budget {
        cfg.settings.budget_usd = b;
    }
    if let Some(n) = args.per_hour {
        cfg.per_hour = n;
    }
    if let Some(n) = args.per_day {
        cfg.per_day = n;
    }
    if let Some(n) = args.session_max_wakes {
        cfg.session_max_wakes = n;
    }
    // a relative path would be looked up from the room folder after the station changes into it: make it a full one now
    cfg.program = args
        .claude
        .as_ref()
        .map(|p| std::fs::canonicalize(p).unwrap_or_else(|_| p.clone()));
    cfg.settings.model = args.model.clone();
    Ok(cfg)
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn command(args: &Args, dirs: &Dirs, lang: Lang) -> Result<ExitCode, String> {
    let env_get = |k: &str| std::env::var(k).ok();
    match args.sub.as_str() {
        "pause" | "resume" => {
            let agent = agent_of(args, dirs, lang)?;
            let p = station_run::paths(dirs, &agent);
            std::fs::create_dir_all(&dirs.state).map_err(|e| {
                lang.pick(
                    format!(
                        "{} ließ sich nicht anlegen: {}",
                        super::dirs::text(&dirs.state),
                        e.kind()
                    ),
                    format!(
                        "cannot create {}: {}",
                        super::dirs::text(&dirs.state),
                        e.kind()
                    ),
                )
            })?;
            if args.sub == "pause" {
                std::fs::write(&p.paused, b"paused\n").map_err(|e| {
                    lang.pick(
                        format!("Pausieren geht nicht: {}", e.kind()),
                        format!("cannot pause: {}", e.kind()),
                    )
                })?;
                println!(
                    "{}",
                    lang.pick(
                        "pausiert: Eine laufende Station startet keinen neuen Weckruf (ein Weckruf, der schon läuft, wird fertig). `stonewave agent station resume` beendet die Pause.",
                        "paused: a running station starts no new wake (a wake already running finishes). `stonewave agent station resume` ends the pause."
                    )
                );
            } else {
                let _ = std::fs::remove_file(&p.paused);
                println!("{}", lang.pick("wieder aktiv.", "resumed."));
            }
            Ok(ExitCode::SUCCESS)
        }
        "status" => {
            let agent = agent_of(args, dirs, lang)?;
            let p = station_run::paths(dirs, &agent);
            print!("{}", status_text(&agent, &p, now_secs(), lang));
            Ok(ExitCode::SUCCESS)
        }
        _ => run(args, dirs, &env_get, lang),
    }
}

pub fn status_text(agent: &str, p: &station_run::Paths, now: u64, lang: Lang) -> String {
    let st = station_run::StationState::load(&p.state);
    let ss = super::sessions::Sessions::load(&p.sessions);
    let mut o = format!("{} {agent}\n", lang.pick("Agent", "agent"));
    o.push_str(&format!(
        "{}: {}\n",
        lang.pick("pausiert", "paused"),
        if p.paused.exists() {
            lang.pick("ja", "yes")
        } else {
            lang.pick("nein", "no")
        }
    ));
    let n = |secs: u64| {
        st.runs
            .iter()
            .filter(|t| now.saturating_sub(**t) < secs)
            .count()
    };
    o.push_str(&lang.pick(
        format!(
            "Weckrufe: {} in der letzten Stunde, {} im letzten Tag\n",
            n(3600),
            n(86_400)
        ),
        format!(
            "wakes: {} in the last hour, {} in the last day\n",
            n(3600),
            n(86_400)
        ),
    ));
    // mentions where the agent may only read: the count of the last day, like the wakes
    let unanswered = st
        .unanswered
        .iter()
        .filter(|(_, t)| now.saturating_sub(*t) < 86_400)
        .count();
    if unanswered > 0 {
        o.push_str(&lang.pick(
            format!(
                "Erwähnungen im letzten Tag: {unanswered} gesehen, darf dort nicht antworten\n"
            ),
            format!("mentions in the last day: {unanswered} seen, may not answer there\n"),
        ));
    }
    o.push_str(&format!(
        "{}: {}\n",
        lang.pick("Stand im Posteingang", "inbox position"),
        st.next_seq.map_or(
            lang.pick("noch nicht gestartet", "not started yet")
                .to_owned(),
            |s| s.to_string()
        )
    ));
    if ss.rooms.is_empty() {
        o.push_str(lang.pick("Sitzungen: noch keine\n", "sessions: none yet\n"));
    }
    for (room, r) in &ss.rooms {
        let session = r.session.as_ref().map_or_else(
            || {
                lang.pick(", keine Sitzung gerade", ", no session now")
                    .to_owned()
            },
            |s| {
                lang.pick(
                    format!(", Sitzung {}", short(s)),
                    format!(", session {}", short(s)),
                )
            },
        );
        let note = match (r.note.is_some(), lang) {
            (false, _) => "",
            (true, Lang::De) => ", Übergabenotiz wartet",
            (true, Lang::En) => ", handover note waiting",
        };
        o.push_str(&lang.pick(
            format!(
                "Sitzung Raum {}: {} Weckruf(e){session}{note}\n",
                short(room),
                r.wakes
            ),
            format!(
                "session room {}: {} wake(s){session}{note}\n",
                short(room),
                r.wakes
            ),
        ));
    }
    o.push_str(&format!(
        "{}: {}\n",
        lang.pick("Weck-Protokoll", "wake log"),
        super::dirs::text(&p.runs_log)
    ));
    o
}

/// Claude Code must know the flags the station gives it: ask it for its version before the first wake.
fn check_claude(
    cfg: &Config,
    which: &dyn Fn(&str) -> Option<PathBuf>,
    lang: Lang,
) -> Result<(), String> {
    let program = super::spawn::find_program(cfg.program.as_deref(), "claude", which).ok_or(
        lang.pick(
            "Claude Code (`claude`) ist nicht auf dem PATH; installiere es oder gib den Pfad mit --claude an",
            "Claude Code (`claude`) is not on the PATH; install it or give its path with --claude",
        ),
    )?;
    let out = System
        .run(&program.display().to_string(), &["--version".to_owned()])
        .map_err(|e| {
            lang.pick(
                format!(
                    "Claude Code ({}) lässt sich nicht starten: {}",
                    super::dirs::text(&program),
                    e.kind()
                ),
                format!(
                    "cannot start Claude Code ({}): {}",
                    super::dirs::text(&program),
                    e.kind()
                ),
            )
        })?;
    if !out.ok || !super::claude::version_ok(&out.stdout) {
        let v = crate::connect::tame(out.stdout.lines().next().unwrap_or("").trim(), 40);
        let m = super::claude::MIN_VERSION;
        return Err(lang.pick(
            format!(
                "Claude Code `{v}` ist zu alt oder gar nicht Claude Code: Die Station braucht {}.{}.{} oder neuer (`claude update`)",
                m.0, m.1, m.2
            ),
            format!(
                "Claude Code `{v}` is too old or not Claude Code: the station needs {}.{}.{} or newer (`claude update`)",
                m.0, m.1, m.2
            ),
        ));
    }
    Ok(())
}

fn run(
    args: &Args,
    dirs: &Dirs,
    env_get: &dyn Fn(&str) -> Option<String>,
    lang: Lang,
) -> Result<ExitCode, String> {
    let mut cfg = build_config(args, dirs, env_get, lang)?;
    let paths = station_run::paths(dirs, &cfg.agent);
    let stored = matches!(cfg.key, KeySource::File(_));
    let recorded = dirs.state_file(&cfg.agent).exists();
    let (key, whose) = match station_run::load_key(&cfg.key, env_get) {
        Ok(k) => (k, stored.then_some(cfg.agent.as_str())),
        // a dry run needs to know the key exists, not to use it
        Err(_) if args.dry_run => (
            super::key::Key::parse("wak_dry-run-placeholder").expect("a valid shape"),
            (stored && recorded).then_some(cfg.agent.as_str()),
        ),
        Err(e) => return Err(e),
    };
    // where this key may go (see `reach.rs`); what `build_config` took from the record stands in where nothing was said
    let env_wave = env_get("STONEWAVE_WAVE_URL").filter(|v| !v.is_empty());
    let taken = cfg.mcp_url.trim_end_matches("/mcp").to_owned();
    let said = Said {
        flag: args
            .wave
            .as_deref()
            .or_else(|| env_wave.is_none().then_some(taken.as_str())),
        env: env_wave.as_deref(),
    };
    let to = reach::reach(Some(dirs), key, whose, said).map_err(|why| why.text(lang))?;
    let (mcp, key) = (to.wave, to.key);
    cfg.mcp_url = to.mcp_url;
    let http = Curl {
        allow_plain_http: !mcp.is_https(),
    };
    let which = |n: &str| System.which(n);
    // `vars_os`: a variable that is not valid text must not stop the station; it is simply not passed on
    let env_all = || {
        std::env::vars_os()
            .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
            .collect::<Vec<_>>()
    };
    let now = now_secs;
    let spawn: &dyn Spawn = &RealSpawn;
    STOP.store(false, Ordering::SeqCst);
    let deps = Deps {
        http: &http as &dyn Http,
        spawn,
        now: &now,
        env: &env_all,
        which: &which,
        stop: &STOP,
    };
    let agent = cfg.agent.clone();
    let mut st = Station::new(cfg, deps, dirs.clone(), paths, key);
    if args.dry_run {
        print!("{}", st.dry_run_text());
        // a dry run that would be refused for real says so, and ends with an error: the menu saves nothing after one
        let mut refused = !st.can_plan();
        let key_file = match &st.cfg.key {
            KeySource::File(p) => Some(p.as_path()),
            KeySource::Env(_) => None,
        };
        match super::spawn::find_program(st.cfg.program.as_deref(), "claude", &which) {
            Some(p) if p.is_file() => {}
            _ => {
                println!(
                    "\n{}",
                    lang.pick(
                        "abgelehnt: Claude Code (`claude`) wurde nicht gefunden; installiere es oder gib den Pfad mit --claude an",
                        "refused: Claude Code (`claude`) was not found; install it or give its path with --claude"
                    )
                );
                refused = true;
            }
        }
        if let Err(e) = station_run::check_workdir_place(&st.cfg.workdir, dirs, key_file) {
            println!(
                "\n{}: {} {}",
                lang.pick("abgelehnt", "refused"),
                lang.pick("der Arbeitsordner", "the working folder"),
                scrub(&e)
            );
            refused = true;
        }
        match &st.cfg.key {
            KeySource::Env(n) if env_get(n).is_none() => {
                println!(
                    "{}",
                    lang.pick(
                        format!("Hinweis: {n} ist in dieser Shell nicht gesetzt; der echte Lauf braucht es"),
                        format!("note: {n} is not set in this shell; the real run needs it")
                    )
                )
            }
            KeySource::File(p) if !p.exists() => println!(
                "{}",
                lang.pick(
                    "Hinweis: Die Schlüsseldatei gibt es noch nicht; `stonewave agent connect` legt sie an",
                    "note: the key file does not exist yet; `stonewave agent connect` makes it"
                )
            ),
            _ => {}
        }
        return Ok(if refused {
            ExitCode::from(1)
        } else {
            ExitCode::SUCCESS
        });
    }
    check_claude(&st.cfg, &which, lang)?;
    let warnings = station_run::prepare(&mut st)?;
    for w in &warnings {
        say(&format!("{}: {w}", lang.pick("Warnung", "warning")));
    }
    // Ctrl-C ends the station in order from here on, so the lock is removed on the way out
    let _signals = Signals::install();
    // one station per agent: a second one would share the inbox position and wake twice
    let _lock = station_run::Lock::acquire(&st.paths.lock)?;
    st.keep_made();
    if let Some(pid) = station_run::previous_wake_running(&st.paths.child) {
        return Err(lang.pick(
            format!(
                "ein Weckruf einer früheren Station läuft noch (Prozess {pid}); lass ihn enden oder beende ihn selbst, dann starte noch einmal"
            ),
            format!(
                "a wake of an earlier station is still running (process {pid}); let it end, or end it yourself, then start again"
            ),
        ));
    }
    say(&lang.pick(
        format!(
            "gestartet für Agent {agent}; pro Raum wird eine Sitzung weitergeführt, wenn jemand aus der Firma ihn erwähnt"
        ),
        format!(
            "started for agent {agent}; one session per room is continued when a person of the company mentions it"
        ),
    ));
    let mut last_wait: Option<String> = None;
    let mut errors = 0u32;
    loop {
        let rep = st.cycle();
        print_report(&rep, &mut last_wait, lang);
        if let Some(f) = &rep.fatal {
            say(&format!("{}: {f}", lang.pick("gestoppt", "stopped")));
            return Ok(ExitCode::from(1));
        }
        if args.once {
            return Ok(ExitCode::SUCCESS);
        }
        // only trouble on the way to Wave makes the station wait longer and longer; a pause or a limit is looked at again at the normal pace
        errors = if rep.backoff { (errors + 1).min(6) } else { 0 };
        let mut pause = st.cfg.poll * 2u32.pow(errors.min(5));
        if let Some(s) = rep.wait_secs {
            pause = pause.max(Duration::from_secs(s.min(3600)));
        }
        let pause = pause.min(Duration::from_secs(3600));
        let mut waited = Duration::ZERO;
        while waited < pause {
            if STOP.load(Ordering::SeqCst) {
                say(lang.pick("gestoppt", "stopped"));
                return Ok(ExitCode::SUCCESS);
            }
            std::thread::sleep(Duration::from_millis(500));
            waited += Duration::from_millis(500);
        }
        if STOP.load(Ordering::SeqCst) {
            say(lang.pick("gestoppt", "stopped"));
            return Ok(ExitCode::SUCCESS);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(a: &[&str]) -> Result<Args, String> {
        parse(
            &a.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>(),
            Lang::En,
        )
    }

    #[test]
    fn the_help_is_german_by_default_and_has_the_same_options_in_english() {
        let (de, en) = (help(Lang::De), help(Lang::En));
        assert!(
            de.starts_with("Aufruf: stonewave agent station")
                && en.starts_with("Usage: stonewave agent station")
        );
        assert!(!de.contains("Usage:") && !en.contains("Aufruf"));
        let words = |h: &str| -> Vec<String> {
            h.lines()
                .filter(|l| l.starts_with("  ") && !l.starts_with("   "))
                .filter_map(|l| l.split_whitespace().next().map(str::to_owned))
                .collect()
        };
        assert_eq!(words(de), words(en));
    }

    #[test]
    fn what_the_station_tells_is_german_by_default_and_english_on_request() {
        let rep = Report {
            woke: vec![("room-1234567890".into(), "ok".into())],
            skipped: vec!["written by an agent", "written by an agent"],
            waiting: None,
            fatal: None,
            backoff: false,
            wait_secs: None,
            notes: Vec::new(),
        };
        let de = report_lines(&rep, &mut None, Lang::De);
        let en = report_lines(&rep, &mut None, Lang::En);
        assert_eq!(de[0], "Sitzung von Raum room-123 geweckt (ok)");
        assert_eq!(en[0], "woke the session of room room-123 (ok)");
        assert!(de[1].starts_with("nicht geweckt für 2 Einträge"), "{de:?}");
        assert!(en[1].starts_with("did not wake for 2 items"), "{en:?}");
        // a wait is said once, and "running again" when it is over
        let waiting = Report {
            waiting: Some("no connection to Wave".into()),
            woke: Vec::new(),
            skipped: Vec::new(),
            ..rep
        };
        let mut last = None;
        assert_eq!(
            report_lines(&waiting, &mut last, Lang::De),
            ["wartet: no connection to Wave"]
        );
        assert!(report_lines(&waiting, &mut last, Lang::De).is_empty());
        let over = Report {
            waiting: None,
            ..waiting
        };
        assert_eq!(report_lines(&over, &mut last, Lang::De), ["läuft wieder"]);
    }

    #[test]
    fn the_mistakes_are_said_in_german_unless_english_is_asked() {
        let args = |a: &[&str]| a.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let de = |a: &[&str]| parse(&args(a), Lang::De).unwrap_err();
        assert!(de(&["--bogus"]).contains("unbekannte Option"));
        assert!(de(&["deploy"]).contains("unbekannter Befehl"));
        assert!(de(&["run", "--per-hour", "0"]).contains("eine ganze Zahl ab 1"));
        assert!(de(&["pause", "--dry-run"]).contains("gehören zu `run`"));
        assert!(p(&["--bogus"]).unwrap_err().contains("unknown option"));
    }

    #[test]
    fn the_agent_may_be_named_as_wave_shows_it() {
        let a = p(&["status", "--agent", "Demo Bot"]).unwrap();
        assert_eq!(a.agent.as_deref(), Some("Demo Bot"));
        assert!(p(&["status", "--agent", "a\u{7}b"]).is_err());
    }

    #[test]
    fn run_options() {
        let a = p(&[
            "run",
            "--agent",
            "demo",
            "--key-env",
            "MY_AGENT_KEY",
            "--rooms",
            "Team room, Company room",
            "--max-budget-usd",
            "none",
            "--dry-run",
        ])
        .unwrap();
        assert_eq!(a.sub, "run");
        assert_eq!(a.rooms, vec!["Team room", "Company room"]);
        assert_eq!(a.budget, Some(None));
        assert!(a.dry_run);
    }

    #[test]
    fn the_key_itself_is_refused_as_a_value() {
        assert!(p(&["run", "--key-env", "wak_abc_def"]).is_err());
        assert!(p(&["run", "--key-env", "my key"]).is_err());
        assert!(p(&["run", "--key-env", "1BAD"]).is_err());
    }

    #[test]
    fn numbers_and_places_are_checked() {
        assert!(p(&["run", "--per-hour", "0"]).is_err());
        assert!(p(&["run", "--max-budget-usd", "-1"]).is_err());
        assert!(p(&["run", "--model", "a b"]).is_err());
        assert!(p(&["pause", "--dry-run"]).is_err());
        assert!(p(&["deploy"]).is_err());
        assert_eq!(p(&[]).unwrap().sub, "help");
        assert_eq!(
            p(&["run", "--timeout-min", "9999"]).unwrap().timeout_min,
            Some(240)
        );
    }
}
