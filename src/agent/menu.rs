//! The menu (`stonewave` on a terminal, or `stonewave agents`): which coding agents are installed here, which are connected to Wave, and the
//! next step for each. It only lists and starts the commands that exist (`agent connect`, `agent status`, `agent station ...`);
//! it keeps no state and writes nothing itself.

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use super::dirs::Dirs;
use super::engine::{self, Engine};
use super::exec::{Exec, System};
use super::key::scrub;
use super::state;

/// Coding agents that are found and named, but not connected by this tool yet.
const FOUND_ONLY: &[(&str, &str)] = &[("Gemini CLI", "gemini")];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineRow {
    pub engine: Engine,
    pub program: Option<PathBuf>,
    pub version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentRow {
    pub name: String,
    pub engine: String,
    pub key_ok: bool,
    pub station_started: bool,
    pub paused: bool,
}

/// First plain line of `--version`, or none.
fn version_of(exec: &dyn Exec, program: &std::path::Path) -> Option<String> {
    let o = exec
        .run(&program.display().to_string(), &["--version".to_owned()])
        .ok()?;
    if !o.ok {
        return None;
    }
    let line = o.stdout.lines().find(|l| !l.trim().is_empty())?;
    Some(crate::connect::tame(line.trim(), 40))
}

pub fn detect(exec: &dyn Exec) -> Vec<EngineRow> {
    engine::ALL
        .iter()
        .filter(|e| **e != Engine::Other)
        .map(|e| {
            let program = e.program().and_then(|p| exec.which(p));
            let version = program.as_ref().and_then(|p| version_of(exec, p));
            EngineRow {
                engine: *e,
                program,
                version,
            }
        })
        .collect()
}

pub fn agents(dirs: &Dirs) -> Vec<AgentRow> {
    state::list(&dirs.config)
        .into_iter()
        .filter_map(|(name, path)| {
            let st = state::State::load(&path).ok()?;
            let p = super::station_run::paths(dirs, &name);
            Some(AgentRow {
                key_ok: dirs.key_file(&name).exists(),
                station_started: p.state.exists(),
                paused: p.paused.exists(),
                engine: scrub(&st.engine),
                name,
            })
        })
        .collect()
}

pub use crate::lang::Lang;

/// The screen as text: pure, so a test can read it. German words come from [`super::words`], the same the full-screen menu shows.
pub fn render(
    rows: &[EngineRow],
    found_only: &[(String, bool)],
    agents: &[AgentRow],
    is_root: bool,
    lang: Lang,
) -> String {
    use super::words as w;
    let mut o = match lang {
        Lang::De => format!("Stonewave · {}\n\n", w::MAIN_HEADING),
        Lang::En => String::from("Stonewave · coding agents on this computer\n\n"),
    };
    if is_root {
        match lang {
            Lang::De => {
                o.push_str(&format!("  {}\n", w::ROOT_HEADING));
                o.push_str(&format!("  {}\n", w::ROOT_AGENTS));
                o.push_str(&format!("  {}\n", w::ROOT_SERVER));
            }
            Lang::En => {
                o.push_str("  You are running as root. Agents are connected as your normal user: close this and run `stonewave agents` without sudo.\n");
                o.push_str(
                    "  To connect this SERVER to Wave (module Systems), run: sudo stonewave connect\n",
                );
            }
        }
        return o;
    }
    let found = lang.pick(w::FOUND, "found");
    let not_found = lang.pick(w::NOT_FOUND, "not found on this computer");
    for (i, r) in rows.iter().enumerate() {
        match &r.program {
            Some(_) => o.push_str(&format!(
                "  {}  {:<12} {found}{}\n",
                i + 1,
                r.engine.label(),
                r.version
                    .as_ref()
                    .map_or(String::new(), |v| format!(" ({v})"))
            )),
            None => o.push_str(&format!(
                "  {}  {:<12} {not_found}\n",
                i + 1,
                r.engine.label()
            )),
        }
    }
    for (name, is_found) in found_only {
        o.push_str(&format!(
            "     {:<12} {}\n",
            name,
            if *is_found {
                lang.pick(
                    "gefunden; die Anbindung kommt noch",
                    "found; connecting it comes next",
                )
            } else {
                not_found
            }
        ));
    }
    o.push('\n');
    if agents.is_empty() {
        match lang {
            Lang::De => o.push_str(&format!(
                "  {} Wähle die Nummer eines Programms, um es zu verbinden.\n",
                w::NO_AGENT
            )),
            Lang::En => o.push_str(
                "  Nothing is connected to Wave yet. Pick the number of a program to connect it.\n",
            ),
        }
    } else {
        o.push_str(lang.pick("  Mit Wave verbunden:\n", "  Connected to Wave:\n"));
        for a in agents {
            let station = match (lang, a.paused, a.station_started) {
                (Lang::De, true, _) => format!("Station: {}", w::STATION_PAUSED),
                (Lang::De, false, true) => "Station: ist schon gelaufen".to_owned(),
                (Lang::De, false, false) => "Station: noch nicht gestartet".to_owned(),
                (Lang::En, true, _) => "station paused".to_owned(),
                (Lang::En, false, true) => "station has run".to_owned(),
                (Lang::En, false, false) => "station not started".to_owned(),
            };
            let key_missing = match lang {
                Lang::De => w::KEY_FILE_MISSING,
                Lang::En => "KEY FILE MISSING",
            };
            o.push_str(&format!(
                "    {}  ({}){}  · {station}\n",
                a.name,
                a.engine,
                if a.key_ok {
                    String::new()
                } else {
                    format!("  · {key_missing}")
                }
            ));
        }
    }
    match lang {
        Lang::De => {
            o.push_str("\n  [Nummer] ein Programm verbinden     [c] die Verbindung zu Wave prüfen     [d] zeigen, was ein Weckruf starten würde\n");
            o.push_str(&format!(
                "  [s] die Station hier starten (sie läuft weiter; Strg-C beendet sie)     [q] {}\n",
                w::QUIT
            ));
        }
        Lang::En => {
            o.push_str("\n  [number] connect that program     [c] check the line to Wave     [d] show what a wake would run\n");
            o.push_str(
                "  [s] start the station here (it keeps running; Ctrl-C stops it)     [q] quit\n",
            );
        }
    }
    o
}

/// The start page as text (`stonewave --plain`): the same areas and summaries as the full screen, nothing is asked. German unless
/// `--lang en`. The words come from [`super::words`] and [`super::tui::start`], the same the full screen reads.
pub fn render_start(
    snap: &super::tui::model::Snapshot,
    server_note: Option<&str>,
    lang: Lang,
) -> String {
    use super::tui::start::{self, AREAS, ROOT_AREAS};
    use super::words as w;
    let mut o = match lang {
        Lang::De => format!("Stonewave · {}\n\n", w::START_HEADING),
        Lang::En => String::from("Stonewave · what do you want to do?\n\n"),
    };
    let areas: &[start::Area] = if snap.root { &ROOT_AREAS } else { &AREAS };
    if snap.root {
        match lang {
            Lang::De => o.push_str(&format!(
                "  {}\n  {}\n\n",
                w::ROOT_HEADING,
                w::ROOT_ONLY_SERVER
            )),
            Lang::En => {
                o.push_str("  You are running as root. The menu shows only the server area.\n\n")
            }
        }
    } else {
        o.push_str(&format!("  {}\n\n", start::status_line(snap, lang).1));
    }
    for a in areas {
        o.push_str(&format!(
            "  {:<10} {}\n",
            a.label(lang),
            start::summary(*a, snap, server_note, lang)
        ));
    }
    o.push('\n');
    match lang {
        Lang::De => {
            o.push_str("  Das Vollbild-Menü öffnet `stonewave` auf einem Terminal.\n");
            o.push_str("  Agenten als Text: `stonewave agents --plain`.\n");
        }
        Lang::En => {
            o.push_str("  `stonewave` on a terminal opens the full-screen menu.\n");
            o.push_str("  Agents as text: `stonewave agents --plain --lang en`.\n");
        }
    }
    o.push_str(&server_hint(snap.os, lang));
    o
}

/// The last line of the plain start page. On a Linux server it names the server commands; on a Windows PC it names the commands of a PC; on a
/// Mac those commands only answer "not here", so the page says the calm sentence of `platform` instead (the one `stonewave doctor` prints there).
fn server_hint(os: crate::agent::dirs::Os, lang: Lang) -> String {
    use crate::agent::dirs::Os;
    // a Windows PC has its own commands (`status`, `connect`, `doctor`): a true line, not "not here"
    if os == Os::Windows {
        return match lang {
            Lang::De => "  Dieser PC: `stonewave status` zeigt den Zustand, `stonewave connect` verbindet ihn mit Wave, `stonewave doctor` prüft ihn.
".to_owned(),
            Lang::En => "  This PC: `stonewave status` shows its state, `stonewave connect` connects it to Wave, `stonewave doctor` checks it.
".to_owned(),
        };
    }
    let calm = match os {
        Os::Linux | Os::Windows => None,
        Os::Mac => crate::platform::Os::Mac.message_in(lang),
    };
    match calm {
        Some(sentence) => format!("  {sentence}\n"),
        None => "  Server: `stonewave server check`, `server health`, `server status`, `server setup`, `server revoke`.\n".to_owned(),
    }
}

/// `stonewave --plain`: the start page, once.
pub fn start_main(lang: Lang) -> ExitCode {
    let dirs = match Dirs::system() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("stonewave: {e}");
            return ExitCode::from(2);
        }
    };
    let exe = std::env::current_exe().ok().unwrap_or_default();
    let snap = super::tui::snapshot(&dirs, &System, &exe, super::tui::engines(&System));
    let text = render_start(&snap, None, lang);
    match std::io::Write::write_all(&mut std::io::stdout(), text.as_bytes()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

/// What the menu starts. Tests replace it.
pub trait Actions {
    fn run(&mut self, args: &[String]) -> u8;
}

pub struct Real;

impl Actions for Real {
    fn run(&mut self, args: &[String]) -> u8 {
        // the menu names the language it speaks (`--lang <code>`); `main` takes the global flag out like for the command line
        let (rest, lang) =
            crate::lang::take(args.to_vec()).unwrap_or_else(|_| (args.to_vec(), None));
        match super::main(&rest, lang.unwrap_or_default()) {
            c if c == ExitCode::SUCCESS => 0,
            _ => 1,
        }
    }
}

/// One conversation: shows the screen, reads a line, starts what was chosen, shows the screen again. Ends on `q`, on the end of the input, or
/// after one screen when the input is not a terminal.
#[allow(clippy::too_many_arguments)]
pub fn converse(
    exec: &dyn Exec,
    dirs: &Dirs,
    is_root: bool,
    interactive: bool,
    lang: Lang,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    act: &mut dyn Actions,
) -> std::io::Result<()> {
    loop {
        let rows = detect(exec);
        let found_only: Vec<(String, bool)> = FOUND_ONLY
            .iter()
            .map(|(n, p)| ((*n).to_owned(), exec.which(p).is_some()))
            .collect();
        let ags = agents(dirs);
        write!(out, "{}", render(&rows, &found_only, &ags, is_root, lang))?;
        if !interactive || is_root {
            return Ok(());
        }
        write!(out, "\n> ")?;
        out.flush()?;
        let mut line = String::new();
        if input.read_line(&mut line)? == 0 {
            return Ok(());
        }
        let choice = line.trim().to_lowercase();
        let one_agent = if ags.len() == 1 {
            Some(ags[0].name.clone())
        } else {
            None
        };
        let need_agent = |out: &mut dyn Write| -> std::io::Result<Option<String>> {
            match &one_agent {
                Some(a) => Ok(Some(a.clone())),
                None => {
                    writeln!(
                        out,
                        "\n  {}",
                        if ags.is_empty() {
                            lang.pick("Verbinde zuerst ein Programm.", "Connect a program first.")
                        } else {
                            lang.pick(
                                "Mehrere Agenten sind hier verbunden: nimm `stonewave agent station run --agent <name>`.",
                                "Several agents are connected here: use `stonewave agent station run --agent <name>`.",
                            )
                        }
                    )?;
                    Ok(None)
                }
            }
        };
        match choice.as_str() {
            "q" | "quit" => return Ok(()),
            "" => {}
            "c" => {
                if let Some(a) = need_agent(out)? {
                    act.run(&["status".into(), "--agent".into(), a]);
                }
            }
            "d" => {
                if let Some(a) = need_agent(out)? {
                    act.run(&[
                        "station".into(),
                        "run".into(),
                        "--agent".into(),
                        a,
                        "--dry-run".into(),
                    ]);
                }
            }
            "s" => {
                if let Some(a) = need_agent(out)? {
                    match lang {
                        Lang::De => writeln!(
                            out,
                            "\n  Die Station für {a} startet. Strg-C beendet sie; damit sie weiterläuft, richte einen Dienst ein (siehe docs/station.md).\n"
                        )?,
                        Lang::En => writeln!(
                            out,
                            "\n  Starting the station for {a}. Ctrl-C stops it; to keep it running, use a service (see docs/station.md).\n"
                        )?,
                    }
                    act.run(&["station".into(), "run".into(), "--agent".into(), a]);
                }
            }
            n => match n
                .parse::<usize>()
                .ok()
                .and_then(|i| rows.get(i.wrapping_sub(1)))
            {
                Some(r) if r.program.is_some() => {
                    act.run(&[
                        "connect".into(),
                        "--engine".into(),
                        r.engine.name().into(),
                        "--lang".into(),
                        lang.code().into(),
                    ]);
                }
                Some(r) => match lang {
                    Lang::De => writeln!(
                        out,
                        "\n  {} ist hier nicht installiert. Installiere es zuerst und komm dann zurück.",
                        r.engine.label()
                    )?,
                    Lang::En => writeln!(
                        out,
                        "\n  {} is not installed here. Install it first, then come back.",
                        r.engine.label()
                    )?,
                },
                None => {
                    let said = scrub(n).chars().take(20).collect::<String>();
                    match lang {
                        Lang::De => writeln!(
                            out,
                            "\n  Ich habe `{said}` nicht verstanden. Gib eine Nummer, c, d, s oder q ein."
                        )?,
                        Lang::En => writeln!(
                            out,
                            "\n  I did not understand `{said}`. Type a number, c, d, s or q."
                        )?,
                    }
                }
            },
        }
        writeln!(out)?;
    }
}

/// `stonewave` with no words on a terminal, or `stonewave agents`.
pub fn main(interactive: bool, lang: Lang) -> ExitCode {
    let dirs = match Dirs::system() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("stonewave: {e}");
            return ExitCode::from(2);
        }
    };
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let mut out = std::io::stdout();
    match converse(
        &System,
        &dirs,
        super::running_as_root(),
        interactive,
        lang,
        &mut input,
        &mut out,
        &mut Real,
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("stonewave: {}", scrub(&e.to_string()));
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::exec::fake::{Fake, ok_out};

    struct Rec(Vec<Vec<String>>);
    impl Actions for Rec {
        fn run(&mut self, args: &[String]) -> u8 {
            self.0.push(args.to_vec());
            0
        }
    }

    fn dirs(label: &str) -> Dirs {
        let d = std::env::temp_dir().join(format!("stonewave-menu-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        Dirs::under(&d)
    }

    fn say_in(
        lang: Lang,
        input: &str,
        exec: &Fake,
        d: &Dirs,
        root: bool,
        interactive: bool,
    ) -> (String, Vec<Vec<String>>) {
        let mut inp = std::io::Cursor::new(input.as_bytes().to_vec());
        let mut out = Vec::new();
        let mut rec = Rec(vec![]);
        converse(
            exec,
            d,
            root,
            interactive,
            lang,
            &mut inp,
            &mut out,
            &mut rec,
        )
        .unwrap();
        (String::from_utf8(out).unwrap(), rec.0)
    }

    /// The English screen (`--lang en`).
    fn say(
        input: &str,
        exec: &Fake,
        d: &Dirs,
        root: bool,
        interactive: bool,
    ) -> (String, Vec<Vec<String>>) {
        say_in(Lang::En, input, exec, d, root, interactive)
    }

    fn fake() -> Fake {
        Fake::new(&["claude", "gemini"]).with(|p, a| {
            if p.contains("claude") && a == ["--version"] {
                Some(ok_out("2.1.321 (Claude Code)\n"))
            } else {
                None
            }
        })
    }

    #[test]
    fn it_lists_what_is_installed_and_what_is_not() {
        let d = dirs("list");
        let (screen, acts) = say("", &fake(), &d, false, false);
        assert!(
            screen.contains("Claude Code") && screen.contains("found (2.1.321 (Claude Code))"),
            "{screen}"
        );
        assert!(screen.contains("Codex") && screen.contains("not found on this computer"));
        assert!(screen.contains("Gemini CLI") && screen.contains("connecting it comes next"));
        assert!(screen.contains("Nothing is connected to Wave yet"));
        assert!(
            acts.is_empty(),
            "a screen that is not interactive starts nothing"
        );
    }

    #[test]
    fn a_number_connects_that_program_and_a_missing_one_says_so() {
        let d = dirs("connect");
        let (screen, acts) = say("1\n2\nq\n", &fake(), &d, false, true);
        assert_eq!(
            acts,
            vec![vec![
                "connect".to_owned(),
                "--engine".into(),
                "claude-code".into(),
                "--lang".into(),
                "en".into()
            ]]
        );
        assert!(screen.contains("Codex is not installed here"), "{screen}");
    }

    #[test]
    fn check_and_station_need_exactly_one_connected_agent() {
        let d = dirs("one");
        let (screen, acts) = say("d\nq\n", &fake(), &d, false, true);
        assert!(
            acts.is_empty() && screen.contains("Connect a program first."),
            "{screen}"
        );
        let st = state::sample("agent-demo");
        std::fs::create_dir_all(&d.config).unwrap();
        st.save(&d.state_file("agent-demo")).unwrap();
        let (screen, acts) = say("d\nc\nx\nq\n", &fake(), &d, false, true);
        assert!(
            screen.contains("agent-demo") && screen.contains("KEY FILE MISSING"),
            "{screen}"
        );
        assert_eq!(
            acts[0],
            vec!["station", "run", "--agent", "agent-demo", "--dry-run"]
        );
        assert_eq!(acts[1], vec!["status", "--agent", "agent-demo"]);
        assert!(screen.contains("I did not understand `x`"));
    }

    #[test]
    fn as_root_it_connects_nothing_and_points_to_the_server_command() {
        let d = dirs("root");
        let (screen, acts) = say("1\n", &fake(), &d, true, true);
        assert!(screen.contains("run as root") || screen.contains("running as root"));
        assert!(screen.contains("sudo stonewave connect"));
        assert!(acts.is_empty());
    }

    #[test]
    fn the_end_of_the_input_ends_the_menu() {
        let d = dirs("eof");
        let (_, acts) = say("", &fake(), &d, false, true);
        assert!(acts.is_empty());
    }

    #[test]
    fn the_plain_screen_is_german_unless_english_is_asked_for() {
        let d = dirs("german");
        let (de, _) = say_in(Lang::De, "", &fake(), &d, false, false);
        assert!(de.contains("Agenten auf diesem Computer"), "{de}");
        assert!(de.contains("gefunden (2.1.321 (Claude Code))"), "{de}");
        assert!(de.contains("nicht gefunden"), "{de}");
        assert!(de.contains("Noch kein Agent verbunden."), "{de}");
        assert!(de.contains("Beenden"), "{de}");
        for english in ["coding agents", "not found on this", "Nothing is connected"] {
            assert!(!de.contains(english), "{english} in {de}");
        }
        let (en, _) = say_in(Lang::En, "", &fake(), &d, false, false);
        assert!(en.contains("coding agents on this computer"), "{en}");
        assert!(!en.contains("Agenten auf diesem Computer"), "{en}");
    }

    #[test]
    fn the_german_conversation_answers_in_german_and_connects_in_german() {
        let d = dirs("german-talk");
        let (screen, acts) = say_in(Lang::De, "1\n2\nx\nq\n", &fake(), &d, false, true);
        assert_eq!(acts[0].last().map(String::as_str), Some("de"));
        assert!(
            screen.contains("Codex ist hier nicht installiert"),
            "{screen}"
        );
        assert!(screen.contains("Ich habe `x` nicht verstanden"), "{screen}");
    }

    #[test]
    fn as_root_the_german_screen_uses_the_full_screen_words() {
        let d = dirs("german-root");
        let (screen, acts) = say_in(Lang::De, "1\n", &fake(), &d, true, true);
        assert!(
            screen.contains(crate::agent::words::ROOT_HEADING),
            "{screen}"
        );
        assert!(screen.contains("sudo stonewave connect"));
        assert!(acts.is_empty());
    }
}
