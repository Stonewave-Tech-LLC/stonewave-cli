//! `stonewave agent ...`: connect a coding agent (Claude Code, Codex, Grok Build, anything else) on this machine to Wave as an
//! external agent of a company.
//!
//! - `connect`: device code sign-in (`purpose: "agent"`), the key from Wave into a private file, the `wave` entry in the engine
//!   (never with the key in it), and on request a wake service
//! - `status`, `rotate`, `disconnect`, `run`
//!
//! The key never appears on screen, in a log, in a command line, in a config file of an engine or in any `Debug` output.
//! See [`key`] for the type that carries it and the files it lives in.

use std::process::ExitCode;
use std::time::Duration;

use crate::connect::{Account, Curl, Http};
use crate::flow::{Host, Outcome};
use crate::lang::Lang;
use crate::term;

pub mod agent_mode;
pub mod claude;
pub mod cli;
pub mod codex;
pub mod connect_flow;
pub mod dirs;
pub mod engine;
pub mod exec;
pub mod key;
pub mod manage;
pub mod menu;
pub mod pending;
pub mod reach;
pub mod report;
pub mod sessions;
pub mod signin;
pub mod spawn;
pub mod state;
pub mod station;
pub mod station_account;
pub mod station_cli;
pub mod station_run;
pub mod talk;
pub mod timefmt;
pub mod tui;
pub mod ui;
pub mod vault;
pub mod wave;
pub mod winproc;
pub mod words;

#[cfg(test)]
mod e2e_tests;
#[cfg(test)]
mod flow_tests;
#[cfg(test)]
pub mod testkit;

/// How long the wait for Wave to set up a new agent goes on.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// Between two tries.
    pub mint_retry: Duration,
    /// In total (the sign-in token itself is good for 15 minutes).
    pub mint_max_wait: Duration,
    /// After this long of "not ready" the screen says plainly that Wave waits for an admin to apply the plan.
    pub not_ready_notice: Duration,
}

impl Default for Timing {
    fn default() -> Timing {
        Timing {
            mint_retry: Duration::from_secs(5),
            mint_max_wait: Duration::from_secs(10 * 60),
            not_ready_notice: Duration::from_secs(90),
        }
    }
}

/// Makes the HTTP transport for an address (plain `http` only where the address rules allowed it).
pub type MakeHttp<'a> = &'a dyn Fn(&Account) -> Box<dyn Http>;

/// Everything the commands need from the machine, in one place so tests can replace it.
pub struct Ctx<'a> {
    pub dirs: &'a dirs::Dirs,
    pub exec: &'a dyn exec::Exec,
    pub http_for: MakeHttp<'a>,
    pub host: &'a str,
    pub os: &'a str,
    pub timing: Timing,
    /// The language of the text for people (German unless `--lang en`). JSON never depends on it.
    pub lang: Lang,
}

fn env_url(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

pub(crate) fn real_http(a: &Account) -> Box<dyn Http> {
    Box::new(Curl {
        allow_plain_http: !a.is_https(),
    })
}

/// A key made by root belongs to nobody: refuse.
pub(crate) fn running_as_root() -> bool {
    #[cfg(unix)]
    {
        // SAFETY: geteuid has no arguments and cannot fail.
        unsafe { libc::geteuid() == 0 }
    }
    #[cfg(not(unix))]
    {
        false
    }
}

/// The menu's way in: the words after `agent`, split and run like any command line.
pub fn main(raw: &[String], lang: Lang) -> ExitCode {
    let words = std::iter::once("agent".to_owned()).chain(raw.iter().cloned());
    crate::line::run(crate::line::split(words.collect(), lang), lang)
}

/// `stonewave agent ...` (without `station`). `lang` is the global `--lang`: German unless `--lang en` was given (the locale is not asked).
pub(crate) fn run_agent(args: cli::Args, lang: Lang) -> ExitCode {
    if args.sub == cli::Sub::Help {
        print!("{}", cli::help(lang));
        return ExitCode::SUCCESS;
    }
    // `--no-input`: what would ask needs `--yes` (connect: or `--no-station`, which answers the one question with no)
    if crate::no_input::on() {
        let missing = match args.sub {
            cli::Sub::Connect if !args.yes && !args.no_station => Some(("agent connect", "--yes")),
            cli::Sub::Disconnect if !args.yes => Some(("agent disconnect", "--yes")),
            _ => None,
        };
        if let Some((name, flag)) = missing {
            return crate::no_input::refuse(lang, false, name, flag);
        }
    }
    // a program that asked for JSON gets one object for a refusal too
    let json_connect = args.json && args.sub == cli::Sub::Connect;
    if running_as_root() && !args.allow_root {
        // like every text in a JSON answer, this one is English
        let lang = if json_connect { Lang::En } else { lang };
        return refused(
            json_connect,
            lang.pick(
                "Starte das als dein normaler Benutzer, nicht als root (ein Schlüssel von root würde niemandem gehören, und nichts davon braucht sudo). In einer Sandbox, die nur root kennt: --allow-root dazu.",
                "run this as your normal user, not as root (a key made by root would belong to nobody, and no part of this needs sudo). In a sandbox that only has root: add --allow-root."
            ),
        );
    }
    let dirs = match dirs::Dirs::system() {
        Ok(d) => d,
        Err(e) => return refused(json_connect, &e.to_string()),
    };
    let host = Host::detect(None, None, None);
    let exec = exec::System;
    let ctx = Ctx {
        dirs: &dirs,
        exec: &exec,
        http_for: &real_http,
        host: &host.name,
        os: &host.os,
        timing: Timing::default(),
        lang,
    };
    let env_wave = env_url("STONEWAVE_WAVE_URL");
    // what was said about Wave's address: a kept key goes only where `agent connect` recorded it (see `reach.rs`)
    let said = reach::Said {
        flag: args.wave.as_deref(),
        env: env_wave.as_deref(),
    };
    let wave = args.wave.clone().or_else(|| env_wave.clone());

    match args.sub {
        cli::Sub::Run => return run(&ctx, &args),
        cli::Sub::Inbox => return answer(talk::inbox(&ctx, args.agent.as_deref(), said)),
        cli::Sub::Call => {
            let json = talk::arguments(
                args.tool_args.as_deref(),
                args.tool_file.as_deref().map(std::path::Path::new),
                &mut std::io::stdin().lock(),
                lang,
            );
            return answer(json.and_then(|json| {
                talk::call(
                    &ctx,
                    args.agent.as_deref(),
                    args.tool.as_deref(),
                    json.as_deref(),
                    said,
                )
            }));
        }
        cli::Sub::Status if args.json => {
            println!("{}", manage::status_json(&ctx, args.agent.as_deref(), said));
            return ExitCode::SUCCESS;
        }
        _ => {}
    }

    let account = match args.sub {
        cli::Sub::Connect if !args.finish => {
            let raw = args
                .account
                .clone()
                .or_else(|| env_url("STONEWAVE_ACCOUNT_URL"))
                .unwrap_or_else(|| crate::connect::DEFAULT_ACCOUNT.to_owned());
            match Account::parse(&raw) {
                Ok(a) => Some(a),
                Err(e) => return refused(json_connect, &e.to_string()),
            }
        }
        _ => None,
    };

    // a program reads this one: no terminal screen, no banner, one object (the parser allows --json only with --link, --start and --finish)
    if args.json && args.sub == cli::Sub::Connect {
        // the texts in the answer are for the agent, always English
        let ctx = Ctx {
            lang: Lang::En,
            ..ctx
        };
        let mut ui = report::JsonUi::new(report::Quiet);
        let result = if args.finish {
            connect_flow::finish(&ctx, &mut ui, wave, env_url("STONEWAVE_ACCOUNT_URL"))
        } else {
            let o = connect_opts(&args, account, wave);
            connect_flow::connect_step(&ctx, &mut ui, &o, connect_flow::Step::Start)
        };
        if let Err(e) = &result {
            let why = match e {
                term::Error::Interrupted => "Stopped.".to_owned(),
                term::Error::Io(e) => e.to_string(),
            };
            ui::Ui::fail(&mut ui, &why);
        }
        let (answer, code) = ui.answer(args.finish);
        println!("{answer}");
        return ExitCode::from(code);
    }

    // the sign-in screens speak German unless `--lang en` asks for English (the locale is not asked)
    let mut term = match term::Term::open(&term::Options {
        no_anim: args.no_anim,
        ..term::Options::default()
    }) {
        Ok(t) => t,
        Err(e) => {
            eprintln!(
                "stonewave agent: {}: {e}",
                lang.pick("kann nicht starten", "cannot start")
            );
            return ExitCode::FAILURE;
        }
    };
    let result = {
        let mut ui = ui::TermUi::new(&mut term, lang);
        match args.sub {
            cli::Sub::Connect if args.finish => {
                connect_flow::finish(&ctx, &mut ui, wave, env_url("STONEWAVE_ACCOUNT_URL"))
            }
            cli::Sub::Connect => {
                let o = connect_opts(&args, account, wave);
                if args.start {
                    connect_flow::connect_step(&ctx, &mut ui, &o, connect_flow::Step::Start)
                } else {
                    connect_flow::connect(&ctx, &mut ui, &o)
                }
            }
            cli::Sub::Status => manage::status(&ctx, &mut ui, args.agent.as_deref(), said),
            cli::Sub::Rotate => manage::rotate(&ctx, &mut ui, args.agent.as_deref(), said),
            cli::Sub::Disconnect => manage::disconnect(
                &ctx,
                &mut ui,
                &manage::DisconnectOpts {
                    agent: args.agent.as_deref(),
                    said,
                    yes: args.yes,
                    keep_remote: args.keep_remote,
                },
            ),
            cli::Sub::Run | cli::Sub::Inbox | cli::Sub::Call | cli::Sub::Help => {
                unreachable!("handled above")
            }
        }
    };
    drop(term);
    match result {
        Ok(Outcome::Done) => ExitCode::SUCCESS,
        Ok(Outcome::Declined | Outcome::Failed) => ExitCode::from(1),
        Err(term::Error::Interrupted) => {
            eprintln!(
                "\n  {}",
                lang.pick(
                    "gestoppt. Eine Schlüsseldatei wird immer ganz geschrieben, also ist nichts halb fertig; `stonewave agent status` zeigt, was es gibt.",
                    "stopped. A key file is only ever written whole, so nothing is half done; `stonewave agent status` shows what exists."
                )
            );
            ExitCode::from(130)
        }
        Err(term::Error::Io(e)) if e.kind() == std::io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(term::Error::Io(e)) => {
            eprintln!("stonewave agent: {}", key::scrub(&e.to_string()));
            ExitCode::FAILURE
        }
    }
}

/// The command is not run: said on stderr, or as the one object of `--json`. Exit code 2 either way.
fn refused(json: bool, why: &str) -> ExitCode {
    if json {
        println!("{}", serde_json::json!({"state": "error", "message": why}));
    } else {
        eprintln!("stonewave agent: {why}");
    }
    ExitCode::from(2)
}

/// What `connect` was asked to do, from the command line.
fn connect_opts(
    args: &cli::Args,
    account: Option<Account>,
    wave: Option<String>,
) -> connect_flow::ConnectOpts {
    connect_flow::ConnectOpts {
        engine: args.engine,
        company: args.company.clone(),
        name: args.name.clone(),
        no_station: args.no_station,
        yes: args.yes,
        account: account.expect("connect has an account address"),
        wave,
        no_browser: args.no_browser || args.start,
        link: args.link.clone(),
        env: connect_flow::real_env,
    }
}

/// `agent inbox` and `agent call`: what Wave said on stdout, what went wrong on stderr.
fn answer(r: Result<talk::Answer, String>) -> ExitCode {
    match r {
        Ok(a) => {
            println!("{}", a.text);
            ExitCode::from(u8::from(a.refused))
        }
        Err(e) => {
            eprintln!("stonewave agent: {}", key::scrub(&e));
            ExitCode::from(1)
        }
    }
}

/// `agent run -- <command>`: the key goes into the environment of that one process.
fn run(ctx: &Ctx<'_>, args: &cli::Args) -> ExitCode {
    let lang = ctx.lang;
    let env_wave = env_url("STONEWAVE_WAVE_URL");
    let said = reach::Said {
        flag: args.wave.as_deref(),
        env: env_wave.as_deref(),
    };
    let plan = match manage::plan_run(
        ctx.dirs,
        ctx.exec,
        args.agent.as_deref(),
        &args.cmd,
        said,
        env_url("WAVE_MCP_URL").as_deref(),
        lang,
    ) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("stonewave agent: {}", key::scrub(&e));
            return ExitCode::from(2);
        }
    };
    if let Some(w) = &plan.warning {
        eprintln!(
            "stonewave agent: {}: {}",
            lang.pick("Warnung", "warning"),
            key::scrub(w)
        );
    }
    let mut cmd = std::process::Command::new(&plan.program);
    cmd.args(&plan.args).env(engine::KEY_VAR, plan.key.expose());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // only returns when the program could not be started
        let e = cmd.exec();
        eprintln!(
            "stonewave agent: {}",
            cannot_start(lang, &plan.program, &e.to_string())
        );
        ExitCode::from(127)
    }
    #[cfg(not(unix))]
    {
        match cmd.status() {
            Ok(s) => ExitCode::from(u8::try_from(s.code().unwrap_or(1).clamp(0, 255)).unwrap_or(1)),
            Err(e) => {
                eprintln!(
                    "stonewave agent: {}",
                    cannot_start(lang, &plan.program, &e.to_string())
                );
                ExitCode::from(127)
            }
        }
    }
}

/// "cannot start <program>: <why>" in the language of the text for people.
fn cannot_start(lang: Lang, program: &std::path::Path, why: &str) -> String {
    let why = key::scrub(why);
    match lang {
        Lang::De => format!("kann {} nicht starten: {why}", program.display()),
        Lang::En => format!("cannot start {}: {why}", program.display()),
    }
}
