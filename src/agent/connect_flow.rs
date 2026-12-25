//! `stonewave agent connect`: sign in with a device code, get the agent key from Wave, keep it in a private file, tell the engine
//! about Wave (without the key) and, if wanted, start the wake service.
//!
//! The order matters. Everything that could stop the run for a boring reason (no program for the engine, no Wave address, no
//! writable folder, no answer to the question about the service) happens before the key is made. After that the key goes into its
//! file first, and every later step reports on its own: a failed step never loses the key, and `disconnect` knows what exists.

use std::path::PathBuf;
use std::time::Duration;

use super::Ctx;
use super::agent_mode::key_agent_id;
use super::dirs::{Dirs, Os};
use super::engine::{self, Engine, Entry, Registered};
use super::key::{Acl, check_writable, ensure_private_dir, read_key_file, write_private_file};
use super::manage;
use super::pending::{self, Pending};
use super::report::Report;
use super::signin::account_sentence;
use super::state::{self, EntryRec, State};
use super::station;
use super::station_run;
use super::timefmt;
use super::tui::profile::Profile;
use super::ui::Ui;
use super::wave::{self, MintRequest, WaveError};
use crate::connect::{
    Account, Approved, ConnectError, Http, MAX_FAILURES, Pace, Poll, Purpose, Started, Wait,
    Waited, Want,
};
use crate::flow::Outcome;
use crate::lang::Lang;
use crate::term::Result;

pub struct ConnectOpts {
    pub engine: Option<Engine>,
    pub company: Option<String>,
    pub name: Option<String>,
    pub no_station: bool,
    pub yes: bool,
    pub account: Account,
    /// `--wave` or `STONEWAVE_WAVE_URL`, not yet parsed.
    pub wave: Option<String>,
    /// `--no-browser`: only show the link and the code.
    pub no_browser: bool,
    /// `--link`: the one-time link from Wave. The request is bound to the agent the link was made for, and confirmed in Wave.
    pub link: Option<String>,
    /// Reads an environment variable (tests replace it).
    pub env: fn(&str) -> Option<String>,
}

/// Which part of `connect` runs. A sandboxed agent sees a command's output only when the command has ended, so it could not show the
/// code while the same command waits: `--start` shows the code and ends, `--finish` fetches what the person confirmed.
pub enum Step {
    Whole,
    Start,
    /// The sign-in `--start` left behind; `left` is how long its code still lives, in seconds.
    Finish {
        started: Started,
        left: u64,
        approved: Option<Box<Approved>>,
    },
}

/// The longest one `--finish` waits for the confirmation before it hands the turn back: sandboxes cut long commands off.
pub const FINISH_WAIT_S: u64 = 40;

/// The longest one `--finish` then waits for Wave to make the key; the confirmed sign-in is kept for the next try.
const FINISH_MINT_WAIT: Duration = Duration::from_secs(15);

/// `agent connect --finish`: everything the sign-in needs was kept by `--start`. `wave_flag` and `account_env` are what was said
/// this time (`--wave` or `STONEWAVE_WAVE_URL`, and `STONEWAVE_ACCOUNT_URL`): they may name the kept addresses again, no others.
pub fn finish(
    ctx: &Ctx<'_>,
    ui: &mut dyn Ui,
    wave_flag: Option<String>,
    account_env: Option<String>,
) -> Result<Outcome> {
    let lang = ctx.lang;
    let path = pending::file(&ctx.dirs.config);
    let nothing = lang.pick("Es wurde nichts geändert.", "Nothing was changed.");
    let again = lang.pick(
        "Starte zuerst `stonewave agent connect --start`.",
        "Run `stonewave agent connect --start` first.",
    );
    let Some(p) = Pending::load(&path) else {
        return stop(
            ui,
            lang.pick("Es wartet keine Anmeldung", "No sign-in is waiting"),
            again,
            nothing,
        );
    };
    let left = u64::try_from(p.expires_at - timefmt::now_secs()).unwrap_or(0);
    let account = match Account::parse(&p.account) {
        Ok(a) if left > 0 => a,
        _ => {
            let _ = std::fs::remove_file(&path);
            ui.report(Report::Expired);
            return stop(
                ui,
                lang.pick("Der Code ist abgelaufen", "The code ran out"),
                again,
                nothing,
            );
        }
    };
    let differs = |what: &str, said: Option<&str>, kept: Option<&str>| {
        let (Some(said), Some(kept)) = (said, kept) else {
            return false;
        };
        let parsed = |raw: &str| Account::parse_as(what, raw).ok();
        !parsed(said)
            .zip(parsed(kept))
            .is_some_and(|(a, b)| a.same_as(&b))
    };
    let other = [
        (
            "--wave / STONEWAVE_WAVE_URL",
            differs("Wave", wave_flag.as_deref(), p.wave.as_deref()),
            p.wave.as_deref(),
        ),
        (
            "STONEWAVE_ACCOUNT_URL",
            differs("account", account_env.as_deref(), Some(&p.account)),
            Some(p.account.as_str()),
        ),
    ];
    if let Some((by, _, Some(kept))) = other.into_iter().find(|(_, differs, _)| *differs) {
        let kept = crate::connect::tame(kept, 120);
        return stop(
            ui,
            lang.pick(
                "Eine andere Adresse als beim Start",
                "Another address than at the start",
            ),
            &lang.pick(
                format!(
                    "`--start` hat {kept} gemerkt. Lass {by} weg und starte `--finish` noch einmal."
                ),
                format!("`--start` kept {kept}. Leave {by} out and run `--finish` again."),
            ),
            lang.pick(
                "Es wurde nichts gesendet und nichts geändert.",
                "Nothing was sent and nothing was changed.",
            ),
        );
    }
    let o = ConnectOpts {
        engine: Some(p.engine),
        company: None,
        name: None,
        no_station: true,
        yes: false,
        account,
        wave: p.wave.or(wave_flag),
        no_browser: true,
        link: None,
        env: real_env,
    };
    let out = connect_step(
        ctx,
        ui,
        &o,
        Step::Finish {
            started: p.started,
            left,
            approved: p.approved.map(Box::new),
        },
    )?;
    if !matches!(out, Outcome::Done) && !path.exists() {
        ui.note(if p.link {
            lang.pick(
                "Neu anfangen: bitte deinen Menschen um eine neue Zeile aus Wave.",
                "To start over: ask your person for a new line from Wave.",
            )
        } else {
            lang.pick(
                "Neu anfangen: stonewave agent connect --start",
                "To start over: stonewave agent connect --start",
            )
        });
        ui.flush()?;
    }
    Ok(out)
}

/// `--finish`: asks at once, then every interval, for at most [`FINISH_WAIT_S`]. `None`: not confirmed yet. Unlike the wait of a
/// plain `connect`, running out of this time is not the same as the account saying the code is used up.
fn poll_a_while(
    http: &dyn Http,
    account: &Account,
    started: &Started,
    pace: &mut dyn Pace,
) -> Result<std::result::Result<Option<Waited>, ConnectError>> {
    let budget = Duration::from_secs(started.expires_in.min(FINISH_WAIT_S));
    let mut interval = Duration::from_secs(started.interval);
    let mut failures = 0;
    let end = |end, approved| Ok(Ok(Some(Waited { end, approved })));
    loop {
        match crate::connect::poll_once_as(http, account, &started.device_code, Purpose::Agent) {
            Ok(Poll::Pending) => failures = 0,
            Ok(Poll::SlowDown(s)) => {
                failures = 0;
                interval = Duration::from_secs(s).max(interval);
            }
            Ok(Poll::Approved(a)) => return end(Wait::Approved, Some(a)),
            Ok(Poll::Denied) => return end(Wait::Denied, None),
            Ok(Poll::Expired) => return end(Wait::Expired, None),
            Err(ConnectError::Network(m)) => {
                failures += 1;
                if failures >= MAX_FAILURES {
                    return Ok(Err(ConnectError::Network(m)));
                }
            }
            Err(e) => return Ok(Err(e)),
        }
        let next = pace.elapsed() + interval;
        if next >= budget {
            return Ok(Ok(None));
        }
        while pace.elapsed() < next {
            pace.tick(budget.saturating_sub(pace.elapsed()))?;
        }
    }
}

pub fn real_env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

fn mmss(d: Duration) -> String {
    format!("{}:{:02}", d.as_secs() / 60, d.as_secs() % 60)
}

/// Opens the link in the person's browser, if there is one to open: not on a server over ssh with no display. The link is made from the
/// account's own address here, never run through a shell.
fn open_browser(ctx: &Ctx<'_>, o: &ConnectOpts, url: &str) -> bool {
    open_link(ctx, o.no_browser, o.env, url)
}

/// [`open_browser`] for the commands that have no [`ConnectOpts`] (`stonewave login`).
pub(super) fn open_link(
    ctx: &Ctx<'_>,
    no_browser: bool,
    env: fn(&str) -> Option<String>,
    url: &str,
) -> bool {
    if no_browser || !url.starts_with("https://") && !url.starts_with("http://127.0.0.1") {
        return false;
    }
    let (program, args): (&str, Vec<String>) = match ctx.dirs.os {
        Os::Mac => ("open", vec![url.to_owned()]),
        Os::Windows => (
            "rundll32",
            vec!["url.dll,FileProtocolHandler".to_owned(), url.to_owned()],
        ),
        Os::Linux => {
            if env("DISPLAY").is_none() && env("WAYLAND_DISPLAY").is_none() {
                return false;
            }
            ("xdg-open", vec![url.to_owned()])
        }
    };
    ctx.exec.start_detached(program, &args).is_ok()
}

/// What the account said went wrong: English keeps the exact words of the account (they help whoever reads a log), German is one plain
/// sentence, the same one the sign-in screens use.
fn account_text(e: &ConnectError, lang: Lang) -> String {
    if lang.is_de() {
        account_sentence(e, lang)
    } else {
        e.to_string()
    }
}

/// What is wrong with an address: the words of the parser in English, one plain sentence in German.
fn address_problem(lang: Lang, e: &ConnectError) -> String {
    match e {
        ConnectError::BadAddress(_) => lang
            .pick(
                "Die Adresse muss mit https:// beginnen und darf danach nur den Namen des Rechners haben (ohne Pfad, ohne @, ohne Leerzeichen).",
                "The address must start with https:// and have only the name of the machine after it (no path, no @, no spaces).",
            )
            .to_owned(),
        other => other.to_string(),
    }
}

fn stop(ui: &mut dyn Ui, what: &str, detail: &str, unchanged: &str) -> Result<Outcome> {
    ui.fail(what);
    if !detail.is_empty() {
        ui.note(detail);
    }
    if !unchanged.is_empty() {
        ui.note(unchanged);
    }
    ui.flush()?;
    Ok(Outcome::Failed)
}

/// Which engine, when `--engine` was not given.
fn choose_engine(
    ctx: &Ctx<'_>,
    ui: &mut dyn Ui,
    yes: bool,
) -> Result<std::result::Result<Engine, String>> {
    let lang = ctx.lang;
    let found = engine::detect(ctx.exec);
    match found.as_slice() {
        [] => {
            ui.note(lang.pick(
                "Weder Claude Code noch Codex noch Grok liegt in deinem PATH: ich richte alles für einen anderen Agenten ein (die Adresse siehst du am Ende).",
                "No Claude Code, Codex or Grok found on your PATH: setting up for another agent (the address is shown at the end).",
            ));
            Ok(Ok(Engine::Other))
        }
        [one] => {
            ui.note(&lang.pick(
                format!("{} gefunden.", one.label()),
                format!("Found {}.", one.label()),
            ));
            Ok(Ok(*one))
        }
        many => {
            let names: Vec<&str> = many.iter().map(|e| e.name()).collect();
            if !yes && ui.can_ask() {
                for e in many {
                    if ui.ask(&lang.pick(
                        format!("{} verbinden?", e.label()),
                        format!("Connect {}?", e.label()),
                    ))? {
                        return Ok(Ok(*e));
                    }
                }
            }
            Ok(Err(lang.pick(
                format!(
                    "Es gibt mehrere Agenten ({}). Sag mit --engine, welchen du willst.",
                    names.join(", ")
                ),
                format!(
                    "Several agents were found ({}). Say which one with --engine.",
                    names.join(", ")
                ),
            )))
        }
    }
}

/// "in 1 day", "in 5 days" (the English words of the key's end date).
fn days_en(d: i64) -> String {
    if d == 1 {
        "1 day".to_owned()
    } else {
        format!("{d} days")
    }
}

pub fn connect(ctx: &Ctx<'_>, ui: &mut dyn Ui, o: &ConnectOpts) -> Result<Outcome> {
    connect_step(ctx, ui, o, Step::Whole)
}

pub fn connect_step(
    ctx: &Ctx<'_>,
    ui: &mut dyn Ui,
    o: &ConnectOpts,
    step: Step,
) -> Result<Outcome> {
    let two_step = !matches!(step, Step::Whole);
    let lang = ctx.lang;
    let nothing = lang.pick("Es wurde nichts geändert.", "Nothing was changed.");
    let acl = Acl {
        exec: ctx.exec,
        user: &ctx.dirs.win_user,
    };
    ui.banner()?;
    ui.kv(
        lang.pick("Rechner", "host"),
        &format!("{} ({})", ctx.host, ctx.os),
    );
    ui.kv(lang.pick("Konto", "to"), &o.account.host_text());
    ui.blank();

    // ---- everything that can be checked before anybody is asked to sign in
    let wave_flag = match o.wave.as_deref().map(|w| Account::parse_as("Wave", w)) {
        Some(Ok(a)) => Some(a),
        Some(Err(e)) => {
            return stop(
                ui,
                lang.pick(
                    "Die Adresse von Wave ist nicht brauchbar",
                    "The Wave address is not usable",
                ),
                &address_problem(lang, &e),
                nothing,
            );
        }
        None => None,
    };
    let mut engine = match o.engine {
        Some(e) => e,
        // a sandboxed agent has nothing to configure: it talks to Wave through `agent inbox` and `agent call`
        None if two_step => Engine::Other,
        None => match choose_engine(ctx, ui, o.yes)? {
            Ok(e) => e,
            Err(m) => {
                return stop(ui, lang.pick("Welcher Agent?", "Which agent?"), &m, nothing);
            }
        },
    };
    let mut program = match engine::locate(engine, ctx.exec, lang) {
        Ok(p) => p,
        Err(m) => {
            return stop(
                ui,
                &lang.pick(
                    format!("{} lässt sich nicht verbinden", engine.label()),
                    format!("Cannot connect {}", engine.label()),
                ),
                &m,
                nothing,
            );
        }
    };

    // ---- sign in
    let http = (ctx.http_for)(&o.account);
    let pending_path = pending::file(&ctx.dirs.config);
    let mut kept_approval = None;
    let (started, resumed) = match step {
        Step::Finish {
            mut started,
            left,
            approved,
        } => {
            started.expires_in = left;
            kept_approval = approved;
            (started, Some(left))
        }
        Step::Whole | Step::Start => {
            let code = match &o.link {
                None => None,
                Some(link) => match crate::connect::link_code(&o.account, link) {
                    Some(c) => Some(c),
                    None => {
                        return stop(
                            ui,
                            lang.pick("Das ist kein Link aus Wave", "This is not a link from Wave"),
                            &lang.pick(
                                format!(
                                    "Er muss mit {} beginnen und so wie in Wave kopiert sein.",
                                    o.account.url("/c/")
                                ),
                                format!(
                                    "It must start with {} and be copied exactly as Wave shows it.",
                                    o.account.url("/c/")
                                ),
                            ),
                            nothing,
                        );
                    }
                },
            };
            let want = Want {
                engine: engine.name().to_owned(),
                agent_name: o.name.clone(),
                company: o.company.clone(),
                link: code,
            };
            let started =
                match crate::connect::start_with(&*http, &o.account, ctx.host, ctx.os, Some(&want))
                {
                    Ok(s) => s,
                    Err(e) => {
                        return stop(
                            ui,
                            lang.pick(
                                "Das Anmelden ließ sich nicht starten",
                                "Could not start the sign-in",
                            ),
                            &account_text(&e, lang),
                            nothing,
                        );
                    }
                };
            (started, None)
        }
    };
    // kept before the code is shown: a code that cannot be finished must not be confirmed
    if two_step && resumed.is_none() {
        let kept = ensure_private_dir(&ctx.dirs.config, &acl).and_then(|()| {
            Pending {
                started: Started {
                    device_code: started.device_code.clone(),
                    user_code: started.user_code.clone(),
                    expires_in: started.expires_in,
                    interval: started.interval,
                    words: started.words.clone(),
                    verification_uri_complete: None,
                },
                expires_at: timefmt::now_secs()
                    .saturating_add(i64::try_from(started.expires_in).unwrap_or(0)),
                account: o.account.base().to_owned(),
                wave: o.wave.clone(),
                engine,
                link: o.link.is_some(),
                approved: None,
            }
            .save(&pending_path, &acl)
        });
        match kept {
            Ok(None) => {}
            Ok(Some(w)) => ui.warn(&w),
            Err(e) => {
                return stop(
                    ui,
                    lang.pick(
                        "Die Anmeldung ließ sich nicht aufbewahren",
                        "Could not keep the sign-in",
                    ),
                    &format!("{}: {e}", pending_path.display()),
                    nothing,
                );
            }
        }
    }
    let mark = ui.mark();
    // with a link the person confirms in Wave: there is no page to open and no code to type
    if o.link.is_some() && resumed.is_none() {
        let words = started.words.join(" · ");
        ui.heading(lang.pick("Die Anfrage ist in Wave", "The request is in Wave"));
        ui.kv(lang.pick("Wörter", "Words"), &words);
        ui.note(&lang.pick(
            format!(
                "Sag deinem Menschen: „Bitte bestätige in Wave, wenn diese vier Wörter stimmen: {words}. Schreib mir danach hier „bestätigt“. Beides innerhalb von {} Minuten.“",
                started.expires_in / 60
            ),
            format!(
                "Tell your person: \"Please confirm in Wave if these four words match: {words}. Then write me 'confirmed' here. Both within {} minutes.\"",
                started.expires_in / 60
            ),
        ));
        ui.note(lang.pick(
            "Damit endet deine Antwort: warte auf diese Nachricht. Bis dahin kein --finish und kein Nachsehen.",
            "End your answer there and wait for it. Until then do not run --finish and do not check again.",
        ));
        ui.note(&lang.pick(
            format!(
                "Erst danach: stonewave agent connect --finish (die Anfrage gilt {} Minuten).",
                started.expires_in / 60
            ),
            format!(
                "Only after that: stonewave agent connect --finish (the request lives {} minutes).",
                started.expires_in / 60
            ),
        ));
        ui.report(Report::Pending {
            words: started.words.to_vec(),
            expires_in: started.expires_in,
            retry_after: started.interval,
            sign_in: None,
        });
        ui.flush()?;
        return Ok(Outcome::Done);
    }
    if resumed.is_none() {
        let (link, prefilled) = started.link(&o.account);
        ui.heading(lang.pick(
            "Im Browser anmelden, um den Agenten zu verbinden",
            "Sign in to connect this agent",
        ));
        ui.kv(
            lang.pick("Seite", "Open"),
            link.trim_start_matches("https://"),
        );
        ui.kv("Code", &started.user_code);
        ui.kv(lang.pick("Wörter", "Words"), &started.words.join(" · "));
        let opened = !two_step && open_browser(ctx, o, &link);
        ui.note(match (opened, prefilled) {
            (true, true) => lang.pick(
                "Dein Browser ist offen, der Code ist schon eingetragen.",
                "Your browser is open, the code is already filled in.",
            ),
            (true, false) => lang.pick(
                "Dein Browser ist offen. Gib dort den Code ein.",
                "Your browser is open. Type the code on the page.",
            ),
            (false, _) => lang.pick(
                "Öffne den Link auf einem beliebigen Gerät mit Browser und gib den Code ein.",
                "Open the link on any device with a browser and type the code.",
            ),
        });
        ui.note(lang.pick(
            "Die Seite zeigt dieselben vier Wörter. Bestätige nur, wenn sie gleich sind und du das selbst gestartet hast.",
            "The page shows the same four words. Confirm only if they match and you started this yourself.",
        ));
        ui.blank();
        ui.flush()?;
    }
    if two_step && resumed.is_none() {
        ui.note(&lang.pick(
            format!(
                "Sag deinem Menschen den Code und die vier Wörter, bitte ihn, dir nach der Bestätigung zu schreiben, und beende damit deine Antwort. Erst danach: stonewave agent connect --finish (der Code gilt {} Minuten).",
                started.expires_in / 60
            ),
            format!(
                "Tell your person the code and the four words, ask them to write you once they have confirmed, and end your answer there. Only then: stonewave agent connect --finish (the code lives {} minutes).",
                started.expires_in / 60
            ),
        ));
        ui.report(Report::Pending {
            words: started.words.to_vec(),
            expires_in: started.expires_in,
            retry_after: started.interval,
            sign_in: Some((started.link(&o.account).0, started.user_code.clone())),
        });
        ui.flush()?;
        return Ok(Outcome::Done);
    }
    let waited = if let Some(a) = kept_approval {
        Ok(Waited {
            end: Wait::Approved,
            approved: Some(*a),
        })
    } else if resumed.is_some() {
        let mut pace = ui.pace();
        match poll_a_while(&*http, &o.account, &started, &mut *pace)? {
            Ok(Some(w)) => Ok(w),
            Ok(None) => {
                let expires_in = started.expires_in.saturating_sub(pace.elapsed().as_secs());
                drop(pace);
                ui.report(Report::Pending {
                    words: started.words.to_vec(),
                    expires_in,
                    retry_after: started.interval,
                    sign_in: None,
                });
                ui.note(lang.pick(
                    "Noch nicht bestätigt. Starte `stonewave agent connect --finish` noch einmal, sobald dein Mensch bestätigt hat.",
                    "Not confirmed yet. Run `stonewave agent connect --finish` again once your person has confirmed.",
                ));
                ui.flush()?;
                return Ok(Outcome::Failed);
            }
            Err(e) => Err(e),
        }
    } else {
        let mut pace = ui.pace();
        crate::connect::wait_for_approval_as(
            &*http,
            &o.account,
            &started,
            &mut *pace,
            Purpose::Agent,
        )?
    };
    ui.finish_wait(mark);
    let waited = match waited {
        Ok(w) => w,
        Err(e) => {
            if resumed.is_some() {
                ui.report(Report::Retry {
                    message: format!("Lost the connection to the account: {e}"),
                    retry_after: started.interval,
                });
            }
            return stop(
                ui,
                lang.pick(
                    "Die Verbindung zum Konto ist abgebrochen",
                    "Lost the connection to the account",
                ),
                &account_text(&e, lang),
                nothing,
            );
        }
    };
    // declined or used up: nothing left to fetch
    if two_step && !matches!(waited.end, Wait::Approved) {
        let _ = std::fs::remove_file(&pending_path);
    }
    match waited.end {
        Wait::Denied => {
            ui.report(Report::Declined);
            ui.fail(lang.pick(
                "Nicht verbunden: Die Anmeldung wurde abgelehnt",
                "Not connected: the sign-in was declined",
            ));
            ui.note(nothing);
            ui.flush()?;
            return Ok(Outcome::Declined);
        }
        Wait::Expired => {
            ui.report(Report::Expired);
            return stop(
                ui,
                lang.pick("Der Code ist abgelaufen", "The code ran out"),
                lang.pick(
                    "Starte `stonewave agent connect` noch einmal, dann bekommst du einen neuen Code.",
                    "Run `stonewave agent connect` again for a new code.",
                ),
                nothing,
            );
        }
        Wait::Approved => {}
    }
    let approved = waited.approved.expect("approved comes with the answer");
    // kept until the key is saved: a command that is cut off now must not cost the person a second confirmation
    if two_step {
        let keep = Pending {
            started: Started {
                device_code: started.device_code.clone(),
                user_code: started.user_code.clone(),
                expires_in: 0,
                interval: started.interval,
                words: started.words.clone(),
                verification_uri_complete: None,
            },
            expires_at: timefmt::now_secs() + pending::APPROVED_KEPT_S,
            account: o.account.base().to_owned(),
            wave: o.wave.clone(),
            engine,
            link: Pending::load(&pending_path).is_some_and(|p| p.link),
            approved: Some(crate::connect::Approved {
                token: approved.token.clone(),
                company: approved.company.clone(),
                company_name: approved.company_name.clone(),
                cli: None,
                agent: approved.agent.clone(),
            }),
        };
        // a resumed one is already there, with the time it was confirmed
        let fresh = Pending::load(&pending_path).is_none_or(|p| p.approved.is_none());
        if fresh && let Err(e) = keep.save(&pending_path, &acl) {
            ui.warn(&format!("{}: {e}", pending_path.display()));
        }
    }
    let grant = approved
        .agent
        .clone()
        .expect("an agent sign-in comes with the agent fields");
    ui.ok(
        lang.pick("Angemeldet", "Signed in"),
        &lang.pick(
            format!(
                "{} · Team {} · {}",
                approved.company_name, grant.team_name, grant.agent_name
            ),
            format!(
                "{} · team {} · {}",
                approved.company_name, grant.team_name, grant.agent_name
            ),
        ),
    );

    // what the person confirmed on the page wins over what the command line suggested
    if let Some(confirmed) = Engine::parse(&grant.engine)
        && confirmed != engine
        && !(two_step && engine == Engine::Other)
    {
        ui.note(&lang.pick(
            format!(
                "Wave hat für diesen Agenten {} eingetragen (auf der Kommandozeile hieß es: {}): ich richte {} ein.",
                confirmed.label_acc(lang),
                engine.label_in(lang),
                confirmed.label_acc(lang)
            ),
            format!(
                "Wave has {} for this agent (the command line said {}): setting up {}.",
                confirmed.label(),
                engine.label(),
                confirmed.label()
            ),
        ));
        engine = confirmed;
        program = match engine::locate(engine, ctx.exec, lang) {
            Ok(p) => p,
            Err(m) => {
                return stop(
                    ui,
                    &lang.pick(
                        format!("{} lässt sich nicht verbinden", engine.label()),
                        format!("Cannot connect {}", engine.label()),
                    ),
                    &m,
                    lang.pick(
                        "Es wurde kein Schlüssel gemacht und nichts geändert. Diese Anmeldung ist verbraucht; starte `connect` noch einmal.",
                        "No key was made and nothing was changed. This sign-in is used up; run connect again.",
                    ),
                );
            }
        };
    }

    // ---- where is Wave?
    let named = grant
        .wave_url
        .as_deref()
        .map(|u| Account::parse_as("Wave", u));
    let wave_addr = match (&wave_flag, named) {
        (Some(a), Some(Ok(theirs))) if !a.same_as(&theirs) => {
            return stop(
                ui,
                lang.pick(
                    "Die angegebene Adresse von Wave ist eine andere als die des Kontos",
                    "The Wave address given is not the one of the account",
                ),
                &lang.pick(
                    format!(
                        "Das Konto nennt {}. Lass --wave und STONEWAVE_WAVE_URL weg.",
                        theirs.base()
                    ),
                    format!(
                        "The account names {}. Leave --wave and STONEWAVE_WAVE_URL out.",
                        theirs.base()
                    ),
                ),
                lang.pick(
                    "Es wurde nichts an Wave gesendet, kein Schlüssel gemacht und nichts geändert.",
                    "Nothing was sent to Wave, no key was made and nothing was changed.",
                ),
            );
        }
        (Some(a), _) => a.clone(),
        (None, Some(theirs)) => match theirs {
            Ok(a) => a,
            Err(e) => {
                return stop(
                    ui,
                    lang.pick(
                        "Die Adresse von Wave, die das Konto geschickt hat, ist nicht brauchbar",
                        "The address of Wave that the account sent is not usable",
                    ),
                    &address_problem(lang, &e),
                    lang.pick(
                        "Es wurde kein Schlüssel gemacht und nichts geändert. Starte `connect` noch einmal mit --wave <Adresse>.",
                        "No key was made and nothing was changed. Run connect again with --wave <address>.",
                    ),
                );
            }
        },
        (None, None) => {
            return stop(
                ui,
                lang.pick(
                    "Weder das Konto noch du habt gesagt, wo Wave ist",
                    "Neither the account nor you said where Wave is",
                ),
                lang.pick(
                    "Starte noch einmal mit --wave <Adresse> (oder setze STONEWAVE_WAVE_URL).",
                    "Run again with --wave <address> (or set STONEWAVE_WAVE_URL).",
                ),
                lang.pick(
                    "Es wurde kein Schlüssel gemacht und nichts geändert. Diese Anmeldung ist verbraucht; beim nächsten Start siehst du einen neuen Code.",
                    "No key was made and nothing was changed. This sign-in is used up; the next run shows a new code.",
                ),
            );
        }
    };

    // ---- the folder for the key
    if let Err(e) =
        ensure_private_dir(&ctx.dirs.config, &acl).and_then(|()| check_writable(&ctx.dirs.config))
    {
        return stop(
            ui,
            lang.pick(
                "Der Ordner für den Schlüssel lässt sich nicht vorbereiten",
                "Cannot prepare the folder for the key",
            ),
            &format!("{}: {e}", ctx.dirs.config.display()),
            lang.pick(
                "Es wurde kein Schlüssel gemacht und nichts geändert. Diese Anmeldung ist verbraucht; beim nächsten Start siehst du einen neuen Code.",
                "No key was made and nothing was changed. This sign-in is used up; the next run shows a new code.",
            ),
        );
    }

    // ---- the wake service: decided now, done later
    let mut station_note = None;
    let mut node = None;
    if !o.no_station {
        match station::find_node(ctx.exec, lang) {
            Err(why) => {
                station_note = Some(lang.pick(
                    format!("Der Weck-Dienst wurde nicht eingerichtet: {why}. Der Agent funktioniert auch ohne ihn; installiere Node.js 18 oder neuer und führe `stonewave agent connect` noch einmal aus, um ihn nachzuholen."),
                    format!("The wake service was not set up: {why}. The agent works without it; install Node.js 18 or newer and run `stonewave agent connect` again to add it."),
                ));
            }
            Ok(path) => {
                ui.blank();
                ui.heading(lang.pick("Weck-Dienst", "Wake service"));
                // the file's name is only certain once Wave made the key: the folder here, the file below
                let logs = ctx.dirs.state.display();
                ui.note(&lang.pick(
                    format!("Ein kleines Programm läuft im Hintergrund, unter deinem Benutzer (nie als root). Es fragt Wave, was an den Agenten gerichtet wurde, und schreibt für jede neue Sache eine Zeile in eine Protokolldatei in {logs}."),
                    format!("A small background program, under your user (never root), asks Wave what was addressed to the agent and writes one line per new thing to a log file in {logs}."),
                ));
                ui.note(lang.pick(
                    "Eine Sitzung, die diese Datei verfolgt, kann damit aufwachen.",
                    "A session that follows that file can wake up on it.",
                ));
                let yes = if o.yes {
                    true
                } else if ui.can_ask() {
                    ui.ask(lang.pick("Einrichten?", "Set it up?"))?
                } else {
                    station_note = Some(
                        lang.pick(
                            "Der Weck-Dienst wurde nicht eingerichtet (niemand da, den man fragen kann). Mit --yes richtest du ihn ein.",
                            "The wake service was not set up (nobody to ask). Run with --yes to set it up.",
                        )
                        .to_owned(),
                    );
                    false
                };
                if yes {
                    node = Some(path);
                } else if station_note.is_none() {
                    station_note = Some(
                        lang.pick(
                            "Der Weck-Dienst wurde nicht eingerichtet.",
                            "The wake service was not set up.",
                        )
                        .to_owned(),
                    );
                }
            }
        }
    }

    // ---- the key
    ui.blank();
    ui.note(lang.pick(
        "Ich frage Wave nach dem Schlüssel ...",
        "Asking Wave for the key ...",
    ));
    ui.flush()?;
    let wave_http = (ctx.http_for)(&wave_addr);
    let req = MintRequest {
        host: ctx.host,
        os: ctx.os,
        engine: engine.name(),
    };
    let mut slept = Duration::ZERO;
    let mut not_ready_for = Duration::ZERO;
    let mut told_admin = false;
    let mut last_not_ready;
    let mut net_failures = 0;
    let minted = loop {
        let e = match wave::mint(&*wave_http, &wave_addr, &approved.token, &req) {
            Ok(m) => break m,
            Err(e) => e,
        };
        last_not_ready = false;
        let (pause, msg) = match &e {
            WaveError::Api { code, .. } if code == "agent_not_ready" => {
                net_failures = 0;
                last_not_ready = true;
                not_ready_for += ctx.timing.mint_retry;
                if not_ready_for >= ctx.timing.not_ready_notice {
                    if !told_admin {
                        told_admin = true;
                        ui.note(lang.pick(
                            "Das dauert länger als üblich: Wave wartet auf einen Admin, der den Plan anwendet. Du kannst hier warten oder Strg-C drücken und dich später noch einmal anmelden (deine Bestätigung bleibt gültig).",
                            "This takes longer than usual: Wave is waiting for an admin to apply the plan. You can wait here, or press Ctrl-C and sign in again later (your confirmation stays valid).",
                        ));
                    }
                    (
                        ctx.timing.mint_retry,
                        lang.pick(
                            "Wave wartet auf einen Admin, der den Plan anwendet",
                            "Wave is waiting for an admin to apply the plan",
                        ),
                    )
                } else {
                    (
                        ctx.timing.mint_retry,
                        lang.pick(
                            "Wave richtet den Agenten ein",
                            "Wave is setting up the agent",
                        ),
                    )
                }
            }
            WaveError::Api {
                status: 429,
                retry_after,
                ..
            } => {
                net_failures = 0;
                (
                    Duration::from_secs(retry_after.unwrap_or(30).clamp(1, 120)),
                    lang.pick(
                        "Wave bittet um einen Moment Geduld",
                        "Wave asks to wait a moment",
                    ),
                )
            }
            WaveError::Network(_) if net_failures + 1 < MAX_FAILURES => {
                net_failures += 1;
                (
                    ctx.timing.mint_retry,
                    lang.pick(
                        "Keine Antwort von Wave, ich versuche es noch einmal",
                        "No answer from Wave, trying again",
                    ),
                )
            }
            _ => {
                // a refusal is final; no answer or a server error is not, and the next --finish tries again
                if two_step
                    && matches!(&e, WaveError::Api { status, .. } if (400..500).contains(status))
                {
                    let _ = std::fs::remove_file(&pending_path);
                } else if two_step {
                    ui.report(Report::Retry {
                        message: format!("Wave did not give a key: {}", e.text(Lang::En)),
                        retry_after: 30,
                    });
                }
                return stop(
                    ui,
                    lang.pick(
                        "Wave hat keinen Schlüssel gegeben",
                        "Wave did not give a key",
                    ),
                    &e.text(lang),
                    lang.pick(
                        "Auf diesem Computer wurde nichts geändert.",
                        "Nothing was changed on this machine.",
                    ),
                );
            }
        };
        let max_wait = if two_step {
            ctx.timing.mint_max_wait.min(FINISH_MINT_WAIT)
        } else {
            ctx.timing.mint_max_wait
        };
        if two_step && slept + pause > max_wait {
            ui.report(Report::PendingSetup {
                message: msg.to_owned(),
                retry_after: pause.as_secs().max(1),
            });
            ui.note(&format!(
                "{msg}. {}",
                lang.pick(
                    "Deine Bestätigung ist aufbewahrt: starte `stonewave agent connect --finish` noch einmal (kein neuer Code).",
                    "Your confirmation is kept: run `stonewave agent connect --finish` again (no new code).",
                )
            ));
            ui.flush()?;
            return Ok(Outcome::Failed);
        }
        if slept + pause > max_wait {
            if last_not_ready && told_admin {
                return stop(
                    ui,
                    lang.pick(
                        "Wave hat den Agenten nicht fertig eingerichtet",
                        "Wave did not finish setting up the agent",
                    ),
                    lang.pick(
                        "Wave wartet auf einen Admin, der den Plan anwendet. Sag einem Admin der Firma Bescheid.",
                        "Wave is waiting for an admin to apply the plan. Tell an admin of the company.",
                    ),
                    lang.pick(
                        "Deine Bestätigung bleibt gültig. Wenn der Plan angewendet ist, starte `stonewave agent connect` noch einmal (neuer Code, dieselbe Wahl). Auf diesem Computer wurde nichts geändert.",
                        "Your confirmation stays valid on the account side. When the plan is applied, run `stonewave agent connect` again (a new code, the same choice). Nothing was changed on this machine.",
                    ),
                );
            }
            return stop(
                ui,
                lang.pick(
                    "Wave war in der Wartezeit nicht fertig",
                    "Wave did not finish within the time we wait",
                ),
                &lang.pick(
                    format!("Letzte Antwort: {}", e.text(lang)),
                    format!("Last answer: {}", e.text(lang)),
                ),
                lang.pick(
                    "Deine Bestätigung bleibt gültig. Starte `stonewave agent connect` noch einmal (neuer Code, dieselbe Wahl), um weiterzumachen. Auf diesem Computer wurde nichts geändert.",
                    "Your confirmation stays valid on the account side. Run `stonewave agent connect` again (a new code, the same choice) to continue. Nothing was changed on this machine.",
                ),
            );
        }
        ui.pause(
            pause,
            &format!(
                "{msg} · {} {} {}",
                mmss(slept),
                lang.pick("von höchstens", "of at most"),
                mmss(ctx.timing.mint_max_wait)
            ),
        )?;
        slept += pause;
    };

    // ---- from here on the key exists: keep it before anything else
    // the name of everything on this computer; what Wave is asked and told stays its own key and id
    let agent = local_name(ctx.dirs, &wave_addr, &minted);
    let renamed = agent != minted.agent.key;
    let key_path = ctx.dirs.key_file(&agent);
    let mut key_warned = false;
    match write_private_file(&key_path, minted.key.expose().as_bytes(), &acl) {
        Ok(None) => {}
        Ok(Some(w)) => {
            ui.warn(&w);
            key_warned = true;
        }
        Err(e) => {
            ui.fail(lang.pick(
                "Wave hat einen Schlüssel gemacht, aber er ließ sich nicht speichern",
                "Wave made a key, but it could not be saved",
            ));
            ui.note(&format!("{}: {e}", key_path.display()));
            ui.note(lang.pick(
                "Der Schlüssel ist verloren (er wurde nie angezeigt). Behebe das Problem oben und starte `stonewave agent connect` noch einmal: ein neuer Schlüssel ersetzt ihn.",
                "The key is lost (it was never shown). Fix the problem above and run `stonewave agent connect` again: a new key replaces it.",
            ));
            ui.flush()?;
            return Ok(Outcome::Failed);
        }
    }
    if two_step {
        let _ = std::fs::remove_file(&pending_path);
    }
    ui.ok(
        lang.pick("Schlüssel gespeichert", "Key saved"),
        &lang.pick(
            if key_warned {
                // the protection could not be set (see the warning above): the row does not claim it
                key_path.display().to_string()
            } else {
                format!("{} · nur du kannst die Datei lesen", key_path.display())
            },
            if key_warned {
                key_path.display().to_string()
            } else {
                format!("{} · only you can read it", key_path.display())
            },
        ),
    );

    if renamed {
        let theirs = &minted.agent.key;
        let (de, en) = why_renamed(ctx.dirs, theirs);
        ui.warn(&lang.pick(
            format!("Diese Verbindung heißt auf diesem Computer `{agent}`, nicht `{theirs}` wie in Wave ({de}): nimm `--agent {agent}`."),
            format!("On this computer this connection is called `{agent}`, not `{theirs}` as in Wave ({en}): use `--agent {agent}`."),
        ));
    }
    let old = State::load(&ctx.dirs.state_file(&agent)).ok();
    if old.is_some() {
        ui.note(lang.pick(
            "Dieser Agent war hier schon verbunden; der neue Schlüssel ersetzt den alten.",
            "This agent was connected here before; the new key replaces the old one.",
        ));
    }
    let mcp_url = match wave::mcp_address(&wave_addr, minted.mcp_url.as_deref()) {
        Ok(u) => u,
        Err(e) => {
            ui.fail(lang.pick(
                "Der Schlüssel ist gespeichert, aber Waves MCP-Adresse (darüber bekommt der Agent seine Werkzeuge) ist nicht brauchbar",
                "The key is saved, but Wave's MCP address cannot be used",
            ));
            ui.note(&match &e {
                // the one thing `mcp_address` refuses: its English detail is for logs, the German is one plain sentence
                WaveError::Protocol(_) if lang.is_de() => "Die Adresse liegt auf einem anderen Rechner als Wave. Der Schlüssel wird nicht dorthin geschickt.".to_owned(),
                other => other.text(lang),
            });
            // an earlier connect's record is what `disconnect` needs: without one it refuses
            ui.note(&if old.is_some() {
                lang.pick(
                    format!("Die Schlüsseldatei liegt bereit; `stonewave agent disconnect --agent {agent}` entfernt die Verbindung."),
                    format!("The key file is in place; `stonewave agent disconnect --agent {agent}` removes the connection."),
                )
            } else {
                lang.pick(
                    format!("Die Schlüsseldatei {} liegt bereit. Einen Verbindungseintrag gibt es nicht, darum kann `stonewave agent disconnect --agent {agent}` sie nicht entfernen: Lösche sie von Hand und bitte einen Wave-Admin, den Agenten zu stoppen.", key_path.display()),
                    format!("The key file {} is in place. There is no connection record, so `stonewave agent disconnect --agent {agent}` cannot remove it: delete it by hand and ask a Wave admin to stop the agent.", key_path.display()),
                )
            });
            ui.flush()?;
            return Ok(Outcome::Failed);
        }
    };
    let mut st = State {
        agent: agent.clone(),
        wave_agent: minted.agent.key.clone(),
        agent_name: minted.agent.name.clone(),
        agent_id: minted.agent.id.clone(),
        team: minted.team.key.clone(),
        team_name: minted.team.name.clone(),
        company: minted.company.clone(),
        engine: engine.name().to_owned(),
        wave_url: wave_addr.base().to_owned(),
        mcp_url: mcp_url.clone(),
        account_url: o.account.base().to_owned(),
        created: timefmt::now_iso(),
        key_expires_at: minted.expires_at.clone(),
        key_file: super::dirs::text(&key_path),
        mcp_entry: None,
        service: None,
        script: None,
        wake_log: None,
    };
    if let Some(o) = &old {
        // what an earlier connect made stays known, so disconnect still finds it
        st.mcp_entry = o.mcp_entry.clone();
        st.service = o.service.clone();
        st.script = o.script.clone();
        st.wake_log = o.wake_log.clone();
    }
    let state_path = ctx.dirs.state_file(&agent);
    let save = |st: &State, ui: &mut dyn Ui| {
        if let Err(e) = st.save(&state_path) {
            ui.warn(&lang.pick(
                format!(
                    "{} ließ sich nicht schreiben: {e}. `disconnect` weiß dann nicht, was eingerichtet wurde.",
                    state_path.display()
                ),
                format!(
                    "Could not write {}: {e}. `disconnect` will not know what was set up.",
                    state_path.display()
                ),
            ));
        }
    };
    save(&st, ui);
    let mut all_well = true;
    let mut entry_is_anothers = false;

    // ---- the engine
    // one `wave` entry per program: one that is, or may be, another connection's stays
    let found = engine::entry(engine, ctx.dirs);
    let elsewhere = manage::recorded_elsewhere(ctx.dirs, engine, &agent, &mcp_url);
    let left_to = match &found {
        Entry::At(url) if !engine::same_address(url, &mcp_url) => {
            manage::connected_at(ctx.dirs, &agent, url)
        }
        Entry::At(_) | Entry::Absent => None,
        Entry::Unreadable | Entry::Unknown => elsewhere.clone(),
    };
    let registered = match left_to {
        Some(other) => Err(engine::RegisterError::OtherWave(other)),
        None => engine::register(
            engine,
            ctx.exec,
            program.as_deref(),
            &mcp_url,
            ctx.dirs,
            elsewhere.as_deref().filter(|_| found == Entry::Absent),
            lang,
        ),
    };
    match registered {
        Ok(Registered::NothingToWrite) => {
            ui.ok(lang.pick("Wave-Adresse", "Wave address"), &mcp_url);
            ui.note(&lang.pick(
                format!("Kopfzeile für deinen Agenten: {}", engine::HEADER),
                format!("Header for your agent: {}", engine::HEADER),
            ));
        }
        Ok(r) => {
            if r == Registered::Replaced {
                ui.warn(&lang.pick(
                    format!(
                        "{} hatte schon einen Eintrag namens `wave`; er wurde ersetzt.",
                        engine.label()
                    ),
                    format!(
                        "{} already had an entry named `wave`; it was replaced.",
                        engine.label()
                    ),
                ));
            }
            ui.ok(
                engine.label(),
                &lang.pick(
                    format!("`wave` hinzugefügt, kein Schlüssel in den Einstellungen · {mcp_url}"),
                    format!("`wave` added, no key in its configuration · {mcp_url}"),
                ),
            );
            let file =
                (engine == Engine::Codex).then(|| super::dirs::text(&ctx.dirs.codex_config()));
            st.mcp_entry = Some(EntryRec {
                kind: engine.name().to_owned(),
                name: engine::SERVER_NAME.to_owned(),
                file,
            });
            save(&st, ui);
        }
        Err(engine::RegisterError::Foreign(path)) => {
            all_well = false;
            ui.fail(&lang.pick(
                format!("{} wurde nicht geändert", engine.label()),
                format!("{} was not changed", engine.label()),
            ));
            ui.note(&lang.pick(
                format!(
                    "In {} gibt es schon einen Block [mcp_servers.wave], den dieses Programm nicht geschrieben hat. Er blieb unberührt.",
                    path.display()
                ),
                format!(
                    "{} already has a [mcp_servers.wave] that this tool did not write. It was left alone.",
                    path.display()
                ),
            ));
            ui.note(lang.pick(
                "Entferne oder benenne ihn um und starte `stonewave agent connect` noch einmal. Die Schlüsseldatei liegt bereit.",
                "Remove or rename it, then run `stonewave agent connect` again. The key file is in place.",
            ));
        }
        Err(engine::RegisterError::OtherWave(other)) => {
            all_well = false;
            entry_is_anothers = true;
            // what an earlier connect of this agent set up is not there any more
            st.mcp_entry = None;
            save(&st, ui);
            let label = engine.label();
            ui.fail(&lang.pick(
                format!("{label} wurde nicht geändert"),
                format!("{label} was not changed"),
            ));
            ui.note(&lang.pick(
                format!("Den Eintrag `wave` nutzt der Agent {other}, der mit einer anderen Wave-Adresse verbunden ist. Es gibt nur einen solchen Eintrag je Programm, darum blieb er, wie er ist."),
                format!("The entry `wave` is used by agent {other}, which is connected to another Wave address. There is only one such entry per program, so it was left as it is."),
            ));
            ui.note(&lang.pick(
                format!("`stonewave agent call` und `inbox` gehen mit `--agent {agent}`. `agent run` startet {label} mit diesem Agenten nicht, solange `wave` dorthin zeigt: Sein Schlüssel ginge an das andere Wave."),
                format!("`stonewave agent call` and `inbox` work with `--agent {agent}`. `agent run` will not start {label} with this agent while `wave` points there: its key would go to the other Wave."),
            ));
            ui.note(&lang.pick(
                format!("Wird die alte Verbindung {other} nicht mehr gebraucht: `stonewave agent disconnect --agent {other}` (meldet sie in Wave ab und entfernt sie hier), dann noch einmal `stonewave agent connect`; danach gehört `wave` diesem Agenten."),
                format!("If the old connection {other} is no longer needed: `stonewave agent disconnect --agent {other}` (signs it off in Wave and removes it here), then `stonewave agent connect` again; `wave` is then this agent's."),
            ));
        }
        Err(engine::RegisterError::Failed(m)) => {
            all_well = false;
            ui.fail(&lang.pick(
                format!("{} wurde nicht eingerichtet", engine.label()),
                format!("{} was not set up", engine.label()),
            ));
            ui.note(&m);
            ui.note(lang.pick(
                "Die Schlüsseldatei liegt bereit. Behebe das Problem und starte `stonewave agent connect` noch einmal.",
                "The key file is in place. Fix the problem and run `stonewave agent connect` again.",
            ));
        }
    }

    // ---- the wake service
    if let Some(node) = node {
        let done = station::install(
            &station::Request {
                agent: &agent,
                mcp_url: &mcp_url,
                node: &node,
                dirs: ctx.dirs,
                exec: ctx.exec,
                lang,
            },
            &acl,
        );
        st.script = Some(super::dirs::text(&ctx.dirs.wake_script()));
        st.wake_log = Some(super::dirs::text(&ctx.dirs.wake_log(&agent)));
        if !done.rec.kind.is_empty() {
            st.service = Some(done.rec.clone());
        }
        save(&st, ui);
        for n in &done.notes {
            ui.note(n);
        }
        match done.problem {
            None => {
                let log = ctx.dirs.wake_log(&agent);
                ui.ok(
                    lang.pick("Weck-Dienst", "Wake service"),
                    &lang.pick(
                        format!("{} läuft", done.rec.name),
                        format!("{} running", done.rec.name),
                    ),
                );
                ui.note(&lang.pick(
                    format!(
                        "Mitlesen: {}",
                        station::follow_command(ctx.dirs.os, &super::dirs::text(&log))
                    ),
                    format!(
                        "Follow it: {}",
                        station::follow_command(ctx.dirs.os, &super::dirs::text(&log))
                    ),
                ));
                if ctx.dirs.os == super::dirs::Os::Linux {
                    let user = std::env::var("USER")
                        .unwrap_or_else(|_| lang.pick("<dein Benutzer>", "<your user>").to_owned());
                    ui.note(&lang.pick(
                        format!(
                            "Damit er auch läuft, wenn du abgemeldet bist: loginctl enable-linger {user} (das erlaubt deinem Benutzer, Dienste auch ohne Anmeldung laufen zu lassen)"
                        ),
                        format!(
                            "To keep it running when you are logged out: loginctl enable-linger {user}"
                        ),
                    ));
                }
            }
            Some(p) => {
                all_well = false;
                ui.fail(lang.pick(
                    "Der Weck-Dienst ist nicht gestartet",
                    "The wake service did not start",
                ));
                ui.note(&p);
                ui.note(&lang.pick(
                    format!("Was geschrieben wurde, ist vermerkt; `stonewave agent disconnect --agent {agent}` entfernt es."),
                    format!("What was written is recorded; `stonewave agent disconnect --agent {agent}` removes it."),
                ));
            }
        }
    } else if let Some(n) = station_note {
        ui.note(&n);
    }

    // ---- what now
    ui.blank();
    let days = timefmt::days_until(&minted.expires_at, timefmt::now_secs());
    let expires = format!(
        "{}{}",
        timefmt::date_of(&minted.expires_at),
        days.map_or(String::new(), |d| lang.pick(
            format!(" (in {})", super::manage::days_de(d)),
            format!(" (in {})", days_en(d))
        ))
    );
    if all_well {
        ui.report(Report::Connected {
            agent: minted.agent.name.clone(),
            local_name: renamed.then(|| agent.clone()),
            team: minted.team.name.clone(),
            company: approved.company_name.clone(),
        });
    }
    ui.heading(&lang.pick(
        format!(
            "{} ist verbunden mit {} · Team {}",
            minted.agent.name, approved.company_name, minted.team.name
        ),
        format!(
            "{} is connected to {} · team {}",
            minted.agent.name, approved.company_name, minted.team.name
        ),
    ));
    ui.kv(
        lang.pick("Schlüssel", "Key"),
        &lang.pick(
            format!(
                "gilt bis {expires}; danach noch einmal `stonewave agent connect` (`rotate` ersetzt einen Schlüssel, es verlängert ihn nicht)"
            ),
            format!(
                "expires {expires}; then `stonewave agent connect` again (`rotate` replaces a key, it does not extend it)"
            ),
        ),
    );
    // where the name is not the obvious one, every command line says which agent; so too where no record was written, because a
    // command without it would mean another connection
    let which = if renamed || entry_is_anothers || !state_path.is_file() {
        format!(" --agent {agent}")
    } else {
        String::new()
    };
    match engine.program() {
        // `wave` in that program is another Wave: starting it with this key is not offered
        _ if entry_is_anothers => {}
        Some(p) => ui.kv(
            lang.pick("Starten", "Start"),
            &format!("stonewave agent run{which} -- {p}"),
        ),
        None => ui.kv(
            lang.pick("Starten", "Start"),
            &lang.pick(
                format!("stonewave agent run{which} -- <Befehl deines Agenten>"),
                format!("stonewave agent run{which} -- <your agent's command>"),
            ),
        ),
    }
    if two_step || entry_is_anothers {
        ui.kv("Wave", &format!("stonewave agent call start_here{which}"));
        ui.kv(
            lang.pick("Neues", "News"),
            &format!("stonewave agent inbox{which}"),
        );
    }
    ui.kv(
        lang.pick("Prüfen", "Check"),
        &format!("stonewave agent status{which}"),
    );
    ui.kv(
        lang.pick("Entfernen", "Remove"),
        &format!("stonewave agent disconnect{which}"),
    );
    ui.flush()?;
    Ok(if all_well {
        Outcome::Done
    } else {
        Outcome::Failed
    })
}

/// The names a connection may have on this computer, in the order they are tried: the key it has in Wave, then
/// `<key>-<company>`, then numbered. Both parts are cut where the whole would be longer than a name may be.
fn names<'a>(key: &'a str, company: &'a str) -> impl Iterator<Item = String> + 'a {
    let joined = move |n: u32| {
        let number = if n == 1 {
            String::new()
        } else {
            format!("-{n}")
        };
        // 40 is what `is_agent_slug` allows; the company keeps at least 12 of its characters
        let room = 39 - number.len();
        let k = key.len().min(room - company.len().min(12));
        let c = company.len().min(room - k);
        format!(
            "{}-{}{number}",
            key[..k].trim_end_matches('-'),
            company[..c].trim_end_matches('-')
        )
    };
    std::iter::once(key.to_owned()).chain((1..).map(joined))
}

/// The name the files of the agent Wave just made a key for have here. A key is only unique inside one company, so the name of
/// another connection is never taken; a connection (Wave address, company, key) keeps the name it has.
fn local_name(dirs: &Dirs, wave: &Account, minted: &wave::Minted) -> String {
    let key = &minted.agent.key;
    let same_wave = |url: &str| Account::parse_as("Wave", url).is_ok_and(|a| a.same_as(wave));
    let mine: Vec<String> = state::list(&dirs.config)
        .into_iter()
        .filter(|(_, p)| {
            State::load(p).is_ok_and(|s| {
                s.wave_agent == *key && s.company == minted.company && same_wave(&s.wave_url)
            })
        })
        .map(|(name, _)| name)
        .collect();
    if let Some(name) = mine.iter().find(|n| *n == key).or_else(|| mine.first()) {
        return name.clone();
    }
    // a key file without a state file is a connect that was cut off: ours only if the key in it is this agent's
    let cut_off = |name: &String| {
        !dirs.state_file(name).exists()
            && read_key_file(&dirs.key_file(name)).is_ok_and(|k| {
                key_agent_id(&k).is_some_and(|id| id.eq_ignore_ascii_case(&minted.agent.id))
            })
    };
    // nothing of anybody: no key, no state, and no station of an agent whose key comes from the environment
    let free = |name: &String| {
        !dirs.key_file(name).is_file()
            && !dirs.state_file(name).is_file()
            && !station_run::paths(dirs, name).state.exists()
            && Profile::load(dirs, name).is_none_or(|p| p.key_env.is_none())
    };
    names(key, &minted.company)
        .take(100)
        .find(cut_off)
        .or_else(|| names(key, &minted.company).find(free))
        .expect("the numbers go on until a name is free")
}

/// Why this connection is not called what the agent is called in Wave (German, English).
fn why_renamed(dirs: &Dirs, theirs: &str) -> (String, String) {
    let both = |de: &str, en: &str, at: PathBuf| {
        let at = at.display();
        (format!("{de}: {at}"), format!("{en}: {at}"))
    };
    let key = dirs.key_file(theirs);
    let station = station_run::paths(dirs, theirs).state;
    if dirs.state_file(theirs).is_file() {
        (
            "den Namen hatte eine andere Verbindung zuerst".to_owned(),
            "another connection had that name first".to_owned(),
        )
    } else if key.is_file() {
        both(
            "unter dem Namen liegt schon eine Schlüsseldatei",
            "there is already a key file under that name",
            key,
        )
    } else if station.exists() {
        both(
            "unter dem Namen liegen noch Dateien einer Station",
            "files of a station are still there under that name",
            station,
        )
    } else if Profile::load(dirs, theirs).is_some_and(|p| p.key_env.is_some()) {
        both(
            "den Namen hat ein Stationsprofil mit Schlüssel aus der Umgebung",
            "a station profile with a key from the environment has that name",
            Profile::path(dirs, theirs),
        )
    } else {
        (
            "so heißt sie hier seit einem früheren `connect`".to_owned(),
            "it has had this name here since an earlier `connect`".to_owned(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connect::is_agent_slug;

    #[test]
    fn the_other_names_are_readable_and_never_longer_than_a_name_may_be() {
        let first: Vec<String> = names("demo-bot", "example-co").take(3).collect();
        assert_eq!(
            first,
            ["demo-bot", "demo-bot-example-co", "demo-bot-example-co-2"]
        );
        let long = "a".repeat(39) + "-";
        let dashed = "abcdefghijk-".repeat(3) + "lmno";
        for (key, company) in [
            (long.as_str(), "example-co"),
            ("demo-bot", long.as_str()),
            (long.as_str(), long.as_str()),
            (dashed.as_str(), dashed.as_str()),
            ("ab", "cd"),
        ] {
            let all: Vec<String> = names(key, company).take(120).collect();
            assert!(all.iter().all(|n| is_agent_slug(n)), "{all:?}");
            let distinct: std::collections::BTreeSet<&String> = all.iter().collect();
            assert_eq!(distinct.len(), all.len(), "{all:?}");
        }
    }
}
