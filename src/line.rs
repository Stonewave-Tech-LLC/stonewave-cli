//! A command line is split here, once. The value that comes out is what runs, and in agent mode it is what is checked.

use std::process::ExitCode;

use crate::agent::{self, cli, signin, station_cli};
use crate::lang::Lang;
use crate::{Args, Command, MenuRequest, actions, admin, update};

/// The actions of the table a line runs. Empty: only help or the version. `None`: nothing the table lists.
pub(crate) type Runs = Option<&'static [&'static str]>;

const NOTHING: Runs = Some(&[]);

/// A command line, split.
pub(crate) enum Line {
    Actions(actions::Opts),
    Admin(admin::Line),
    Agent(cli::Args),
    Station(station_cli::Args),
    Update(Option<update::Opts>),
    SignIn(signin::Args),
    Menu(MenuRequest),
    Main(Args),
}

/// What a command that reads with a person's account was given, for agent mode to answer it with the agent's key instead.
pub(crate) struct ReadOptions {
    pub(crate) json: bool,
    pub(crate) wave: Option<String>,
    /// An option that has no meaning with an agent's key.
    pub(crate) not_for_agents: Option<&'static str>,
}

/// A command line that does not run.
pub(crate) struct Wrong {
    /// For stderr (exit code 2).
    pub(crate) text: String,
    /// What it names, when the command was read and only its options are turned down.
    pub(crate) names: Runs,
}

/// The words after the global options, or what is wrong with them.
pub(crate) fn split(raw: Vec<String>, lang: Lang) -> Result<Line, Wrong> {
    // what is wrong, then where the help is
    let wrong = |prefix: &str, help: &str, e: String, names: Runs| Wrong {
        text: format!(
            "{prefix}: {e}\n{}\n",
            lang.pick(
                format!("Hilfe: `{help} --help`."),
                format!("Try `{help} --help`.")
            )
        ),
        names,
    };
    let plain = |e: String, names: Runs| wrong("stonewave", "stonewave", e, names);
    let raw = crate::expand_server(raw, lang).map_err(|e| plain(e, None))?;
    match raw.first().map(String::as_str) {
        // everything this program does, as one list
        Some("actions") => actions::parse(&raw[1..], lang)
            .map(Line::Actions)
            .map_err(|e| wrong("stonewave actions", "stonewave actions", e, None)),
        // the interim signer for agent certificates, and what makes a server trust it
        Some("admin") => admin::parse(&raw[1..], lang)
            .map(Line::Admin)
            .map_err(|e| plain(e, raw.get(1).and_then(|w| admin_word(w)))),
        Some("agent") if raw.get(1).map(String::as_str) == Some("station") => {
            let station = |e, names| {
                wrong(
                    "stonewave agent station",
                    "stonewave agent station",
                    e,
                    names,
                )
            };
            let a = station_cli::read(&raw[2..], lang).map_err(|e| station(e, None))?;
            let checked = station_cli::check(&a, lang);
            let line = Line::Station(a);
            match checked {
                Ok(()) => Ok(line),
                Err(e) => Err(station(e, line.runs())),
            }
        }
        Some("agent") => {
            let agent = |e, names| wrong("stonewave agent", "stonewave agent", e, names);
            let (mut a, used) = cli::read(&raw[1..], lang).map_err(|e| agent(e, None))?;
            let checked = cli::check(&mut a, &used, lang);
            let line = Line::Agent(a);
            match checked {
                Ok(()) => Ok(line),
                Err(e) => Err(agent(e, line.runs())),
            }
        }
        Some("update") => {
            let update = |e, names| wrong("stonewave", "stonewave update", e, names);
            let o = update::read(&raw[1..], lang).map_err(|e| update(e, None))?;
            let checked = o
                .as_ref()
                .map_or(Ok(()), |o| update::check_options(o, lang));
            let line = Line::Update(o);
            match checked {
                Ok(()) => Ok(line),
                Err(e) => Err(update(e, line.runs())),
            }
        }
        Some("login" | "logout" | "whoami" | "company" | "fleet" | "account") => {
            let signin = |e, names| wrong("stonewave", "stonewave login", e, names);
            let a = signin::read(&raw, lang).map_err(|e| signin(e, None))?;
            let checked = signin::check(&a, lang);
            let line = Line::SignIn(a);
            match checked {
                Ok(()) => Ok(line),
                Err(e) => Err(signin(e, line.runs())),
            }
        }
        _ => {
            // the menu of coding agents: `stonewave` on a terminal, or `stonewave agents`
            if let Some(req) = crate::menu_request(&raw) {
                return Ok(Line::Menu(req));
            }
            let a = crate::read(raw, lang).map_err(|e| plain(e, None))?;
            let checked = crate::check(&a, lang);
            let line = Line::Main(a);
            match checked {
                Ok(()) => Ok(line),
                Err(e) => Err(plain(e, line.runs())),
            }
        }
    }
}

/// The word after `admin`.
fn admin_word(word: &str) -> Runs {
    match word {
        "init" => Some(&["this_computer.admin_init"]),
        "sign" => Some(&["this_computer.admin_sign"]),
        "trust" => Some(&["this_computer.admin_trust"]),
        "untrust" => Some(&["this_computer.admin_untrust"]),
        "list" => Some(&["this_computer.admin_list"]),
        "revoke-cert" => Some(&["this_computer.admin_revoke_cert"]),
        _ => None,
    }
}

impl Line {
    /// Every kind of line says here which actions it is: a new command has to be named before agents can have it.
    pub(crate) fn runs(&self) -> Runs {
        match self {
            Line::Actions(o) if o.help => NOTHING,
            Line::Actions(_) => Some(&["overview.actions"]),
            Line::Admin(admin::Line::Help(_)) => NOTHING,
            Line::Admin(admin::Line::Run(p)) => admin_word(match p.cmd {
                admin::Cmd::Init => "init",
                admin::Cmd::Sign { .. } => "sign",
                admin::Cmd::Trust { .. } => "trust",
                admin::Cmd::Untrust { .. } => "untrust",
                admin::Cmd::List => "list",
                admin::Cmd::RevokeCert { .. } => "revoke-cert",
            }),
            Line::Agent(a) => match a.sub {
                cli::Sub::Connect => Some(&["agents.connect"]),
                cli::Sub::Status => Some(&["agents.status"]),
                cli::Sub::Rotate => Some(&["agents.rotate"]),
                cli::Sub::Disconnect => Some(&["agents.disconnect"]),
                cli::Sub::Run => Some(&["agents.run"]),
                cli::Sub::Inbox | cli::Sub::Call => None,
                cli::Sub::Help => NOTHING,
            },
            Line::Station(a) => match a.sub.as_str() {
                "status" => Some(&["agents.station_status"]),
                "run" => Some(&["agents.station_run"]),
                "pause" => Some(&["agents.station_pause"]),
                "resume" => Some(&["agents.station_resume"]),
                "help" => NOTHING,
                _ => None,
            },
            Line::Update(None) => NOTHING,
            Line::Update(Some(o)) if o.check => Some(&["this_computer.update_check"]),
            Line::Update(Some(_)) => Some(&["this_computer.update_install"]),
            Line::SignIn(a) => match a.cmd {
                signin::Cmd::Login => Some(&["account.login"]),
                signin::Cmd::Logout => Some(&["account.logout"]),
                signin::Cmd::Whoami => Some(&["account.whoami"]),
                signin::Cmd::CompanyShow => Some(&["account.company"]),
                signin::Cmd::Fleet => Some(&["agents.fleet"]),
                signin::Cmd::Account => Some(&["account.show"]),
                signin::Cmd::Help => NOTHING,
            },
            Line::Menu(m) if m.agents => Some(&["agents.list"]),
            Line::Menu(_) => Some(&["overview.start"]),
            Line::Main(a) => match a.command {
                Command::Help | Command::Version => NOTHING,
                Command::Doctor if a.health => Some(&["this_computer.health"]),
                Command::Doctor => Some(&["this_computer.doctor"]),
                Command::Status => Some(&["this_computer.status"]),
                // one command means one thing on a server and another on a PC
                Command::Connect => {
                    Some(&["this_computer.connect_server", "this_computer.connect_pc"])
                }
                Command::Revoke => {
                    Some(&["this_computer.revoke_server", "this_computer.disconnect_pc"])
                }
                Command::Setup => Some(&["this_computer.setup_server"]),
                Command::ServerUpdates => Some(&["this_computer.updates"]),
                Command::ServerLogs => Some(&["this_computer.logs"]),
                Command::ServerServices => Some(&["this_computer.services"]),
                Command::ModuleList => Some(&["this_computer.module_list"]),
                Command::ModuleCheck => Some(&["this_computer.module_check"]),
                Command::ModulePlan => Some(&["this_computer.module_plan"]),
                Command::ModuleApply => Some(&["this_computer.module_apply"]),
                Command::ModuleRemove => Some(&["this_computer.module_remove"]),
                Command::Banner | Command::Daemon | Command::AgentShell => None,
            },
        }
    }

    /// `None` for every other kind of command.
    pub(crate) fn read_options(&self) -> Option<ReadOptions> {
        let Line::SignIn(a) = self else {
            return None;
        };
        Some(ReadOptions {
            json: a.json,
            wave: a.wave.clone(),
            not_for_agents: [
                ("--account", a.account.is_some()),
                ("--no-browser", a.no_browser),
            ]
            .iter()
            .find(|(_, given)| *given)
            .map(|(flag, _)| *flag),
        })
    }

    fn run(self, lang: Lang) -> ExitCode {
        match self {
            Line::Actions(o) => actions::run(o, lang),
            Line::Admin(l) => admin::run(l, lang),
            Line::Agent(a) => agent::run_agent(a, lang),
            Line::Station(a) => station_cli::run_args(a, lang),
            Line::Update(o) => update::run(o, lang),
            Line::SignIn(a) => signin::run(a, lang),
            Line::Menu(m) => crate::run_menu(m, lang),
            Line::Main(a) => crate::run_main(a, lang),
        }
    }
}

/// Runs a split line, or says what is wrong with it.
pub(crate) fn run(line: Result<Line, Wrong>, lang: Lang) -> ExitCode {
    match line {
        Ok(l) => l.run(lang),
        Err(w) => {
            eprint!("{}", w.text);
            ExitCode::from(2)
        }
    }
}
