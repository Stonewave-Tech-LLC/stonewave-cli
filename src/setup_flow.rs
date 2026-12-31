//! The screens of `stonewave setup` and `stonewave revoke`: the plan first, then (after a yes) the work.
//!
//! The logic is in [`crate::setup`]; this file only shows it. Without a terminal to ask, every question is
//! answered no, so a script has to say `--yes` on purpose. German is the default, `--lang en` gives English. The log files and the
//! audit log that setup and revoke write are English in both.

use crate::banner;
use crate::doctor;
use crate::flow::{Host, Outcome as FlowOutcome, ask_default_no, ask_in};
use crate::lang::Lang;
use crate::realsys::RealSys;
use crate::setup::{self, Config, Outcome, StepReport, Sys, TrustKey};
use crate::style::{ColorMode, pal};
use crate::term::{Input, Result, Term};
use crate::ui::{DETAIL, INDENT};

pub struct SetupArgs {
    pub dry_run: bool,
    pub yes: bool,
    /// `--own-logs`: say yes to the optional own-logs step without asking (`--yes` alone never does).
    pub own_logs: bool,
    /// `--no-agent-ssh` / `--agent-ssh`, see [`Config::agent_ssh`].
    pub agent_ssh: Option<bool>,
    pub trust_files: Vec<String>,
}

/// What the optional own-logs step means, in plain words (shown with its plan).
fn own_logs_text(lang: Lang) -> [&'static str; 3] {
    match lang {
        Lang::De => [
            "Der Stonewave-Dienst und der SSH-Zugang der Agenten schreiben dann in diese Dateien statt ins Journal; `stonewave server logs` zeigt die Dateien (mit sudo).",
            "Nur root und die Gruppe des Agenten-Benutzers können diese Dateien lesen; das Journal und andere Dienste bleiben für den Agenten verschlossen.",
            "`sudo stonewave revoke` nimmt das Leserecht wieder weg; die Dateien bleiben.",
        ],
        Lang::En => [
            "The daemon and the agent sshd then write to these files instead of the journal; `stonewave server logs` shows the files (with sudo).",
            "Only root and the agent user's group can read those files; the journal and other services stay closed to the agent.",
            "`sudo stonewave revoke` takes the read right back; the files stay.",
        ],
    }
}

pub(crate) fn row(m: ColorMode, r: &StepReport, dry: bool, lang: Lang) -> Vec<String> {
    let width = lang.pick(26, 15);
    let name = format!("{:<width$}", setup::step_name(lang, r.name));
    match &r.outcome {
        Outcome::Kept(text) => vec![format!(
            "{DETAIL}{} {}{}",
            m.fg_bold(pal::GREEN, "✓"),
            name,
            m.fg(pal::GREY, text)
        )],
        Outcome::Attention(text) => vec![format!(
            "{DETAIL}{} {}{}",
            m.fg_bold(pal::RED, "✗"),
            name,
            m.fg(pal::RED, text)
        )],
        Outcome::Changed(changes) => {
            let (icon, word) = if dry {
                (
                    m.fg_bold(pal::AMBER, "◆"),
                    lang.pick("würde ändern", "would change"),
                )
            } else {
                (m.fg_bold(pal::GREEN, "✓"), lang.pick("geändert", "changed"))
            };
            let mut lines = vec![format!("{DETAIL}{icon} {name}{}", m.fg(pal::GREY, word))];
            for c in changes {
                lines.push(format!(
                    "{DETAIL}    {}",
                    m.fg(pal::GREY, &format!("· {}", c.0))
                ));
            }
            lines
        }
    }
}

fn show(term: &mut Term, reports: &[StepReport], dry: bool, lang: Lang) {
    let m = term.mode();
    for r in reports {
        for line in row(m, r, dry, lang) {
            term.line(&line);
        }
    }
}

/// Why a file could not be read, in a few German words (the system's own words are English).
fn read_error_de(e: &std::io::Error) -> &'static str {
    match e.kind() {
        std::io::ErrorKind::NotFound => "die Datei gibt es nicht",
        std::io::ErrorKind::PermissionDenied => "keine Berechtigung",
        _ => "sie ließ sich nicht lesen",
    }
}

pub(crate) fn load_trust(
    term: &mut Term,
    files: &[String],
    lang: Lang,
) -> std::result::Result<Vec<TrustKey>, ()> {
    let m = term.mode();
    let mut keys = Vec::new();
    for f in files {
        let text = match std::fs::read_to_string(f) {
            Ok(t) => t,
            Err(e) => {
                term.line(&format!(
                    "{INDENT}{}",
                    m.fg(
                        pal::RED,
                        &lang.pick(
                            format!("{f} lässt sich nicht lesen: {}", read_error_de(&e)),
                            format!("cannot read {f}: {e}"),
                        )
                    )
                ));
                return Err(());
            }
        };
        match setup::parse_trust_file(&text, lang) {
            Ok(k) => keys.extend(k),
            Err(e) => {
                term.line(&format!("{INDENT}{}", m.fg(pal::RED, &format!("{f}: {e}"))));
                return Err(());
            }
        }
    }
    Ok(keys)
}

fn needs_root(term: &mut Term, what: &str, lang: Lang) {
    let m = term.mode();
    term.line(&format!(
        "{INDENT}{}",
        m.fg(
            pal::RED,
            &lang.pick(
                format!(
                    "{what} ändert diesen Server und braucht root. Starte es mit sudo oder füge --dry-run hinzu, um nur zu schauen."
                ),
                format!(
                    "{what} changes this server and needs root. Run it with sudo, or add --dry-run to only look."
                )
            )
        )
    ));
}

fn no_terminal(term: &mut Term, lang: Lang) {
    if term.caps.input == Input::None {
        let m = term.mode();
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
}

pub fn setup(term: &mut Term, host: &Host, args: &SetupArgs, lang: Lang) -> Result<FlowOutcome> {
    let m = term.mode();
    term.blank();
    term.line(&banner::compact(m, &host.name));
    term.blank();
    let Ok(trust) = load_trust(term, &args.trust_files, lang) else {
        return Ok(FlowOutcome::Failed);
    };
    let sys = RealSys;
    if !args.dry_run && sys.euid() != 0 {
        needs_root(term, "setup", lang);
        return Ok(FlowOutcome::Declined);
    }
    let cfg = Config {
        lang,
        version: crate::VERSION,
        trust,
        restart_daemon: false,
        agent_ssh: args.agent_ssh,
    };
    let checks = doctor::run_all(&doctor::SYSTEM);

    // The plan: reads only.
    let plan = match setup::run_steps(&sys, true, &cfg, &checks, |_| {}) {
        Ok(p) => p,
        Err((_, e)) => {
            term.line(&format!("{INDENT}{}", m.fg(pal::RED, &e)));
            return Ok(FlowOutcome::Failed);
        }
    };
    term.line(&format!(
        "{INDENT}{}",
        m.bold(if args.dry_run {
            lang.pick("Plan (Probelauf mit --dry-run)", "Plan (dry run)")
        } else {
            "Plan"
        })
    ));
    show(term, &plan, true, lang);
    term.blank();
    if plan
        .iter()
        .any(|r| matches!(r.outcome, Outcome::Attention(_)))
    {
        // closing the agent SSH does not wait for an unrelated thing: it is the first thing the run does
        let close_anyway = args.agent_ssh == Some(false) && !args.dry_run;
        term.line(&format!(
            "{INDENT}{}",
            m.fg(
                pal::RED,
                if close_anyway {
                    lang.pick(
                        "Etwas muss angesehen werden. Der SSH-Zugang der Agenten wird trotzdem zuerst geschlossen.",
                        "Something needs a look. The agent SSH is closed first all the same."
                    )
                } else {
                    lang.pick(
                        "Zuerst muss etwas angesehen werden. Es wurde nichts geändert.",
                        "Something needs a look first. Nothing was changed."
                    )
                }
            )
        ));
        if !close_anyway {
            term.flush()?;
            return Ok(FlowOutcome::Failed);
        }
    }
    // The optional step: shown with the plan, a question with *no* as the answer. Already in place: kept up to date, no question.
    let own_logs_on = setup::own_logs_enabled(&sys);
    let agent_ssh = args
        .agent_ssh
        .unwrap_or_else(|| !sys.exists(setup::NO_AGENT_SSH));
    let own_logs_plan = if own_logs_on || !agent_ssh {
        None
    } else {
        match setup::own_logs(&sys, true, true, lang) {
            Ok(r) => Some(r),
            Err(e) => {
                term.line(&format!("{INDENT}{}", m.fg(pal::RED, &e)));
                return Ok(FlowOutcome::Failed);
            }
        }
    };
    if let Some(r) = &own_logs_plan {
        term.line(&format!(
            "{INDENT}{}",
            m.bold(lang.pick(
                "Freiwillig: Der Agent darf die Logs unseres eigenen Dienstes lesen",
                "Optional: let the agent read the logs of our own service"
            ))
        ));
        show(term, std::slice::from_ref(r), true, lang);
        for text in own_logs_text(lang) {
            term.line(&format!("{DETAIL}{}", m.fg(pal::GREY, text)));
        }
        if args.yes && !args.own_logs {
            term.line(&format!(
                "{DETAIL}{}",
                m.fg(
                    pal::GREY,
                    lang.pick(
                        "Eigene Log-Dateien: aus (mit --own-logs einschalten)",
                        "Own log files: off (switch on with --own-logs)"
                    )
                )
            ));
        }
        term.blank();
    }
    if args.dry_run {
        term.line(&format!(
            "{INDENT}{}",
            m.fg(
                pal::GREY,
                lang.pick(
                    "Probelauf: Es wurde nichts geändert. Starte ohne --dry-run, um es einzurichten.",
                    "Dry run: nothing was changed. Run without --dry-run to set it up."
                )
            )
        ));
        term.flush()?;
        return Ok(FlowOutcome::Done);
    }
    if setup::has_changes(&plan) && !args.yes {
        term.line(&format!(
            "{DETAIL}{}",
            m.fg(
                pal::GREY,
                lang.pick(
                    "Setup ändert nur, was oben steht, und lässt, was schon richtig ist, wie es ist.",
                    "Setup only changes what is listed above and keeps what is already in place."
                )
            )
        ));
        if !ask_in(term, lang.pick("Das einrichten?", "Set this up?"), lang)? {
            term.line(&format!(
                "{INDENT}{}",
                m.fg(
                    pal::GREY,
                    lang.pick("Es wurde nichts geändert.", "Nothing was changed.")
                )
            ));
            no_terminal(term, lang);
            term.flush()?;
            return Ok(FlowOutcome::Declined);
        }
        term.blank();
    }
    // Only an answer of yes (or --own-logs) turns it on; Enter, n, no terminal and --yes alone leave it off. With --yes nothing is asked.
    let want_own_logs = decide_own_logs(
        own_logs_on,
        args.own_logs,
        args.yes,
        own_logs_plan.is_some(),
        || {
            ask_default_no(
                term,
                lang.pick(
                    "Soll der Agent diese Logs lesen?",
                    "Let the agent read these logs?",
                ),
                lang,
            )
        },
    )?;

    match setup::run_steps(&sys, false, &cfg, &checks, |_| {}) {
        Ok(mut done) => {
            match setup::own_logs(&sys, false, want_own_logs, lang) {
                Ok(r) => done.push(r),
                Err(e) => {
                    show(term, &done, false, lang);
                    term.line(&format!(
                        "{INDENT}{}",
                        m.fg(
                            pal::RED,
                            &lang.pick(
                                format!("Eigene Logs: {e}. Starte setup noch einmal."),
                                format!("Own logs: {e}. Run setup again.")
                            )
                        )
                    ));
                    term.flush()?;
                    return Ok(FlowOutcome::Failed);
                }
            }
            term.line(&format!("{INDENT}{}", m.bold("Setup")));
            show(term, &done, false, lang);
            term.blank();
            if done
                .iter()
                .any(|r| matches!(r.outcome, Outcome::Attention(_)))
            {
                term.line(&format!(
                    "{INDENT}{}",
                    m.fg(
                        pal::RED,
                        lang.pick(
                            "Eingerichtet, aber oben braucht etwas einen Blick (ein rotes Kreuz). Behebe es und starte setup noch einmal.",
                            "Set up, but something above needs a look (a red cross). Fix it and run setup again."
                        )
                    )
                ));
                term.flush()?;
                return Ok(FlowOutcome::Failed);
            }
            term.line(&format!(
                "{INDENT}{}",
                m.fg_bold(
                    pal::GREEN,
                    lang.pick(
                        "Fertig. Du kannst es jederzeit noch einmal starten: Was schon stimmt, wird nicht angefasst.",
                        "Done. Run it again any time: it changes nothing that is already right."
                    )
                )
            ));
            term.flush()?;
            Ok(FlowOutcome::Done)
        }
        Err((done, e)) => {
            show(term, &done, false, lang);
            term.blank();
            term.line(&format!(
                "{INDENT}{}",
                m.fg(
                    pal::RED,
                    &lang.pick(
                        format!("Angehalten: {e}. Was gelaufen ist, bleibt bestehen; setup noch einmal zu starten ist sicher."),
                        format!("Stopped: {e}. What ran is in place; running setup again is safe.")
                    )
                )
            ));
            term.flush()?;
            Ok(FlowOutcome::Failed)
        }
    }
}

pub fn revoke(
    term: &mut Term,
    host: &Host,
    dry_run: bool,
    yes: bool,
    device: Option<&str>,
    lang: Lang,
) -> Result<FlowOutcome> {
    let m = term.mode();
    term.blank();
    term.line(&banner::compact(m, &host.name));
    term.blank();
    let sys = RealSys;
    if !dry_run && sys.euid() != 0 {
        needs_root(term, "revoke", lang);
        return Ok(FlowOutcome::Declined);
    }
    let plan = match setup::revoke(&sys, true, device, lang) {
        Ok(p) => p,
        Err(e) => {
            term.line(&format!("{INDENT}{}", m.fg(pal::RED, &e)));
            return Ok(FlowOutcome::Failed);
        }
    };
    let title = match (device, lang) {
        (Some(d), Lang::De) => format!("Das Admin-Gerät „{d}“ widerrufen?"),
        (None, Lang::De) => format!("Allen Zugang für Agenten auf {} widerrufen?", host.name),
        (Some(d), Lang::En) => format!("Revoke the admin device \"{d}\"?"),
        (None, Lang::En) => format!("Revoke all agent access on {}?", host.name),
    };
    term.line(&format!(
        "{INDENT}{} {}",
        m.fg_bold(pal::AMBER, "◆"),
        m.bold(&title)
    ));
    show(term, &plan, true, lang);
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
        return Ok(FlowOutcome::Done);
    }
    let looks = setup::needs_a_look;
    if !setup::has_changes(&plan) && !looks(&plan) {
        term.line(&format!(
            "{INDENT}{}",
            m.fg(
                pal::GREY,
                lang.pick(
                    "Es gibt nichts zu widerrufen: Alles ist schon geschlossen.",
                    "Nothing to revoke: it is already closed."
                )
            )
        ));
        term.flush()?;
        return Ok(FlowOutcome::Done);
    }
    if !yes && !ask_in(term, lang.pick("Widerrufen?", "Revoke?"), lang)? {
        term.line(&format!(
            "{INDENT}{}",
            m.fg(
                pal::GREY,
                lang.pick("Es wurde nichts geändert.", "Nothing was changed.")
            )
        ));
        no_terminal(term, lang);
        term.flush()?;
        return Ok(FlowOutcome::Declined);
    }
    match setup::revoke(&sys, false, device, lang) {
        Ok(done) => {
            show(term, &done, false, lang);
            term.blank();
            if looks(&done) {
                // Not "revoked": a step above could not finish (a red cross). Say so and fail, so a script sees it.
                term.line(&format!(
                    "{INDENT}{}",
                    m.fg_bold(
                        pal::RED,
                        lang.pick(
                            "Nicht ganz widerrufen: Ein Schritt oben braucht einen Blick. Behebe es und starte `sudo stonewave revoke` noch einmal.",
                            "Not fully revoked: a step above needs a look. Fix it and run `sudo stonewave revoke` again."
                        )
                    )
                ));
                term.flush()?;
                return Ok(FlowOutcome::Failed);
            }
            term.line(&format!(
                "{INDENT}{}",
                m.fg_bold(
                    pal::GREEN,
                    lang.pick(
                        "Der Zugang für Agenten ist widerrufen. Das Protokoll bleibt.",
                        "Agent access revoked. The audit log stays."
                    )
                )
            ));
            if device.is_none() {
                term.line(&format!(
                    "{INDENT}{}  {}",
                    m.fg(pal::CYAN, "sudo stonewave setup"),
                    m.fg(pal::GREY, lang.pick("öffnet ihn wieder", "opens it again"))
                ));
            }
            term.flush()?;
            Ok(FlowOutcome::Done)
        }
        Err(e) => {
            term.line(&format!(
                "{INDENT}{}",
                m.fg(
                    pal::RED,
                    &lang.pick(
                        format!("Widerruf angehalten: {e}. Starte ihn noch einmal."),
                        format!("Revoke stopped: {e}. Run it again.")
                    )
                )
            ));
            term.flush()?;
            Ok(FlowOutcome::Failed)
        }
    }
}

/// Whether the optional own-logs step is switched on: already in place, `--own-logs`, or a yes to the question. With `--yes` (and no
/// `--own-logs`) nothing is asked and the answer is no.
fn decide_own_logs(
    in_place: bool,
    flag: bool,
    yes: bool,
    offered: bool,
    ask: impl FnOnce() -> Result<bool>,
) -> Result<bool> {
    if in_place || flag {
        return Ok(true);
    }
    if !offered || yes {
        return Ok(false);
    }
    ask()
}

#[cfg(test)]
mod own_logs_tests {
    use super::*;

    #[test]
    fn yes_alone_never_asks_and_never_turns_the_step_on() {
        let never = || -> Result<bool> { panic!("asked") };
        assert!(!decide_own_logs(false, false, true, true, never).unwrap());
        assert!(decide_own_logs(false, true, true, true, never).unwrap());
        assert!(decide_own_logs(true, false, true, false, never).unwrap());
        // without --yes it asks, and the answer decides
        assert!(decide_own_logs(false, false, false, true, || Ok(true)).unwrap());
        assert!(!decide_own_logs(false, false, false, true, || Ok(false)).unwrap());
        // nothing offered, nothing asked
        assert!(!decide_own_logs(false, false, false, false, never).unwrap());
    }
}
