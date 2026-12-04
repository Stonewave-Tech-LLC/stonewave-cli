//! `stonewave`: the Stonewave CLI, early build. `stonewave --help` says which commands are real and which are demos; `README.md` has the details.

mod agent;
mod agent_shell;
mod b64;
mod banner;
mod connect;
mod daemon;
mod doctor;
mod flow;
mod health;
mod health_checks;
mod logs;
mod platform;
mod realsys;
mod redact;
mod relay;
mod setup;
mod setup_flow;
mod status;
mod style;
mod term;
mod tunnel;
mod ui;
mod update;
mod updates;

use std::process::ExitCode;

use flow::Outcome;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The commit this program was built from (`-dirty` when the tree had changes, see `build.rs`).
pub const COMMIT: &str = env!("STONEWAVE_COMMIT");

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Command {
    Connect,
    Status,
    Revoke,
    Banner,
    Doctor,
    Setup,
    Daemon,
    AgentShell,
    /// `stonewave server updates`: which updates wait (read only).
    ServerUpdates,
    /// `stonewave server logs`: the last log lines (read only).
    ServerLogs,
    Help,
    Version,
}

#[derive(Debug)]
struct Args {
    command: Command,
    term: term::Options,
    host: Option<String>,
    os: Option<String>,
    user: Option<String>,
    seed: Option<u64>,
    /// `--json`: machine-readable output (doctor only), for agents.
    json: bool,
    /// `--health`: doctor asks how healthy the server is (failed units, updates, disk, RAID, SMART, ports), not whether it can be connected.
    health: bool,
    /// `--demo`: connect plays the old made-up screens and talks to nobody.
    demo: bool,
    /// `--account <url>`: where the account lives (default: STONEWAVE_ACCOUNT_URL, then the Stonewave account).
    account: Option<String>,
    /// `--relay <url>`: where the relay lives (default: STONEWAVE_RELAY_URL, then the Stonewave relay).
    relay: Option<String>,
    /// `--sign-in-only`: connect signs in and stops there (nothing is registered or changed).
    sign_in_only: bool,
    /// `--dry-run`: setup and revoke only show what they would do.
    dry_run: bool,
    /// `--yes`: setup and revoke go ahead without asking.
    yes: bool,
    /// `--own-logs`: setup: say yes to the optional own-logs step without asking.
    own_logs: bool,
    /// `--trust-file <file>`: setup: admin device keys to trust.
    trust_files: Vec<String>,
    /// `--device <name>`: revoke: only this admin device.
    device: Option<String>,
    /// `server logs <unit>`: one service (checked strictly in `logs`).
    unit: Option<String>,
    /// `--since <time>`: server logs: how far back (30m, 1h, 2d; up to 7d).
    since: Option<String>,
    /// `--errors`: server logs: only errors.
    errors: bool,
}

/// What in this program is real and what is a demo. Every command named here must exist (a test checks it).
const HELP_STATUS: &str = "\
Real (they work on this machine or talk to Wave): doctor, connect, setup, revoke, status, daemon, server …, agent …, agents, update, login, logout, whoami, company …, fleet
Demo only (made-up screens, nobody is contacted, nothing changes): connect --demo, status --demo, banner";

const HELP: &str = "\
Usage: stonewave [command] [options]

Commands:
  doctor         Check whether this server can be connected (real, read only)
                 doctor --health: is this server healthy? (failed units, updates, disk, RAID, SMART, ports; read only, no model)
  agents         The coding agents on this computer (the menu opens on that page); `stonewave` alone on a terminal opens the start page with all areas
  server         Other names for the server commands: check (doctor), health (doctor --health), status, setup, revoke; same options, same exit codes
                 server updates: which updates wait and whether a reboot is needed (read only; installs nothing, shows the command an admin would type)
                 server logs [<service>] [--since 1h] [--errors]: the last log lines through journalctl (read only, no sudo; up to 7d and 200 lines)
  connect        Sign in with your Stonewave account, register this server with Wave and set it up (needs sudo)
  setup          Set up this server: agent user, agent SSH, daemon, audit log (needs sudo; --dry-run only looks)
  revoke         Revoke all agent access on this server, also without internet (needs sudo)
  status         The line to Wave, the agent SSH and the last health report (--demo: made-up screens)
  daemon         The daemon on a connected server (the service starts it; you rarely type it)
  banner         Play the banner (a demo: nothing is contacted, nothing changes)
  agent          Connect a coding agent on this machine to Wave: `stonewave agent --help` (connect, status, rotate, disconnect, run, station)
  update         Bring this program to the newest release, with the installers' checks: `stonewave update --check` only looks, `stonewave update --help` has the rest
  login          Sign in once with your Stonewave account (the browser opens, the four words stay on the screen); the sign-in lives only in the keychain of this computer
  logout         Delete the sign-in from this computer and end it in the account
  whoami         Who you are and which company (--json: stonewave.whoami/1); `stonewave login --help` has the details
  company show   Name, members, modules and units of your company (--json: stonewave.company/1)
  fleet          Your agents (kind, how they are, what they work on) and the open approvals, read only (--json: stonewave.fleet/1)

Options:
  --health       doctor: the health group instead of the connect checks (plain text, or JSON with --json)
  --since <time> server logs: how far back: 30m, 1h or 2d, up to 7d (default 1h)
  --errors       server logs: only errors
  --json         doctor, status, server updates, server logs: print one JSON object instead of the screen (for agents and scripts)
  --account <url>  connect: address of the account (or STONEWAVE_ACCOUNT_URL); https only
  --demo         connect, status: play the made-up screens, talk to nobody
  --relay <url>  connect: address of the Wave relay (or STONEWAVE_RELAY_URL); https only
  --sign-in-only connect: only sign in; register nothing, change nothing
  --dry-run      setup, revoke: show what would change, change nothing
  --yes          connect, setup, revoke: do it without asking
  --trust-file <file>  connect, setup: public keys of admin devices to trust (one per line)
  --own-logs     setup: let the agent read the logs of our own service (the daemon and the agent sshd write to /var/log/stonewave/); without it setup asks, and the answer is no
  --device <name>      revoke: only remove this admin device
  --no-anim      Final states only (also NO_COLOR, STONEWAVE_NO_ANIM=1, TERM=dumb, pipes)
  --host <name>  Demo: host name to show
  --os <name>    Demo: OS to show
  --user <name>  Demo: user to show
  --plain        The start page as text (with `agents`: the agents list), nothing is asked (for scripts and agents)
  --lang <de|en> --plain: the language of that screen (default de, like the menu)
  -h, --help     This help
  -V, --version  Version

Exit codes of doctor, status and server …: 0 fine, 1 a finding or an error, 2 a wrong command line,
  4 not for this machine: on a Windows PC, a Mac or any system that is not Linux these commands say so in one line and check nothing
  (with --json: \"applicable\": false, \"reason\": \"not_linux\"). `stonewave update` uses 3 for \"refused\".

Recording (screenshots and GIFs):
  --autoplay       Answer prompts by itself
  --record <file>  Also write an asciicast v2 file
  --live           Draw in place even when output is not a terminal
  --width <cols>   Width when output is not a terminal (default 80)
  --seed <n>       Same demo code and words every time
";

fn parse(raw: impl IntoIterator<Item = String>) -> Result<Args, String> {
    let mut args = Args {
        command: Command::Connect,
        term: term::Options::default(),
        host: None,
        os: None,
        user: None,
        seed: None,
        json: false,
        health: false,
        demo: false,
        account: None,
        relay: None,
        sign_in_only: false,
        dry_run: false,
        yes: false,
        own_logs: false,
        trust_files: Vec::new(),
        device: None,
        unit: None,
        since: None,
        errors: false,
    };
    let mut command_set = false;
    let mut it = raw.into_iter();
    while let Some(arg) = it.next() {
        // Accept both `--opt value` and `--opt=value`.
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f.to_owned(), Some(v.to_owned())),
            _ => (arg.clone(), None),
        };
        let mut value = |name: &str| -> Result<String, String> {
            inline
                .clone()
                .or_else(|| it.next())
                .ok_or_else(|| format!("{name} needs a value"))
        };
        match flag.as_str() {
            "-h" | "--help" | "help" => args.command = Command::Help,
            "-V" | "--version" => args.command = Command::Version,
            "--no-anim" => args.term.no_anim = true,
            "--json" => args.json = true,
            "--health" => args.health = true,
            "--demo" => args.demo = true,
            "--account" => args.account = Some(value("--account")?),
            "--relay" => args.relay = Some(value("--relay")?),
            "--sign-in-only" => args.sign_in_only = true,
            "--dry-run" => args.dry_run = true,
            "--yes" => args.yes = true,
            "--own-logs" => args.own_logs = true,
            "--trust-file" => args.trust_files.push(value("--trust-file")?),
            "--device" => args.device = Some(value("--device")?),
            "--since" => args.since = Some(value("--since")?),
            "--errors" => args.errors = true,
            "--autoplay" => args.term.autoplay = true,
            "--live" => args.term.force_live = true,
            "--record" => args.term.record = Some(value("--record")?.into()),
            "--width" => {
                let v = value("--width")?;
                let w: u16 = v
                    .parse()
                    .map_err(|_| format!("--width: not a number: {v}"))?;
                args.term.width = Some(w.clamp(40, 400));
            }
            "--seed" => {
                let v = value("--seed")?;
                args.seed = Some(
                    v.parse()
                        .map_err(|_| format!("--seed: not a number: {v}"))?,
                );
            }
            "--host" => args.host = Some(value("--host")?),
            "--os" => args.os = Some(value("--os")?),
            "--user" => args.user = Some(value("--user")?),
            s if s.starts_with('-') => return Err(format!("unknown option {s}")),
            word if !command_set => {
                args.command = match word {
                    "connect" => Command::Connect,
                    "status" => Command::Status,
                    "revoke" => Command::Revoke,
                    "banner" => Command::Banner,
                    "doctor" => Command::Doctor,
                    "setup" => Command::Setup,
                    "daemon" => Command::Daemon,
                    "agent-shell" => Command::AgentShell,
                    // only reached through `stonewave server updates|logs` (see `expand_server`)
                    "server-updates" => Command::ServerUpdates,
                    "server-logs" => Command::ServerLogs,
                    other => return Err(format!("unknown command {other}")),
                };
                command_set = true;
            }
            unit if args.command == Command::ServerLogs && args.unit.is_none() => {
                args.unit = Some(unit.to_owned());
            }
            extra => return Err(format!("unexpected argument {extra}")),
        }
    }
    if args.json
        && !matches!(
            args.command,
            Command::Doctor
                | Command::Status
                | Command::ServerUpdates
                | Command::ServerLogs
                | Command::Help
                | Command::Version
        )
    {
        return Err("--json only works with doctor, status, server updates and server logs".into());
    }
    if (args.unit.is_some() || args.since.is_some() || args.errors)
        && args.command != Command::ServerLogs
    {
        return Err("a service name, --since and --errors only work with server logs".into());
    }
    if args.health && args.command != Command::Doctor {
        return Err("--health only works with doctor".into());
    }
    if args.json && args.demo {
        return Err("--json shows the real state; it does not combine with --demo".into());
    }
    if args.demo && !matches!(args.command, Command::Connect | Command::Status) {
        return Err("--demo only works with connect and status".into());
    }
    if (args.account.is_some() || args.relay.is_some() || args.sign_in_only)
        && args.command != Command::Connect
    {
        return Err("--account, --relay and --sign-in-only only work with connect".into());
    }
    if args.demo
        && (args.account.is_some() || args.relay.is_some() || args.sign_in_only || args.yes)
    {
        return Err("--demo talks to nobody, so --account, --relay, --sign-in-only and --yes make no sense with it".into());
    }
    if args.dry_run && args.command == Command::Connect {
        return Err("connect has no --dry-run: `stonewave setup --dry-run` shows the setup, `connect --sign-in-only` only signs in".into());
    }
    let changes_server = matches!(
        args.command,
        Command::Setup | Command::Revoke | Command::Connect
    );
    if (args.dry_run || args.yes) && !changes_server {
        return Err("--dry-run and --yes only work with connect, setup and revoke".into());
    }
    if !args.trust_files.is_empty() && !matches!(args.command, Command::Setup | Command::Connect) {
        return Err("--trust-file only works with connect and setup".into());
    }
    if args.own_logs && args.command != Command::Setup {
        return Err("--own-logs only works with setup".into());
    }
    if args.device.is_some() && args.command != Command::Revoke {
        return Err("--device only works with revoke".into());
    }
    Ok(args)
}

/// `stonewave server check|health|updates|logs|status|setup|revoke` are other names for `doctor`, `doctor --health`, `status`, `setup` and `revoke`:
/// the words are rewritten before parsing, so options, checks and exit codes are exactly those of the old commands.
fn expand_server(raw: Vec<String>) -> Result<Vec<String>, String> {
    if raw.first().map(String::as_str) != Some("server") {
        return Ok(raw);
    }
    let rest = &raw[1..];
    // `--help` anywhere is the help, not an error about the options that came before it
    if rest.iter().any(|a| matches!(a.as_str(), "-h" | "--help")) {
        return Ok(vec!["--help".into()]);
    }
    let mut out: Vec<String> = match rest.first().map(String::as_str) {
        Some("check") => vec!["doctor".into()],
        Some("health") => vec!["doctor".into(), "--health".into()],
        Some("updates") => vec!["server-updates".into()],
        Some("logs") => vec!["server-logs".into()],
        Some(c @ ("status" | "setup" | "revoke")) => vec![c.to_owned()],
        Some("-h" | "--help" | "help") => return Ok(vec!["--help".into()]),
        _ => {
            return Err(
                "server needs one of: check, health, updates, logs, status, setup, revoke".into(),
            );
        }
    };
    out.extend(rest[1..].iter().cloned());
    Ok(out)
}

/// The platform check of the commands that look at a Linux server: `doctor`, `status`, `setup`, `revoke`, `server updates` (and
/// `server logs`, which asks after its own checks of the command line). `None` on Linux and for the commands that are for any machine.
fn server_gate(args: &Args) -> Option<ExitCode> {
    let schema = match args.command {
        Command::Doctor if args.health => Some(health_checks::SCHEMA),
        // `doctor` and `status` have no schema name yet
        Command::Doctor | Command::Status | Command::Setup | Command::Revoke => None,
        Command::ServerUpdates => Some(updates::SCHEMA),
        _ => return None,
    };
    // `status --demo` plays made-up screens and talks to nobody: it is for any machine
    if args.demo {
        return None;
    }
    platform::gate_here(args.json, schema)
}

/// `stonewave server logs [<service>] [--since 1h] [--errors] [--json]`. Exit code 0 also when the journal may not be read: that is one
/// sentence, not a failure. 2 is a wrong command line.
fn server_logs(args: &Args) -> ExitCode {
    let since = match logs::Since::parse(args.since.as_deref().unwrap_or(logs::DEFAULT_SINCE)) {
        Ok(s) => s,
        Err(e) => {
            eprintln!(
                "stonewave: {e}
Try `stonewave --help`."
            );
            return ExitCode::from(2);
        }
    };
    let scope = match args.unit.as_deref().map(logs::valid_unit) {
        None => logs::Scope::System,
        Some(Ok(u)) => logs::Scope::Unit(u),
        Some(Err(e)) => {
            eprintln!(
                "stonewave: {e}
Try `stonewave --help`."
            );
            return ExitCode::from(2);
        }
    };
    // the command line is right; now: is this a server at all?
    if let Some(code) = platform::gate_here(args.json, Some(logs::SCHEMA)) {
        return code;
    }
    let own_files = [setup::DAEMON_DROPIN, setup::SSHD_DROPIN]
        .iter()
        .any(|f| std::path::Path::new(f).exists());
    let parts = logs::local_with_files(
        &doctor::SYSTEM,
        &logs::RealFiles {
            dir: logs::OWN_LOG_DIR,
        },
        own_files,
        &scope,
        since,
        args.errors,
        daemon::now_secs(),
    );
    let name = match &scope {
        logs::Scope::System => "Journal".to_owned(),
        logs::Scope::Unit(u) => u.clone(),
    };
    if args.json {
        let host = flow::Host::detect(None, None, None);
        let now = daemon::now_secs();
        let scope_name = match &scope {
            logs::Scope::System => "system".to_owned(),
            logs::Scope::Unit(u) => format!("unit:{u}"),
        };
        println!(
            "{}",
            logs::to_json(
                &host.name,
                now,
                &scope_name,
                since,
                args.errors,
                false,
                &parts
            )
        );
    } else {
        print!("{}", logs::to_text(&name, since, args.errors, &parts));
    }
    ExitCode::SUCCESS
}

fn env_url(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

/// What `stonewave [--plain] [--lang de|en] [agents]` asks for: the menu. None for any other words.
#[derive(Debug, PartialEq, Eq)]
struct MenuRequest {
    plain: bool,
    lang: Option<agent::menu::Lang>,
    agents: bool,
}

fn menu_request(raw: &[String]) -> Result<Option<MenuRequest>, String> {
    let mut plain = false;
    let mut lang = None;
    let mut lang_error = None;
    let mut words: Vec<&str> = Vec::new();
    let mut it = raw.iter();
    while let Some(a) = it.next() {
        let (flag, inline) = match a.split_once('=') {
            Some(("--lang", v)) => ("--lang", Some(v.to_owned())),
            _ => (a.as_str(), None),
        };
        match flag {
            "--plain" => plain = true,
            "--lang" => match inline.or_else(|| it.next().cloned()) {
                None => lang_error = Some("--lang needs a value".to_owned()),
                Some(v) => match agent::menu::Lang::parse(&v) {
                    Some(l) => lang = Some(l),
                    None => lang_error = Some("--lang: de or en".to_owned()),
                },
            },
            _ => words.push(a.as_str()),
        }
    }
    let agents = words == ["agents"];
    if !(words.is_empty() || agents) {
        return Ok(None);
    }
    match lang_error {
        Some(e) => Err(e),
        None => Ok(Some(MenuRequest {
            plain,
            lang,
            agents,
        })),
    }
}

fn main() -> ExitCode {
    // `stonewave agent ...` has its own words and options
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let raw = match expand_server(raw) {
        Ok(r) => r,
        Err(e) => {
            eprintln!(
                "stonewave: {e}
Try `stonewave --help`."
            );
            return ExitCode::from(2);
        }
    };
    if raw.first().map(String::as_str) == Some("agent") {
        return agent::main(&raw[1..]);
    }
    // `stonewave update` has its own words and options
    if raw.first().map(String::as_str) == Some("update") {
        return update::main(&raw[1..]);
    }
    // sign in, sign out, who am I, my company: `login`, `logout`, `whoami`, `company show`
    if matches!(
        raw.first().map(String::as_str),
        Some("login" | "logout" | "whoami" | "company" | "fleet")
    ) {
        return agent::signin::main(&raw);
    }
    // the menu of coding agents: `stonewave` on a terminal, or `stonewave agents`
    match menu_request(&raw) {
        Err(e) => {
            eprintln!("stonewave: {e}\nTry `stonewave --help`.");
            return ExitCode::from(2);
        }
        Ok(Some(req)) => {
            use crossterm::tty::IsTty;
            let on_terminal = std::io::stdin().is_tty() && std::io::stdout().is_tty();
            let lang = req.lang.unwrap_or_default();
            // `--plain`: one plain screen, nobody is asked anything (scripts and agents never meet a menu)
            if req.plain {
                return if req.agents {
                    agent::menu::main(false, lang)
                } else {
                    agent::menu::start_main(lang)
                };
            }
            if on_terminal {
                // the full-screen menu is German: `--lang de` asks for what it is anyway, only English is refused
                if req.lang == Some(agent::menu::Lang::En) {
                    eprintln!(
                        "stonewave: the full-screen menu is German. `stonewave --plain --lang en` shows the plain menu in English.\nTry `stonewave --help`."
                    );
                    return ExitCode::from(2);
                }
                return agent::tui::main(req.agents);
            }
            if req.agents {
                return agent::menu::main(false, lang);
            }
        }
        Ok(None) => {}
    }
    let args = match parse(raw) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("stonewave: {e}\nTry `stonewave --help`.");
            return ExitCode::from(2);
        }
    };
    // not a Linux server: one calm line and exit code 4, before any check runs (a wrong command line above stays exit 2)
    if let Some(code) = server_gate(&args) {
        return code;
    }
    match args.command {
        Command::Help => {
            println!("stonewave {VERSION} · early build\n");
            println!("{HELP_STATUS}");
            println!();
            print!("{HELP}");
            return ExitCode::SUCCESS;
        }
        Command::Version => {
            println!("stonewave {VERSION} ({COMMIT})");
            return ExitCode::SUCCESS;
        }
        Command::Doctor if args.health => {
            let host = flow::Host::detect(args.host, args.os, args.user);
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            let (root, areas) = health_checks::collect(&doctor::SYSTEM, now);
            if args.json {
                println!("{}", health_checks::to_json(&host.name, root, now, &areas));
            } else {
                print!("{}", health_checks::to_text(&host.name, root, &areas));
            }
            return ExitCode::from(health_checks::exit_code(&areas));
        }
        Command::Doctor if args.json => {
            let host = flow::Host::detect(args.host, args.os, args.user);
            let checks = doctor::run_all(&doctor::SYSTEM);
            println!("{}", doctor::to_json(&host.name, &checks));
            return if doctor::passed(&checks) {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            };
        }
        Command::ServerUpdates => {
            let host = flow::Host::detect(args.host, args.os, args.user);
            let now = daemon::now_secs();
            let (root, areas) = health_checks::collect(&doctor::SYSTEM, now);
            if args.json {
                println!("{}", updates::to_json(&host.name, root, now, &areas));
            } else {
                print!("{}", updates::to_text(&host.name, &areas));
            }
            return ExitCode::from(updates::exit_code(&areas));
        }
        Command::ServerLogs => return server_logs(&args),
        Command::Status if args.json => return status::print_json(),
        Command::Daemon => return daemon::run_daemon(),
        Command::AgentShell => return daemon::run_agent_shell(),
        _ => {}
    }

    let mut term = match term::Term::open(&args.term) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("stonewave: cannot start: {e}");
            return ExitCode::FAILURE;
        }
    };
    let host = flow::Host::detect(args.host, args.os, args.user);
    let mut rng = flow::Rng::new(args.seed);

    let result = match args.command {
        Command::Connect if args.demo => flow::connect(&mut term, &host, &mut rng),
        Command::Connect => {
            let raw = args
                .account
                .or_else(|| env_url("STONEWAVE_ACCOUNT_URL"))
                .unwrap_or_else(|| connect::DEFAULT_ACCOUNT.to_owned());
            let raw_relay = args
                .relay
                .or_else(|| env_url("STONEWAVE_RELAY_URL"))
                .unwrap_or_else(|| connect::DEFAULT_RELAY.to_owned());
            let (account, relay) = match (
                connect::Account::parse(&raw),
                connect::Account::parse(&raw_relay),
            ) {
                (Ok(a), Ok(r)) => (a, r),
                (Err(e), _) | (_, Err(e)) => {
                    drop(term);
                    eprintln!("stonewave: {e}");
                    return ExitCode::from(2);
                }
            };
            // Registering a server changes it. That needs root, and it is kinder to say so before the person signs in.
            if !args.sign_in_only && setup::Sys::euid(&realsys::RealSys) != 0 {
                drop(term);
                eprintln!(
                    "stonewave: connect sets this server up and needs root. Run `sudo stonewave connect` (or add --sign-in-only to only sign in)."
                );
                return ExitCode::from(2);
            }
            let http = connect::Curl {
                allow_plain_http: !account.is_https(),
            };
            let relay_http = connect::Curl {
                allow_plain_http: !relay.is_https(),
            };
            let enrol = flow::Enrol {
                relay: &relay,
                http: &relay_http,
                yes: args.yes,
                trust: Vec::new(),
            };
            let trust = match flow::load_trust_files(&mut term, &args.trust_files) {
                Ok(t) => t,
                Err(()) => return ExitCode::from(2),
            };
            let enrol = flow::Enrol { trust, ..enrol };
            flow::connect_real(
                &mut term,
                &host,
                &account,
                &http,
                (!args.sign_in_only).then_some(&enrol),
            )
        }
        Command::Status if args.demo => flow::status(&mut term, &host),
        Command::Status => status::show(&mut term, &host),
        Command::Revoke => setup_flow::revoke(
            &mut term,
            &host,
            args.dry_run,
            args.yes,
            args.device.as_deref(),
        ),
        Command::Setup => setup_flow::setup(
            &mut term,
            &host,
            &setup_flow::SetupArgs {
                dry_run: args.dry_run,
                yes: args.yes,
                own_logs: args.own_logs,
                trust_files: args.trust_files,
            },
        ),
        Command::Banner => flow::banner_only(&mut term),
        Command::Doctor => flow::doctor(&mut term, &host),
        Command::Help
        | Command::Version
        | Command::Daemon
        | Command::AgentShell
        | Command::ServerUpdates
        | Command::ServerLogs => {
            unreachable!("handled above")
        }
    };
    // Restore the terminal (cursor, colours, raw mode) before any final message.
    drop(term);

    match result {
        Ok(Outcome::Done) => ExitCode::SUCCESS,
        Ok(Outcome::Declined | Outcome::Failed) => ExitCode::from(1),
        Err(term::Error::Interrupted) => {
            eprintln!("\n  stopped · nothing was changed");
            ExitCode::from(130)
        }
        // The reader went away (`stonewave | head`): nothing left to tell anyone.
        Err(term::Error::Io(e)) if e.kind() == std::io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(term::Error::Io(e)) => {
            eprintln!("stonewave: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(args: &[&str]) -> Result<Args, String> {
        parse(args.iter().map(|s| (*s).to_owned()))
    }

    #[test]
    fn default_is_connect() {
        assert_eq!(p(&[]).unwrap().command, Command::Connect);
    }

    #[test]
    fn commands_and_options() {
        let a = p(&[
            "status",
            "--host",
            "srv-1",
            "--os=Ubuntu 24.04",
            "--no-anim",
        ])
        .unwrap();
        assert_eq!(a.command, Command::Status);
        assert_eq!(a.host.as_deref(), Some("srv-1"));
        assert_eq!(a.os.as_deref(), Some("Ubuntu 24.04"));
        assert!(a.term.no_anim);
    }

    #[test]
    fn errors() {
        assert!(p(&["--host"]).is_err());
        assert!(p(&["--bogus"]).is_err());
        assert!(p(&["status", "revoke"]).is_err());
        assert!(p(&["--width", "wide"]).is_err());
        assert!(p(&["deploy"]).is_err());
    }

    #[test]
    fn connect_options() {
        let a = p(&["connect", "--account", "https://a.test"]).unwrap();
        assert_eq!(a.account.as_deref(), Some("https://a.test"));
        assert!(p(&["--demo"]).unwrap().demo);
        assert!(p(&["status", "--demo"]).unwrap().demo);
        assert!(p(&["doctor", "--demo"]).is_err());
        assert!(p(&["status", "--account", "https://a.test"]).is_err());
        assert!(p(&["--demo", "--account", "https://a.test"]).is_err());
        assert!(p(&["connect", "--account"]).is_err());
    }

    #[test]
    fn json_only_for_doctor_and_status() {
        let a = p(&["doctor", "--json"]).unwrap();
        assert_eq!(a.command, Command::Doctor);
        assert!(a.json);
        let a = p(&["status", "--json"]).unwrap();
        assert_eq!(a.command, Command::Status);
        assert!(a.json);
        assert!(p(&["status", "--json", "--demo"]).is_err());
        assert!(p(&["--json"]).is_err());
        assert!(p(&["connect", "--json"]).is_err());
        assert!(p(&["setup", "--json"]).is_err());
    }

    #[test]
    fn health_is_a_doctor_option() {
        let a = p(&["doctor", "--health"]).unwrap();
        assert_eq!(a.command, Command::Doctor);
        assert!(a.health && !a.json);
        assert!(p(&["doctor", "--health", "--json"]).unwrap().json);
        assert!(p(&["status", "--health"]).is_err());
        assert!(p(&["--health"]).is_err());
        assert!(p(&["doctor", "--health", "--demo"]).is_err());
    }

    #[test]
    fn the_menu_request_reads_plain_and_lang() {
        use agent::menu::Lang;
        let r = |a: &[&str]| menu_request(&a.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>());
        let req = |plain, lang, agents| {
            Ok(Some(MenuRequest {
                plain,
                lang,
                agents,
            }))
        };
        assert_eq!(r(&[]), req(false, None, false));
        assert_eq!(r(&["--plain"]), req(true, None, false));
        assert_eq!(
            r(&["--plain", "--lang", "en"]),
            req(true, Some(Lang::En), false)
        );
        assert_eq!(
            r(&["--lang=de", "agents", "--plain"]),
            req(true, Some(Lang::De), true)
        );
        assert_eq!(
            r(&["--plain", "--lang", "fr"]),
            Err("--lang: de or en".into())
        );
        assert_eq!(
            r(&["--plain", "--lang"]),
            Err("--lang needs a value".into())
        );
        // other commands are not the menu, and `--lang` is no option for them
        assert_eq!(r(&["status", "--lang", "fr"]), Ok(None));
        assert!(p(&["status", "--lang", "en"]).is_err());
    }
    #[test]
    fn server_names_are_the_old_commands() {
        let e = |a: &[&str]| expand_server(a.iter().map(|s| (*s).to_owned()).collect());
        assert_eq!(e(&["status", "--json"]).unwrap(), ["status", "--json"]);
        assert_eq!(e(&["server", "check"]).unwrap(), ["doctor"]);
        assert_eq!(
            e(&["server", "health", "--json"]).unwrap(),
            ["doctor", "--health", "--json"]
        );
        assert_eq!(
            e(&["server", "setup", "--dry-run"]).unwrap(),
            ["setup", "--dry-run"]
        );
        assert_eq!(
            e(&["server", "revoke", "--device", "x"]).unwrap(),
            ["revoke", "--device", "x"]
        );
        assert_eq!(e(&["server", "--help"]).unwrap(), ["--help"]);
        assert!(e(&["server"]).is_err());
        assert!(e(&["server", "doctor"]).is_err());
        // only the first word is the group: `status server` stays an error of the parser
        assert!(p(&["status", "server"]).is_err());
    }

    #[test]
    fn help_wins() {
        assert_eq!(p(&["revoke", "--help"]).unwrap().command, Command::Help);
    }
}
