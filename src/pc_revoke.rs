//! `stonewave revoke` on a Windows PC: takes the PC offline in one step. No administrator rights, no internet: nothing here talks to
//! anybody.
//!
//! Order of the steps (each is one line on the screen and one line in the audit log):
//!
//! 1. the marker `revoked` is written first, so that a restart of the wrapper cannot bring the daemon back;
//! 2. `schtasks /End` for the task `Stonewave-PC` (only that name);
//! 3. the daemon and the wrapper are ended by the process ids and start times the wrapper recorded (`winproc::stop_as`: a process that
//!    is not the recorded one is left alone, and nothing is ever ended by its name);
//! 4. `schtasks /Delete` for the same task;
//! 5. `tunnel.json` says "stopped by you", so that `status` says it too.
//!
//! The key and `server.json` stay (as on Linux): `stonewave connect` clears the marker, makes the task again and the PC is back, with no
//! new sign-in. Wave is not asked and not told; the PC just stops reporting.

use std::path::Path;
use std::time::{Duration, Instant};

use crate::agent::exec::Exec;
use crate::agent::state::ServiceRec;
use crate::agent::winproc::{self, PidFile};
use crate::banner;
use crate::flow::{Host, Outcome, ask_default_no};
use crate::lang::Lang;
use crate::pc_audit::{Audit, Verdict};
use crate::pc_service::{self, Layout, TASK_NAME, child_image};
use crate::style::pal;
use crate::term::{Input, Result, Term};
use crate::ui::{DETAIL, INDENT};

/// How long `revoke` waits for the ended processes to be gone.
pub const WAIT_GONE: Duration = Duration::from_secs(5);

/// What `revoke` works on: the folders of this PC, the machine, and the name of the task (always `Stonewave-PC`; a test of its own
/// uses another name).
pub struct Env<'a> {
    pub layout: &'a Layout,
    pub exec: &'a dyn Exec,
    pub task: &'a str,
    /// The installed program (for the program name the daemon is checked against).
    pub exe: &'a Path,
    pub wait: Duration,
}

/// What is on this PC, looked at before anything is changed. Reads only.
#[derive(Debug, Clone)]
pub struct Look {
    /// `server.json` is there: the PC is connected.
    pub enrolled: bool,
    /// The marker is there (by the user or by Wave).
    pub marker: bool,
    /// The marker is the user's own.
    pub by_user: bool,
    /// The task exists (`None`: Windows did not answer).
    pub task: Option<bool>,
    /// The processes of the record are alive (`None`: not known).
    pub daemon: Option<bool>,
    pub record: Option<PidFile>,
}

impl Look {
    /// Wave cut this PC off earlier: its marker is there, and it is not the user's own.
    pub fn wave_cut_off(&self) -> bool {
        self.marker && !self.by_user
    }

    /// Nothing to end, nothing to remove, and the PC is not connected or is off already. A task that Windows did not answer about
    /// counts as there.
    pub fn nothing_to_do(&self) -> bool {
        self.task == Some(false) && self.daemon != Some(true) && (!self.enrolled || self.marker)
    }
}

fn run_args(args: &[&str]) -> Vec<String> {
    args.iter().map(|a| (*a).to_owned()).collect()
}

/// Asks Windows whether the task exists (`/Query` changes nothing).
fn task_exists(env: &Env<'_>) -> Option<bool> {
    env.exec
        .run("schtasks", &run_args(&["/Query", "/TN", env.task]))
        .ok()
        .map(|o| o.ok)
}

fn record_alive(env: &Env<'_>, rec: &PidFile) -> Option<bool> {
    env.exec
        .run(
            "powershell",
            &run_args(&[
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                &crate::pc_status::alive_script(rec),
            ]),
        )
        .ok()
        .map(|o| crate::pc_status::any_alive(&o))
}

pub fn look(env: &Env<'_>) -> Look {
    let record = std::fs::read_to_string(env.layout.pids())
        .ok()
        .and_then(|t| winproc::parse_pid_file(&t));
    Look {
        enrolled: env.layout.server.join(crate::relay::IDENTITY_FILE).exists(),
        marker: pc_service::is_revoked(env.layout),
        by_user: pc_service::is_stopped_by_user(env.layout),
        task: task_exists(env),
        daemon: record.as_ref().and_then(|r| record_alive(env, r)),
        record,
    }
}

// ------------------------------------------------------------------ the steps

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Marker,
    EndTask,
    Stop,
    DeleteTask,
    State,
    Log,
}

impl Step {
    fn event(self) -> &'static str {
        match self {
            Step::Marker => "revoke.marker",
            Step::EndTask => "revoke.task_end",
            Step::Stop => "revoke.stop_processes",
            Step::DeleteTask => "revoke.task_delete",
            Step::State => "revoke.state",
            Step::Log => "revoke.audit",
        }
    }

    fn name(self, lang: Lang) -> &'static str {
        match self {
            Step::Marker => lang.pick("Sperre", "Block"),
            Step::EndTask => lang.pick("Aufgabe beenden", "End task"),
            Step::Stop => lang.pick("Hintergrundteil", "Background part"),
            Step::DeleteTask => lang.pick("Aufgabe entfernen", "Remove task"),
            Step::State => lang.pick("Zustand", "State"),
            Step::Log => lang.pick("Prüfprotokoll", "Audit log"),
        }
    }
}

/// One line of the result: what was done, and whether it needs a look.
#[derive(Debug, Clone)]
pub struct Row {
    pub step: Step,
    pub ok: bool,
    pub text: String,
}

fn ok(step: Step, text: impl Into<String>) -> Row {
    Row {
        step,
        ok: true,
        text: text.into(),
    }
}

fn attention(step: Step, text: impl Into<String>) -> Row {
    Row {
        step,
        ok: false,
        text: text.into(),
    }
}

fn clean(e: &impl std::fmt::Display) -> String {
    crate::connect::tame(&crate::agent::key::scrub(&e.to_string()), 160)
}

/// Does the five steps, in order. Every step runs even when an earlier one needs a look: the aim is a PC that is off, and each step
/// helps on its own. Each result is one line of the audit log; when the log cannot be written, one more row says so.
pub fn run(env: &Env<'_>, look: &Look, lang: Lang) -> Vec<Row> {
    let audit = Audit::new(env.layout);
    let mut rows: Vec<Row> = Vec::new();
    let mut audit_error: Option<String> = None;
    let mut push = |rows: &mut Vec<Row>, row: Row| {
        let verdict = if row.ok {
            Verdict::Ok
        } else {
            Verdict::Attention
        };
        if let Err(e) = audit.append(
            crate::daemon::now_secs(),
            row.step.event(),
            verdict,
            &row.text,
        ) && audit_error.is_none()
        {
            audit_error = Some(clean(&e));
        }
        rows.push(row);
    };

    // 1. the marker, first: whatever happens next, the wrapper does not start the daemon again
    push(
        &mut rows,
        // Wave's own marker stays as it is: its key is dead, and `connect` must enrol anew then
        if look.wave_cut_off() {
            ok(
                Step::Marker,
                lang.pick(
                    "Wave hat diesen PC schon getrennt; die Sperre bleibt",
                    "Wave cut this PC off already; its block stays",
                ),
            )
        } else {
            match pc_service::mark_stopped_by_user(env.layout, crate::daemon::now_secs()) {
                Ok(()) => ok(
                    Step::Marker,
                    lang.pick(
                        "gesetzt: Ohne `stonewave connect` startet nichts neu",
                        "set: nothing starts again without `stonewave connect`",
                    ),
                ),
                Err(e) => attention(
                    Step::Marker,
                    lang.pick(
                        format!("ließ sich nicht schreiben: {}", clean(&e)),
                        format!("could not be written: {}", clean(&e)),
                    ),
                ),
            }
        },
    );

    // 2. the task is ended (only under its own name)
    push(&mut rows, end_task(env, look, lang));

    // 3. exactly the processes of the record
    push(&mut rows, stop_processes(env, look, lang));

    // 4. the task is deleted
    push(&mut rows, delete_task(env, look, lang));

    // 5. the state of the line
    push(
        &mut rows,
        if look.wave_cut_off() {
            ok(
                Step::State,
                lang.pick("bleibt „von Wave getrennt“", "stays \"cut off by Wave\""),
            )
        } else {
            match pc_service::write_stopped_by_user(env.layout, crate::daemon::now_secs()) {
                Ok(()) => ok(
                    Step::State,
                    lang.pick("„von dir getrennt“", "\"stopped by you\""),
                ),
                Err(e) => attention(
                    Step::State,
                    lang.pick(
                        format!("ließ sich nicht schreiben: {}", clean(&e)),
                        format!("could not be written: {}", clean(&e)),
                    ),
                ),
            }
        },
    );

    if let Some(e) = audit_error {
        rows.push(attention(
            Step::Log,
            lang.pick(
                format!(
                    "ließ sich nicht schreiben: {e} (der PC ist trotzdem getrennt, soweit oben ein Haken steht)"
                ),
                format!("could not be written: {e} (the PC is off all the same where a step above has a tick)"),
            ),
        ));
    }
    rows
}

fn end_task(env: &Env<'_>, look: &Look, lang: Lang) -> Row {
    if look.task == Some(false) {
        return ok(
            Step::EndTask,
            lang.pick("keine Aufgabe da", "there is no task"),
        );
    }
    match env
        .exec
        .run("schtasks", &run_args(&["/End", "/TN", env.task]))
    {
        Ok(o) if o.ok => ok(
            Step::EndTask,
            lang.pick(
                format!("{} beendet", env.task),
                format!("{} ended", env.task),
            ),
        ),
        // /End fails when the task is not running; the next steps decide whether anything is left
        Ok(_) => ok(
            Step::EndTask,
            lang.pick(
                format!("{} lief nicht", env.task),
                format!("{} was not running", env.task),
            ),
        ),
        Err(e) => attention(
            Step::EndTask,
            lang.pick(
                format!("schtasks lässt sich nicht starten: {}", clean(&e)),
                format!("cannot run schtasks: {}", clean(&e)),
            ),
        ),
    }
}

fn stop_processes(env: &Env<'_>, look: &Look, lang: Lang) -> Row {
    let Some(rec_ids) = &look.record else {
        return ok(
            Step::Stop,
            lang.pick(
                "nichts gemerkt, nichts läuft",
                "nothing recorded, nothing runs",
            ),
        );
    };
    let rec = ServiceRec {
        kind: "schtasks".into(),
        name: env.task.to_owned(),
        files: vec![
            env.layout.script().to_string_lossy().into_owned(),
            env.layout.task_xml().to_string_lossy().into_owned(),
        ],
    };
    let report = winproc::stop_as(&rec, env.exec, lang, &child_image(env.exe));
    if let Some(p) = report.problems.first() {
        return attention(Step::Stop, p.clone());
    }
    // the ended processes must be gone: the record is asked again for a moment
    let end = Instant::now() + env.wait;
    if !report.ended.is_empty() {
        loop {
            if record_alive(env, rec_ids) != Some(true) {
                break;
            }
            if Instant::now() >= end {
                return attention(
                    Step::Stop,
                    lang.pick(
                        "Ein Prozess läuft noch, obwohl er beendet wurde. Beende ihn im Task-Manager (Programm `stonewave` oder `powershell`) oder melde dich in Windows ab.",
                        "A process still runs although it was ended. End it in the Task Manager (the program `stonewave` or `powershell`) or sign out of Windows.",
                    ),
                );
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }
    let mut text = match report.ended.len() {
        0 => lang
            .pick("nichts lief mehr", "nothing was running")
            .to_owned(),
        n => lang.pick(
            format!("{n} Prozess(e) beendet, nur die gemerkten"),
            format!("{n} process(es) ended, only the recorded ones"),
        ),
    };
    for n in &report.notes {
        text.push_str(" · ");
        text.push_str(n);
    }
    ok(Step::Stop, text)
}

fn delete_task(env: &Env<'_>, look: &Look, lang: Lang) -> Row {
    if look.task == Some(false) {
        return ok(
            Step::DeleteTask,
            lang.pick("keine Aufgabe da", "there is no task"),
        );
    }
    match env
        .exec
        .run("schtasks", &run_args(&["/Delete", "/TN", env.task, "/F"]))
    {
        Ok(o) if o.ok => ok(
            Step::DeleteTask,
            lang.pick(
                format!("{} entfernt", env.task),
                format!("{} removed", env.task),
            ),
        ),
        Ok(o) => {
            // it may be gone already (somebody else was faster): ask
            if task_exists(env) == Some(false) {
                ok(
                    Step::DeleteTask,
                    lang.pick("war schon weg", "was gone already"),
                )
            } else {
                attention(
                    Step::DeleteTask,
                    lang.pick(
                        format!(
                            "`schtasks /Delete` ist fehlgeschlagen: {}",
                            clean(&o.problem())
                        ),
                        format!("`schtasks /Delete` failed: {}", clean(&o.problem())),
                    ),
                )
            }
        }
        Err(e) => attention(
            Step::DeleteTask,
            lang.pick(
                format!("schtasks lässt sich nicht starten: {}", clean(&e)),
                format!("cannot run schtasks: {}", clean(&e)),
            ),
        ),
    }
}

// ------------------------------------------------------------------ the screens

fn row_line(m: crate::style::ColorMode, r: &Row, lang: Lang) -> String {
    let width = lang.pick(19, 17);
    let name = format!("{:<width$}", r.step.name(lang));
    if r.ok {
        format!(
            "{DETAIL}{} {}{}",
            m.fg_bold(pal::GREEN, "✓"),
            name,
            m.fg(pal::GREY, &r.text)
        )
    } else {
        format!(
            "{DETAIL}{} {}{}",
            m.fg_bold(pal::RED, "✗"),
            name,
            m.fg(pal::RED, &r.text)
        )
    }
}

/// The calm sentence when there is nothing to disconnect.
fn nothing_text(look: &Look, lang: Lang) -> &'static str {
    if !look.enrolled {
        lang.pick(
            "Dieser PC ist nicht mit Wave verbunden, und auf ihm läuft nichts. Es gibt nichts zu trennen.",
            "This PC is not connected to Wave, and nothing runs on it. There is nothing to disconnect.",
        )
    } else if look.by_user {
        lang.pick(
            "Dieser PC ist schon von dir getrennt, und nichts läuft. `stonewave connect` verbindet ihn wieder.",
            "This PC is already disconnected by you, and nothing runs. `stonewave connect` connects it again.",
        )
    } else {
        lang.pick(
            "Wave hat diesen PC schon getrennt, und nichts läuft. `stonewave connect` verbindet ihn wieder.",
            "Wave has cut this PC off already, and nothing runs. `stonewave connect` connects it again.",
        )
    }
}

fn yes_no(
    b: Option<bool>,
    yes: &'static str,
    no: &'static str,
    unknown: &'static str,
) -> &'static str {
    match b {
        Some(true) => yes,
        Some(false) => no,
        None => unknown,
    }
}

/// The whole command. `Done` is exit 0 (also when there was nothing to do), `Failed` is exit 1 (something is left), `Declined` is
/// exit 1 as on Linux (nobody said yes).
pub fn revoke_with(
    term: &mut Term,
    host: &Host,
    dry_run: bool,
    yes: bool,
    lang: Lang,
    env: &Env<'_>,
) -> Result<Outcome> {
    let m = term.mode();
    term.blank();
    term.line(&banner::compact(m, &host.name));
    term.blank();
    let look = look(env);
    if look.nothing_to_do() {
        term.line(&format!(
            "{INDENT}{}",
            m.fg(pal::GREY, nothing_text(&look, lang))
        ));
        term.flush()?;
        return Ok(Outcome::Done);
    }
    term.line(&format!(
        "{INDENT}{} {}",
        m.fg_bold(pal::AMBER, "◆"),
        m.bold(lang.pick(
            "Diesen PC von Wave trennen?",
            "Disconnect this PC from Wave?"
        ))
    ));
    let task_word = yes_no(
        look.task,
        lang.pick("da", "there"),
        lang.pick("nicht da", "not there"),
        lang.pick("unbekannt", "unknown"),
    );
    let daemon_word = match (look.record.is_some(), look.daemon) {
        (false, _) => lang.pick(
            "läuft nicht (nichts gemerkt)",
            "not running (nothing recorded)",
        ),
        (true, d) => yes_no(
            d,
            lang.pick("läuft", "running"),
            lang.pick("läuft nicht", "not running"),
            lang.pick("unbekannt", "unknown"),
        ),
    };
    term.line(&format!(
        "{DETAIL}{} {}",
        m.fg(
            pal::GREY,
            lang.pick("Hintergrundaufgabe:", "Background task:")
        ),
        format_args!("{} · {task_word}", env.task)
    ));
    term.line(&format!(
        "{DETAIL}{} {daemon_word}",
        m.fg(pal::GREY, lang.pick("Hintergrundteil:", "Background part:")),
    ));
    term.blank();
    for line in lang.pick(
        [
            "Der PC meldet sich dann nicht mehr; Wave zeigt ihn offline.",
            "Die Hintergrundaufgabe wird beendet und entfernt (nur `Stonewave-PC`, nur die gemerkten Prozesse).",
            "Der Schlüssel bleibt auf diesem PC. `stonewave connect` verbindet ihn wieder, ohne neue Anmeldung.",
            "Das geht ohne Internet und ohne Administrator-Rechte. Wave wird nicht gefragt.",
        ],
        [
            "The PC then stops reporting; Wave shows it offline.",
            "The background task is ended and removed (only `Stonewave-PC`, only the recorded processes).",
            "The key stays on this PC. `stonewave connect` connects it again, with no new sign-in.",
            "This works without internet and without administrator rights. Wave is not asked.",
        ],
    ) {
        term.line(&format!("{DETAIL}{}", m.fg(pal::GREY, line)));
    }
    term.blank();
    if dry_run {
        term.line(&format!(
            "{INDENT}{}",
            m.fg(
                pal::GREY,
                lang.pick(
                    "Probelauf: Es wurde nichts geändert.",
                    "Dry run: nothing was changed."
                )
            )
        ));
        term.flush()?;
        return Ok(Outcome::Done);
    }
    if !yes && !ask_default_no(term, lang.pick("Trennen?", "Disconnect?"), lang)? {
        term.line(&format!(
            "{INDENT}{}",
            m.fg(
                pal::GREY,
                lang.pick("Es wurde nichts geändert.", "Nothing was changed.")
            )
        ));
        if term.caps.input == Input::None {
            term.line(&format!(
                "{DETAIL}{}",
                m.fg(
                    pal::GREY,
                    lang.pick(
                        "Hier gibt es kein Terminal zum Fragen, darum ist die Antwort Nein. Mit --yes geht es ohne Fragen weiter.",
                        "No terminal to ask, so the answer is no. Add --yes to go ahead without asking."
                    )
                )
            ));
        }
        term.flush()?;
        return Ok(Outcome::Declined);
    }
    let rows = run(env, &look, lang);
    for r in &rows {
        term.line(&row_line(m, r, lang));
    }
    term.blank();
    if rows.iter().any(|r| !r.ok) {
        term.line(&format!(
            "{INDENT}{}",
            m.fg_bold(
                pal::RED,
                lang.pick(
                    "Nicht ganz getrennt: Ein Schritt oben braucht einen Blick. Behebe ihn und starte `stonewave revoke` noch einmal.",
                    "Not fully disconnected: a step above needs a look. Fix it and run `stonewave revoke` again."
                )
            )
        ));
        term.flush()?;
        return Ok(Outcome::Failed);
    }
    term.line(&format!(
        "{INDENT}{}",
        m.fg_bold(
            pal::GREEN,
            lang.pick(
                "Der PC ist getrennt. Er bleibt es, bis du `stonewave connect` startest.",
                "The PC is disconnected. It stays so until you run `stonewave connect`."
            )
        )
    ));
    for line in lang.pick(
        [
            "Der Schlüssel bleibt auf diesem PC; Wave zeigt den PC bald als offline.",
            "Wave wurde nicht gefragt: Der Schlüssel dort gilt weiter, bis du den PC in Wave entfernst.",
        ],
        [
            "The key stays on this PC; Wave shows the PC as offline soon.",
            "Wave was not asked: the key there stays valid until you remove the PC in Wave.",
        ],
    ) {
        term.line(&format!("{DETAIL}{}", m.fg(pal::GREY, line)));
    }
    term.flush()?;
    Ok(Outcome::Done)
}

/// `revoke` on this PC, for real.
pub fn revoke_here(
    term: &mut Term,
    host: &Host,
    dry_run: bool,
    yes: bool,
    lang: Lang,
) -> Result<Outcome> {
    let Some(layout) = Layout::current() else {
        let m = term.mode();
        term.line(&format!(
            "{INDENT}{}",
            m.fg(
                pal::RED,
                lang.pick(
                    "Der Ordner für deine Programmdaten ist nicht bekannt (LOCALAPPDATA ist nicht gesetzt). Es wurde nichts geändert.",
                    "The folder for your program data is not known (LOCALAPPDATA is not set). Nothing was changed."
                )
            )
        ));
        term.flush()?;
        return Ok(Outcome::Failed);
    };
    let exe = std::env::current_exe().unwrap_or_else(|_| "stonewave.exe".into());
    let exec = crate::agent::exec::System;
    revoke_with(
        term,
        host,
        dry_run,
        yes,
        lang,
        &Env {
            layout: &layout,
            exec: &exec,
            task: TASK_NAME,
            exe: &exe,
            wait: WAIT_GONE,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::exec::ProcInfo;
    use crate::agent::exec::fake::{Fake, failed, ok_out};
    use crate::agent::key::testdir::TempDir;
    use std::fs;
    use std::rc::Rc;

    const LEDGER: &str = r#"{"version":1,"wrapper":{"pid":4242,"start":133000000000000000,"image":"powershell"},"child":{"pid":4343,"start":133000000000000001,"image":"stonewave"}}"#;
    const IDENTITY: &str = r#"{"server_ref":"11111111-1111-4111-8111-111111111111.22222222-2222-4222-8222-222222222222","relay":"https://relay.example","company":"acme","name":"office-pc"}"#;

    struct Pc {
        _dir: TempDir,
        layout: Layout,
    }

    fn pc(enrolled: bool, ledger: bool) -> Pc {
        let dir = TempDir::new("pc-revoke");
        let layout = Layout::in_local(dir.path());
        fs::create_dir_all(&layout.server).unwrap();
        if enrolled {
            fs::write(layout.server.join("server.json"), IDENTITY).unwrap();
            fs::write(layout.server.join("server.key"), "SECRET").unwrap();
        }
        if ledger {
            fs::write(layout.pids(), LEDGER).unwrap();
        }
        Pc { _dir: dir, layout }
    }

    fn proc(image: &str, start: i64) -> ProcInfo {
        ProcInfo {
            start,
            image: image.into(),
        }
    }

    /// The machine as it is while the PC runs: the wrapper and the daemon of the record, and an innocent `stonewave` that is not ours.
    fn running(fake: &Fake) {
        let mut p = fake.procs.borrow_mut();
        p.push((4242, proc("powershell", 133_000_000_000_000_000)));
        p.push((4343, proc("stonewave", 133_000_000_000_000_001)));
        p.push((5000, proc("stonewave", 133_900_000_000_000_000)));
    }

    fn go(pc: &Pc, exec: &Fake, yes: bool, dry: bool, lang: Lang) -> (Outcome, String) {
        let exe = Path::new("C:\\Program Files\\stonewave\\stonewave.exe");
        let mut term = Term::capture();
        let host = Host {
            name: "office-pc".into(),
            os: "Windows 11".into(),
            user: "ada".into(),
        };
        let out = revoke_with(
            &mut term,
            &host,
            dry,
            yes,
            lang,
            &Env {
                layout: &pc.layout,
                exec,
                task: TASK_NAME,
                exe,
                wait: Duration::ZERO,
            },
        )
        .unwrap();
        (out, term.shown())
    }

    fn audit_events(pc: &Pc) -> Vec<(String, String)> {
        fs::read_to_string(pc.layout.logs.join("audit.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|l| {
                let v: serde_json::Value = serde_json::from_str(l).unwrap();
                (
                    v["event"].as_str().unwrap().to_owned(),
                    v["result"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    }

    #[test]
    fn the_whole_flow_writes_the_marker_first_and_ends_only_the_recorded_processes() {
        let p = pc(true, true);
        let marker = p.layout.revoked();
        let seen = Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
        let (m, s) = (marker.clone(), seen.clone());
        let exec = Fake::new(&[]).with(move |prog, args| {
            if prog == "schtasks" && args[0] == "/End" {
                // by the time the task is ended, the marker is on disk
                assert!(m.is_file(), "the marker comes first");
                s.borrow_mut().push("end".into());
            }
            if prog == "schtasks" && args[0] == "/Delete" {
                assert!(m.is_file());
                s.borrow_mut().push("delete".into());
            }
            None
        });
        running(&exec);
        let (out, text) = go(&p, &exec, true, false, Lang::De);
        assert!(matches!(out, Outcome::Done), "{text}");
        assert_eq!(*seen.borrow(), ["end", "delete"]);
        // the child first, then the wrapper; the innocent process is never touched
        assert_eq!(*exec.ended.borrow(), [4343, 4242]);
        assert!(exec.procs.borrow().iter().any(|(id, _)| *id == 5000));
        let lines = exec.lines();
        assert!(
            lines
                .iter()
                .all(|l| !l.contains("taskkill") && !l.contains("Stop-Process")),
            "{lines:?}"
        );
        for l in lines.iter().filter(|l| {
            l.starts_with("schtasks /End")
                || l.starts_with("schtasks /Delete")
                || l.starts_with("schtasks /Query")
        }) {
            assert!(l.contains("/TN Stonewave-PC"), "{l}");
        }
        // the order of the steps in the audit log is the order of the work
        assert_eq!(
            audit_events(&p),
            [
                ("revoke.marker".to_owned(), "ok".to_owned()),
                ("revoke.task_end".into(), "ok".into()),
                ("revoke.stop_processes".into(), "ok".into()),
                ("revoke.task_delete".into(), "ok".into()),
                ("revoke.state".into(), "ok".into()),
            ]
        );
        // what is left: the key and the identity, the audit log; the marker and the state say "by you"
        assert!(p.layout.server.join("server.key").is_file());
        assert!(p.layout.server.join("server.json").is_file());
        assert!(pc_service::is_stopped_by_user(&p.layout));
        let note =
            pc_service::TunnelNote::parse(&fs::read_to_string(p.layout.tunnel()).unwrap()).unwrap();
        assert!(note.is_stopped_by_user(), "{note:?}");
        assert!(
            !p.layout.pids().exists(),
            "the record is gone with the processes"
        );
        // the screen
        for t in [
            "Diesen PC von Wave trennen?",
            "✓ Sperre",
            "✓ Aufgabe beenden",
            "✓ Hintergrundteil",
            "✓ Aufgabe entfernen",
            "✓ Zustand",
            "Der PC ist getrennt. Er bleibt es, bis du `stonewave connect` startest.",
            "Der Schlüssel bleibt auf diesem PC",
        ] {
            assert!(text.contains(t), "{t}: {text}");
        }
        assert!(!text.contains('✗'), "{text}");
        assert!(!text.contains("SECRET"));
        // the audit log holds no secret
        let log = fs::read_to_string(p.layout.logs.join("audit.jsonl")).unwrap();
        assert!(!log.contains("SECRET") && !log.contains("wak_"));
    }

    #[test]
    fn the_screen_is_english_with_lang_en() {
        let p = pc(true, true);
        let exec = Fake::new(&[]);
        running(&exec);
        let (out, text) = go(&p, &exec, true, false, Lang::En);
        assert!(matches!(out, Outcome::Done), "{text}");
        for t in [
            "Disconnect this PC from Wave?",
            "✓ End task",
            "✓ Remove task",
            "The PC is disconnected. It stays so until you run `stonewave connect`.",
            "Wave was not asked",
        ] {
            assert!(text.contains(t), "{t}: {text}");
        }
        for de in ["Aufgabe", "Der PC", "getrennt", "Schlüssel"] {
            assert!(!text.contains(de), "{de}: {text}");
        }
    }

    #[test]
    fn nothing_there_is_a_calm_exit_0_and_changes_nothing() {
        let p = pc(false, false);
        let exec = Fake::new(&[]).with(|prog, args| {
            (prog == "schtasks" && args[0] == "/Query")
                .then(|| failed("ERROR: The system cannot find the file specified."))
        });
        let (out, text) = go(&p, &exec, true, false, Lang::De);
        assert!(matches!(out, Outcome::Done), "{text}");
        assert!(text.contains("Es gibt nichts zu trennen."), "{text}");
        assert!(!text.contains('✗') && !text.contains("trennen?"), "{text}");
        assert_eq!(exec.lines(), ["schtasks /Query /TN Stonewave-PC"]);
        assert!(!p.layout.revoked().exists() && !p.layout.tunnel().exists());
        assert!(audit_events(&p).is_empty());
    }

    #[test]
    fn a_pc_that_is_off_already_says_so_and_does_nothing() {
        let p = pc(true, false);
        pc_service::mark_stopped_by_user(&p.layout, 5).unwrap();
        let exec = Fake::new(&[]).with(|prog, args| {
            (prog == "schtasks" && args[0] == "/Query").then(|| failed("ERROR: not found"))
        });
        let (out, text) = go(&p, &exec, false, false, Lang::De);
        assert!(matches!(out, Outcome::Done), "{text}");
        assert!(text.contains("schon von dir getrennt"), "{text}");
        assert_eq!(exec.lines().len(), 1);
    }

    #[test]
    fn a_process_that_is_still_alive_after_the_wait_is_exit_1_with_a_clear_line() {
        let p = pc(true, true);
        let exec = Fake::new(&[])
            .with(|prog, _| (prog == "powershell").then(|| ok_out("wrapper=alive child=gone")));
        running(&exec);
        let (out, text) = go(&p, &exec, true, false, Lang::De);
        assert!(matches!(out, Outcome::Failed), "{text}");
        assert!(text.contains("✗ Hintergrundteil"), "{text}");
        assert!(text.contains("Ein Prozess läuft noch"), "{text}");
        assert!(text.contains("Nicht ganz getrennt"), "{text}");
        assert!(!text.contains("Der PC ist getrennt."), "{text}");
        // the other steps still ran, the failure is in the audit log
        assert!(pc_service::is_stopped_by_user(&p.layout));
        let events = audit_events(&p);
        assert!(events.contains(&("revoke.stop_processes".into(), "attention".into())));
        assert!(events.contains(&("revoke.task_delete".into(), "ok".into())));
    }

    #[test]
    fn a_process_that_cannot_be_ended_and_a_task_that_cannot_be_deleted_are_exit_1() {
        let p = pc(true, true);
        let exec = Fake::new(&[]).with(|prog, args| {
            (prog == "schtasks" && args[0] == "/Delete").then(|| failed("ERROR: Access is denied."))
        });
        running(&exec);
        exec.fail_end.borrow_mut().push(4343);
        let (out, text) = go(&p, &exec, true, false, Lang::En);
        assert!(matches!(out, Outcome::Failed), "{text}");
        assert!(text.contains("✗ Background part"), "{text}");
        assert!(text.contains("✗ Remove task"), "{text}");
        assert!(text.contains("Not fully disconnected"), "{text}");
    }

    #[test]
    fn a_dry_run_and_a_no_change_nothing() {
        let p = pc(true, true);
        let exec = Fake::new(&[]);
        running(&exec);
        let (out, text) = go(&p, &exec, true, true, Lang::De);
        assert!(matches!(out, Outcome::Done), "{text}");
        assert!(
            text.contains("Probelauf: Es wurde nichts geändert."),
            "{text}"
        );
        // no terminal and no --yes: the answer is no
        let (out, text) = go(&p, &exec, false, false, Lang::De);
        assert!(matches!(out, Outcome::Declined), "{text}");
        assert!(text.contains("Es wurde nichts geändert."), "{text}");
        assert!(!p.layout.revoked().exists());
        assert!(exec.ended.borrow().is_empty());
        assert!(
            exec.lines()
                .iter()
                .all(|l| !l.contains("/End") && !l.contains("/Delete"))
        );
        assert!(p.layout.pids().is_file());
    }

    #[test]
    fn wave_s_own_block_stays_and_a_stale_record_is_left_alone() {
        let p = pc(true, true);
        pc_service::mark_revoked(&p.layout, 7).unwrap();
        let exec = Fake::new(&[]);
        // the ids belong to other programs now (start times differ): nothing may be ended
        exec.procs
            .borrow_mut()
            .push((4343, proc("stonewave", 133_999_000_000_000_000)));
        exec.procs
            .borrow_mut()
            .push((4242, proc("explorer", 133_000_000_000_000_000)));
        let (out, text) = go(&p, &exec, true, false, Lang::En);
        assert!(matches!(out, Outcome::Done), "{text}");
        assert!(exec.ended.borrow().is_empty(), "{:?}", exec.ended);
        let marker = fs::read_to_string(p.layout.revoked()).unwrap();
        assert!(marker.starts_with("Wave cut this PC off"), "{marker}");
        assert!(!pc_service::is_stopped_by_user(&p.layout));
        assert!(
            !p.layout.tunnel().exists(),
            "Wave's cut-off is not rewritten as the user's"
        );
    }

    #[test]
    fn the_wrapper_cannot_restart_the_daemon_after_the_marker() {
        // the wrapper stops when the marker file is there (pc_service tests the script text); revoke writes that very file
        let p = pc(true, false);
        pc_service::mark_stopped_by_user(&p.layout, 1).unwrap();
        assert!(pc_service::is_revoked(&p.layout));
        assert!(
            fs::read_to_string(p.layout.revoked())
                .unwrap()
                .contains("stonewave connect")
        );
    }

    /// The one test that revokes a real task: under a name of its own (never `Stonewave-PC`), with a stand-in program, and the task is
    /// deleted again at the end, also when the test fails. Run by hand:
    /// `cargo test --bin=stonewave windows_real_revoke_round_trip -- --ignored`.
    #[cfg(windows)]
    #[test]
    #[ignore = "creates and removes a scheduled task under a unique test name on this machine"]
    fn windows_real_revoke_round_trip() {
        use crate::agent::exec::System;
        use crate::agent::key::Acl;

        struct Cleanup(String);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = System.run("schtasks", &run_args(&["/Delete", "/TN", &self.0, "/F"]));
            }
        }

        let name = format!("StonewaveTest-PC-{}", std::process::id());
        assert_ne!(name, TASK_NAME);
        let _cleanup = Cleanup(name.clone());
        let p = pc(true, false);
        let exe = p.layout.server.join("fake-stonewave.cmd");
        fs::write(&exe, "@echo off\r\nping -n 30 127.0.0.1 > nul\r\n").unwrap();
        let user = crate::agent::dirs::Dirs::system().unwrap().win_user;
        pc_service::install(
            &pc_service::Request {
                exe: &exe,
                layout: &p.layout,
                user: &user,
                task: &name,
                exec: &System,
                lang: Lang::En,
            },
            &Acl {
                exec: &System,
                user: &user,
            },
        )
        .expect("a task of this user can be made and started");
        // give the wrapper a moment to write its record
        let end = Instant::now() + Duration::from_secs(20);
        while !p.layout.pids().exists() {
            assert!(Instant::now() < end, "the wrapper wrote no record");
            std::thread::sleep(Duration::from_millis(200));
        }
        let mut term = Term::capture();
        let host = Host {
            name: "test-pc".into(),
            os: "Windows".into(),
            user: "test".into(),
        };
        let out = revoke_with(
            &mut term,
            &host,
            false,
            true,
            Lang::En,
            &Env {
                layout: &p.layout,
                exec: &System,
                task: &name,
                // the stand-in runs under `cmd`: that is the program name the record is checked against here
                exe: Path::new("cmd.exe"),
                wait: WAIT_GONE,
            },
        )
        .unwrap();
        let shown = term.shown();
        println!("{shown}");
        let q = System
            .run("schtasks", &run_args(&["/Query", "/TN", &name]))
            .unwrap();
        assert!(!q.ok, "the task is gone");
        assert!(pc_service::is_stopped_by_user(&p.layout));
        assert!(matches!(out, Outcome::Done), "{shown}");
    }
}
