//! `stonewave`: the Stonewave CLI, early build. `stonewave --help` says which commands are real and which are demos; `README.md` has the details.

mod actions;
mod admin;
mod admin_server;
mod agent;
mod agent_shell;
mod apply;
mod b64;
mod banner;
mod checkup;
mod connect;
mod daemon;
mod doctor;
mod flow;
mod health;
mod health_checks;
mod lang;
mod line;
mod logs;
mod no_input;
mod operations;
mod pc_audit;
mod pc_doctor;
mod pc_health;
mod pc_logs;
mod pc_revoke;
mod pc_service;
mod pc_status;
mod pc_updates;
mod platform;
mod realsys;
mod redact;
mod relay;
mod services;
mod services_frame;
mod setup;
mod setup_flow;
mod ssh_cert;
mod sshport;
mod status;
mod style;
mod templates;
mod term;
mod tunnel;
mod ui;
mod update;
mod updates;
#[cfg(windows)]
mod winjob;

use std::process::ExitCode;

use flow::Outcome;
use lang::Lang;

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
    /// `stonewave server services`: what runs on this server (read only).
    ServerServices,
    /// `stonewave module list`: the template modules in this build.
    ModuleList,
    /// `stonewave module check <module>`: is the module's wanted state there (read only).
    ModuleCheck,
    /// `stonewave module plan <module> --param k=v`: what an apply would change (read only).
    ModulePlan,
    /// `stonewave module apply <module> --plan-hash <sha256>`: set the module up (root); `--dry-run` only shows the plan.
    ModuleApply,
    /// `stonewave module remove <module> --plan-hash <sha256>`: undo what an apply set up (root).
    ModuleRemove,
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
    /// `--no-agent-ssh` (`Some(false)`) and `--agent-ssh` (`Some(true)`): setup and connect, whether agents get an SSH door.
    agent_ssh: Option<bool>,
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
    /// `module check|plan <module>`: the module's name (looked up in the embedded modules).
    module: Option<String>,
    /// `--param name=value` (or bare `name=value` after `module apply <module>`): the parameters (checked strictly in `templates`).
    params: Vec<String>,
    /// `--plan-hash <sha256>`: module apply|remove: the plan hash that was shown (and perhaps signed).
    plan_hash: Option<String>,
}

/// What in this program is real and what is a demo. Every command named here must exist (a test checks it).
const HELP_STATUS_EN: &str = "\
Real (they work on this machine or talk to Wave): doctor, connect, setup, revoke, status, daemon, server …, module …, admin …, agent …, agents, update, login, logout, whoami, company …, fleet, account
Demo only (made-up screens, nobody is contacted, nothing changes): connect --demo, status --demo, banner";

const HELP_STATUS_DE: &str = "\
Echt (funktioniert auf diesem Computer oder spricht mit Wave): doctor, connect, setup, revoke, status, daemon, server …, module …, admin …, agent …, agents, update, login, logout, whoami, company …, fleet, account
Nur Demo (erfundene Bilder, niemand wird kontaktiert, nichts ändert sich): connect --demo, status --demo, banner";

/// The help in German, the language of the program unless `--lang en` is given. Same commands, same options, same order as [`HELP_EN`].
const HELP_DE: &str = "\
Aufruf: stonewave [Befehl] [Optionen]

Befehle:
  doctor         Prüft diesen Computer (echt, nur lesen; Linux, Windows, Mac) in vier Gruppen: Rechner (Festplatte, Neustart, Uhr), Verbindung (Konto, Wave), Agenten (installiert, angemeldet, mit Wave verbunden, Schlüssel, letzter Weckruf) und dieses Programm
                 doctor --health: Ist dieser Server gesund? (ausgefallene Dienste, Updates, Festplatte, RAID, SMART, Ports; nur lesen, ohne KI-Modell)
  agents         Die Coding-Agenten auf diesem Computer (das Menü öffnet sich auf dieser Seite); `stonewave` allein im Terminal öffnet die Startseite mit allen Bereichen
  server         Andere Namen für die Server-Befehle: check (doctor), health (doctor --health), services, status, setup, revoke; gleiche Optionen, gleiche Exit-Codes
                 server updates: Welche Updates warten und ob ein Neustart nötig ist (nur lesen; installiert nichts, zeigt den Befehl, den ein Administrator tippen würde). Auf einem Windows-PC nur: ob ein Neustart nötig ist (Windows Update kümmert sich um die Updates)
                 server logs [<Dienst>] [--since 1h] [--errors]: Die letzten Log-Zeilen über journalctl (nur lesen, ohne sudo; bis zu 7d und 200 Zeilen). Auf einem Windows-PC die eigenen Dateien des PCs: `stonewaved` (die Hintergrundaufgabe) und `audit` (das Prüfprotokoll), mit geschwärzten Geheimnissen
                 server services [--json]: Was läuft auf diesem Server? (Stalwart, nginx, Caddy, Kamal-Apps, Forgejo, PostgreSQL, Docker; nur lesen, ändert nichts; was ohne Rechte nicht lesbar ist, steht unter not_collected). Nur auf Linux-Servern
  module         Vorlagen für fehlende Dienste: `module list` zeigt die Module, `module check <modul> [--param name=wert]` sagt je Schritt ok, fehlt, weicht ab oder nicht gelesen, `module plan <modul> --param name=wert` zeigt, was ein Einrichten ändern würde, mit festem plan_hash (beides nur lesen). `module apply <modul> --param name=wert --plan-hash <hash>` richtet es ein, `module remove <modul> --plan-hash <hash>` nimmt zurück, was apply eingerichtet hat (beides braucht sudo; `--dry-run` zeigt nur). Nur auf Linux-Servern
  admin          Übergangs-Unterzeichner für Agenten-Zertifikate: `admin init` (Schlüssel mit Passphrase, nur der öffentliche Teil wird gezeigt) und `admin sign --key <agent.pub> --principal sw.read --valid 15m` laufen auf dem PC des Admins (nur ein Mensch, Passphrase am Terminal; höchstens 1 Stunde, nie sw.elevate oder sw.shell). `admin trust|untrust <Datei>`, `admin list` und `admin revoke-cert <Seriennummer> --key <Fingerabdruck>` laufen am Server (braucht sudo, nur Linux): `stonewave admin --help`
  connect        Mit deinem Stonewave-Konto anmelden, diesen Server bei Wave eintragen und einrichten (braucht sudo). Auf einem Windows-PC trägt es den PC bei Wave ein, legt den Schlüssel nur für dein Konto ab und startet eine Hintergrundaufgabe deines Benutzers (ohne Administratorrechte): Der PC ist online, solange du in Windows angemeldet bist, meldet jede Minute seinen Zustand und nimmt nichts von Wave an
  setup          Diesen Server einrichten: Agenten-Benutzer, Agenten-SSH, Daemon, Audit-Log (braucht sudo; --dry-run schaut nur)
  revoke         Allen Agenten den Zugang zu diesem Server nehmen, auch ohne Internet (braucht sudo). Auf einem Windows-PC: den PC von Wave trennen (ohne Administratorrechte)
  status         Die Leitung zu Wave, der Agenten-SSH und der letzte Gesundheitsbericht; auf einem Windows-PC der Zustand dieses PCs (--demo: erfundene Bilder)
  daemon         Der Daemon auf einem verbundenen Server (der Dienst startet ihn; du tippst ihn selten). Auf einem Windows-PC ist es der Hintergrundteil: nur Gesundheitsbericht nach außen, jedes `open` von Wave wird abgelehnt
  banner         Spielt das Banner ab (eine Demo: niemand wird kontaktiert, nichts ändert sich)
  agent          Einen Coding-Agenten auf diesem Computer mit Wave verbinden: `stonewave agent --help` (connect, status, rotate, disconnect, run, station)
  update         Dieses Programm auf die neueste Version bringen, mit den Prüfungen der Installer: `stonewave update --check` schaut nur, `stonewave update --help` zeigt den Rest
  login          Einmal mit deinem Stonewave-Konto anmelden (der Browser öffnet sich, die vier Wörter bleiben auf dem Bildschirm); die Anmeldung liegt nur im Schlüsselbund dieses Computers
  logout         Die Anmeldung von diesem Computer löschen und im Konto beenden
  whoami         Wer du bist und in welcher Firma (--json: stonewave.whoami/1); `stonewave login --help` hat die Einzelheiten
  company show   Name, Mitglieder, Module und Einheiten deiner Firma (--json: stonewave.company/1)
  fleet          Deine Agenten (Art, wie es ihnen geht, woran sie arbeiten) und die offenen Freigaben, nur lesen (--json: stonewave.fleet/1)
  account        Dein Konto: Name, Firma, Plan, gültig bis und der Link ins Portal (--json: stonewave.account/1)
  actions        Alles, was dieses Programm kann, als eine Liste (--json: stonewave.actions/1, für Agenten und Skripte; --area <Bereich>)

Optionen:
  --lang <de|en> Die Sprache aller Texte für Menschen (Standard: de); vor oder nach dem Befehl. JSON ändert sich nicht.
  --health       doctor: die Gesundheitsprüfung statt der Verbindungsprüfung (Text, oder JSON mit --json)
  --since <Zeit> server logs: wie weit zurück: 30m, 1h oder 2d, bis zu 7d (Standard 1h)
  --errors       server logs: nur Fehler
  --param <name=wert>  module check, plan, apply: ein Parameter des Moduls (mehrmals möglich; streng geprüft, nur kleine einfache Zeichen)
  --plan-hash <hash>  module apply, remove: der plan_hash (bei remove: remove_plan_hash), den `module plan` gezeigt hat; stimmt er nicht, wird nichts geändert
  --json         doctor, status, server updates, server logs, server services, module list|check|plan|apply|remove: ein JSON-Objekt statt des Bildschirms (für Agenten und Skripte)
  --account <url>  connect: Adresse des Kontos (oder STONEWAVE_ACCOUNT_URL); nur https
  --demo         connect, status: die erfundenen Bilder abspielen, niemanden kontaktieren
  --relay <url>  connect: Adresse des Wave-Relays (oder STONEWAVE_RELAY_URL); nur https
  --sign-in-only connect: nur anmelden; nichts eintragen, nichts ändern
  --dry-run      setup, revoke, module apply|remove: zeigen, was sich ändern würde, nichts ändern
  --yes          connect, setup, revoke: ohne Nachfrage ausführen
  --trust-file <Datei>  connect, setup: öffentliche Schlüssel der Admin-Geräte, denen vertraut wird (einer pro Zeile)
  --no-agent-ssh connect, setup: kein SSH-Zugang für Agenten; der Server meldet nur an Wave (bleibt so, bis --agent-ssh)
  --agent-ssh    connect, setup: den SSH-Zugang der Agenten wieder einschalten
  --own-logs     setup: dem Agenten erlauben, die Logs unseres eigenen Dienstes zu lesen (der Daemon und der Agenten-sshd schreiben nach /var/log/stonewave/); ohne das fragt setup, und die Antwort ist nein
  --device <Name>      revoke: nur dieses Admin-Gerät entfernen
  --no-anim      Nur die Endzustände (auch NO_COLOR, STONEWAVE_NO_ANIM=1, TERM=dumb, Pipes)
  --host <Name>  Demo: der angezeigte Host-Name
  --os <Name>    Demo: das angezeigte Betriebssystem
  --user <Name>  Demo: der angezeigte Benutzer
  --plain        Die Startseite als Text (mit `agents`: die Agentenliste), nichts wird gefragt (für Skripte und Agenten)
  --no-input     Nie fragen und nie das Menü öffnen (auch STONEWAVE_NO_INPUT=1). Was fragen würde, endet mit Exit-Code 2 und nennt die fehlende Angabe, meist --yes
  -h, --help     Diese Hilfe
  -V, --version  Version

Exit-Codes von connect, doctor, status und server …: 0 in Ordnung, 1 ein Befund oder ein Fehler, 2 ein falscher Befehl,
  4 nicht für diese Maschine: Auf einem Windows-PC, einem Mac oder jedem System, das nicht Linux ist, sagen diese Befehle das in einer Zeile und prüfen nichts
  (mit --json: \"applicable\": false, \"reason\": \"not_linux\"). Ausnahme: `doctor` (auch `server check`, auch mit --json) läuft auch auf einem Windows-PC und einem Mac, mit eigenen Prüfungen und den Exit-Codes 0 und 1;
  Auch `connect` (und `connect --sign-in-only`), `status` und `daemon` laufen auf einem Windows-PC, als Anmeldung, Zustand und Hintergrundteil des PCs (`status` zeigt dort Verbindung, Hintergrundaufgabe und letzten Bericht dieses PCs). Auch `revoke` läuft dort: Es trennt den PC von Wave in einem Schritt, ohne Administratorrechte und ohne Internet (die Hintergrundaufgabe wird beendet und entfernt, der Schlüssel bleibt; `stonewave connect` verbindet den PC wieder). Ebenso `server logs` und `server updates` (die eigenen Log-Dateien des PCs, und ob ein Neustart nötig ist; Windows Update selbst wird nicht gelesen). `doctor --health`, `setup`, `agent-shell` und `revoke --device` sagen dort weiter Exit-Code 4, und ein Mac sagt es für alle außer `doctor`.
  `connect --demo` und `status --demo` sind davon nicht betroffen: Sie zeigen nur erfundene Bilder und laufen überall.
  `stonewave update` nutzt 3 für \"abgelehnt\".

Aufnahme (Screenshots und GIFs):
  --autoplay       Fragen selbst beantworten
  --record <Datei> Zusätzlich eine asciicast-v2-Datei schreiben
  --live           An Ort und Stelle zeichnen, auch wenn die Ausgabe kein Terminal ist
  --width <Spalten> Breite, wenn die Ausgabe kein Terminal ist (Standard 80)
  --seed <n>       Immer dieselben Demo-Codes und -Wörter
";

const HELP_EN: &str = "\
Usage: stonewave [command] [options]

Commands:
  doctor         Check this computer (real, read only; Linux, Windows, Mac) in four groups: the machine (disk, restart, clock), the connection (account, Wave), agents (installed, signed in, connected to Wave, key, last wake-up) and this program
                 doctor --health: is this server healthy? (failed units, updates, disk, RAID, SMART, ports; read only, no model)
  agents         The coding agents on this computer (the menu opens on that page); `stonewave` alone on a terminal opens the start page with all areas
  server         Other names for the server commands: check (doctor), health (doctor --health), services, status, setup, revoke; same options, same exit codes
                 server updates: which updates wait and whether a reboot is needed (read only; installs nothing, shows the command an admin would type). On a Windows PC only whether a restart is needed (Windows Update looks after the updates)
                 server logs [<service>] [--since 1h] [--errors]: the last log lines through journalctl (read only, no sudo; up to 7d and 200 lines). On a Windows PC the own files of the PC: `stonewaved` (the background task) and `audit` (the audit log), with secrets blacked out
                 server services [--json]: what runs on this server? (Stalwart, nginx, Caddy, Kamal apps, Forgejo, PostgreSQL, Docker; read only, changes nothing; what cannot be read without rights is listed under not_collected). Linux servers only
  module         Templates for missing services: `module list` shows the modules, `module check <module> [--param name=value]` says per step ok, missing, differs or not collected, `module plan <module> --param name=value` shows what a setup would change, with a stable plan_hash (both read only). `module apply <module> --param name=value --plan-hash <hash>` sets it up, `module remove <module> --plan-hash <hash>` undoes what apply set up (both need sudo; `--dry-run` only shows). Linux servers only
  admin          Interim signer for agent certificates: `admin init` (key with a passphrase, only the public half is shown) and `admin sign --key <agent.pub> --principal sw.read --valid 15m` run on the admin's PC (people only, passphrase on the terminal; 1 hour at most, never sw.elevate or sw.shell). `admin trust|untrust <file>`, `admin list` and `admin revoke-cert <serial> --key <fingerprint>` run on the server (needs sudo, Linux only): `stonewave admin --help`
  connect        Sign in with your Stonewave account, register this server with Wave and set it up (needs sudo). On a Windows PC it enrols the PC with Wave, keeps the key for your account only and starts a background task of your user (no administrator rights): the PC is online while you are signed in to Windows, reports its state every minute and accepts nothing from Wave
  setup          Set up this server: agent user, agent SSH, daemon, audit log (needs sudo; --dry-run only looks)
  revoke         Revoke all agent access on this server, also without internet (needs sudo). On a Windows PC: disconnect the PC from Wave (no administrator rights)
  status         The line to Wave, the agent SSH and the last health report; on a Windows PC the state of this PC (--demo: made-up screens)
  daemon         The daemon on a connected server (the service starts it; you rarely type it). On a Windows PC it is the background part: it only sends the health report out and refuses every `open` from Wave
  banner         Play the banner (a demo: nothing is contacted, nothing changes)
  agent          Connect a coding agent on this machine to Wave: `stonewave agent --help` (connect, status, rotate, disconnect, run, station)
  update         Bring this program to the newest release, with the installers' checks: `stonewave update --check` only looks, `stonewave update --help` has the rest
  login          Sign in once with your Stonewave account (the browser opens, the four words stay on the screen); the sign-in lives only in the keychain of this computer
  logout         Delete the sign-in from this computer and end it in the account
  whoami         Who you are and which company (--json: stonewave.whoami/1); `stonewave login --help` has the details
  company show   Name, members, modules and units of your company (--json: stonewave.company/1)
  fleet          Your agents (kind, how they are, what they work on) and the open approvals, read only (--json: stonewave.fleet/1)
  account        Your account: name, company, plan, valid until and the link to the portal (--json: stonewave.account/1)
  actions        Everything this program does, as one list (--json: stonewave.actions/1, for agents and scripts; --area <area>)

Options:
  --lang <de|en> The language of all text for people (default: de); before or after the command. JSON does not change.
  --health       doctor: the health group instead of the connect checks (plain text, or JSON with --json)
  --since <time> server logs: how far back: 30m, 1h or 2d, up to 7d (default 1h)
  --errors       server logs: only errors
  --param <name=value>  module check, plan, apply: a parameter of the module (repeatable; checked strictly, plain lower case characters only)
  --plan-hash <hash>  module apply, remove: the plan_hash (for remove: the remove_plan_hash) that `module plan` showed; if it does not match, nothing is changed
  --json         doctor, status, server updates, server logs, server services, module list|check|plan|apply|remove: print one JSON object instead of the screen (for agents and scripts)
  --account <url>  connect: address of the account (or STONEWAVE_ACCOUNT_URL); https only
  --demo         connect, status: play the made-up screens, talk to nobody
  --relay <url>  connect: address of the Wave relay (or STONEWAVE_RELAY_URL); https only
  --sign-in-only connect: only sign in; register nothing, change nothing
  --dry-run      setup, revoke, module apply|remove: show what would change, change nothing
  --yes          connect, setup, revoke: do it without asking
  --trust-file <file>  connect, setup: public keys of admin devices to trust (one per line)
  --no-agent-ssh connect, setup: no SSH for agents; the server only reports to Wave (stays so until --agent-ssh)
  --agent-ssh    connect, setup: switch the SSH for agents on again
  --own-logs     setup: let the agent read the logs of our own service (the daemon and the agent sshd write to /var/log/stonewave/); without it setup asks, and the answer is no
  --device <name>      revoke: only remove this admin device
  --no-anim      Final states only (also NO_COLOR, STONEWAVE_NO_ANIM=1, TERM=dumb, pipes)
  --host <name>  Demo: host name to show
  --os <name>    Demo: OS to show
  --user <name>  Demo: user to show
  --plain        The start page as text (with `agents`: the agents list), nothing is asked (for scripts and agents)
  --no-input     Never ask and never open the menu (also STONEWAVE_NO_INPUT=1). What would ask ends with exit code 2 and names what is missing, mostly --yes
  -h, --help     This help
  -V, --version  Version

Exit codes of connect, doctor, status and server …: 0 fine, 1 a finding or an error, 2 a wrong command line,
  4 not for this machine: on a Windows PC, a Mac or any system that is not Linux these commands say so in one line and check nothing
  (with --json: \"applicable\": false, \"reason\": \"not_linux\"). Exception: `doctor` (also `server check`, also with --json) also runs on a Windows PC and a Mac, with checks of its own and exit codes 0 and 1;
  `connect` (and `connect --sign-in-only`), `status` and `daemon` run on a Windows PC too, as the sign-in, state and background part of the PC (`status` shows the line, the background task and the last report of this PC there). `revoke` runs there too: it disconnects the PC from Wave in one step, without administrator rights and without internet (the background task is ended and removed, the key stays; `stonewave connect` connects the PC again). So do `server logs` and `server updates` (the own log files of the PC, and whether a restart is needed; Windows Update itself is not read). `doctor --health`, `setup`, `agent-shell` and `revoke --device` still say exit code 4 there, and a Mac says it for all of them but `doctor`.
  `connect --demo` and `status --demo` are not affected: they only show made-up screens and run anywhere.
  `stonewave update` uses 3 for \"refused\".

Recording (screenshots and GIFs):
  --autoplay       Answer prompts by itself
  --record <file>  Also write an asciicast v2 file
  --live           Draw in place even when output is not a terminal
  --width <cols>   Width when output is not a terminal (default 80)
  --seed <n>       Same demo code and words every time
";

fn help_text(lang: Lang) -> (&'static str, &'static str) {
    lang.pick((HELP_STATUS_DE, HELP_DE), (HELP_STATUS_EN, HELP_EN))
}

/// The last line of every error about the command line: where the help is.
fn try_help(lang: Lang) -> &'static str {
    lang.pick("Hilfe: `stonewave --help`.", "Try `stonewave --help`.")
}

/// The command line, or what is wrong with it in words of `lang` (German unless `--lang en`; exit code 2 either way).
#[cfg(test)]
fn parse(raw: impl IntoIterator<Item = String>, lang: Lang) -> Result<Args, String> {
    let args = read(raw, lang)?;
    check(&args, lang)?;
    Ok(args)
}

/// The words and options of a command line: which command, with what. Whether they go together is [`check`]'s.
fn read(raw: impl IntoIterator<Item = String>, lang: Lang) -> Result<Args, String> {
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
        agent_ssh: None,
        trust_files: Vec::new(),
        device: None,
        unit: None,
        since: None,
        errors: false,
        module: None,
        params: Vec::new(),
        plan_hash: None,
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
            inline.clone().or_else(|| it.next()).ok_or_else(|| {
                lang.pick(
                    format!("{name} braucht einen Wert"),
                    format!("{name} needs a value"),
                )
            })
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
            "--no-agent-ssh" | "--agent-ssh" => {
                let on = flag == "--agent-ssh";
                if args.agent_ssh.is_some_and(|was| was != on) {
                    return Err(lang
                        .pick(
                            "--agent-ssh und --no-agent-ssh gehen nicht zusammen",
                            "--agent-ssh and --no-agent-ssh do not go together",
                        )
                        .into());
                }
                args.agent_ssh = Some(on);
            }
            "--trust-file" => args.trust_files.push(value("--trust-file")?),
            "--device" => args.device = Some(value("--device")?),
            "--since" => args.since = Some(value("--since")?),
            "--errors" => args.errors = true,
            "--param" => args.params.push(value("--param")?),
            "--plan-hash" => args.plan_hash = Some(value("--plan-hash")?),
            "--autoplay" => args.term.autoplay = true,
            "--live" => args.term.force_live = true,
            "--record" => args.term.record = Some(value("--record")?.into()),
            "--width" => {
                let v = value("--width")?;
                let w: u16 = v.parse().map_err(|_| {
                    lang.pick(
                        format!("--width: keine Zahl: {v}"),
                        format!("--width: not a number: {v}"),
                    )
                })?;
                args.term.width = Some(w.clamp(40, 400));
            }
            "--seed" => {
                let v = value("--seed")?;
                args.seed = Some(v.parse().map_err(|_| {
                    lang.pick(
                        format!("--seed: keine Zahl: {v}"),
                        format!("--seed: not a number: {v}"),
                    )
                })?);
            }
            "--host" => args.host = Some(value("--host")?),
            "--os" => args.os = Some(value("--os")?),
            "--user" => args.user = Some(value("--user")?),
            s if s.starts_with('-') => {
                return Err(lang.pick(
                    format!("unbekannte Option {s}"),
                    format!("unknown option {s}"),
                ));
            }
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
                    "server-services" => Command::ServerServices,
                    // only reached through `stonewave module list|check|plan` (see `expand_server`)
                    "module-list" => Command::ModuleList,
                    "module-check" => Command::ModuleCheck,
                    "module-plan" => Command::ModulePlan,
                    "module-apply" => Command::ModuleApply,
                    "module-remove" => Command::ModuleRemove,
                    other => {
                        return Err(lang.pick(
                            format!("unbekannter Befehl {other}"),
                            format!("unknown command {other}"),
                        ));
                    }
                };
                command_set = true;
            }
            unit if args.command == Command::ServerLogs && args.unit.is_none() => {
                args.unit = Some(unit.to_owned());
            }
            name if matches!(
                args.command,
                Command::ModuleCheck
                    | Command::ModulePlan
                    | Command::ModuleApply
                    | Command::ModuleRemove
            ) && args.module.is_none() =>
            {
                args.module = Some(name.to_owned());
            }
            // `module apply web domain=example.com`: a bare `name=value` is a parameter
            kv if args.command == Command::ModuleApply && kv.contains('=') => {
                args.params.push(kv.to_owned());
            }
            extra => {
                return Err(lang.pick(
                    format!("unerwartetes Argument {extra}"),
                    format!("unexpected argument {extra}"),
                ));
            }
        }
    }
    Ok(args)
}

/// Whether the options fit the command.
fn check(args: &Args, lang: Lang) -> Result<(), String> {
    if args.json
        && !matches!(
            args.command,
            Command::Doctor
                | Command::Status
                | Command::ServerUpdates
                | Command::ServerLogs
                | Command::ServerServices
                | Command::ModuleList
                | Command::ModuleCheck
                | Command::ModulePlan
                | Command::ModuleApply
                | Command::ModuleRemove
                | Command::Help
                | Command::Version
        )
    {
        return Err(lang
            .pick(
                "--json geht nur mit doctor, status, server updates, server logs, server services und module",
                "--json only works with doctor, status, server updates, server logs, server services and module",
            )
            .into());
    }
    let changes_module = matches!(args.command, Command::ModuleApply | Command::ModuleRemove);
    let is_module = changes_module
        || matches!(
            args.command,
            Command::ModuleList | Command::ModuleCheck | Command::ModulePlan
        );
    if !args.params.is_empty()
        && !matches!(
            args.command,
            Command::ModuleCheck | Command::ModulePlan | Command::ModuleApply
        )
    {
        return Err(lang
            .pick(
                "--param geht nur mit module check, module plan und module apply",
                "--param only works with module check, module plan and module apply",
            )
            .into());
    }
    if args.plan_hash.is_some() && !changes_module {
        return Err(lang
            .pick(
                "--plan-hash geht nur mit module apply und module remove",
                "--plan-hash only works with module apply and module remove",
            )
            .into());
    }
    if is_module && args.command != Command::ModuleList && args.module.is_none() {
        return Err(lang
            .pick(
                "module check, plan, apply und remove brauchen den Namen eines Moduls (`stonewave module list`)",
                "module check, plan, apply and remove need the name of a module (`stonewave module list`)",
            )
            .into());
    }
    if is_module && (args.health || args.demo || args.yes || (args.dry_run && !changes_module)) {
        return Err(lang
            .pick(
                "module list, check und plan kennen nur --json und --param (sie ändern nichts); apply und remove kennen --plan-hash, --dry-run und --json",
                "module list, check and plan only know --json and --param (they change nothing); apply and remove know --plan-hash, --dry-run and --json",
            )
            .into());
    }
    if (args.unit.is_some() || args.since.is_some() || args.errors)
        && args.command != Command::ServerLogs
    {
        return Err(lang
            .pick(
                "Ein Dienstname, --since und --errors gehen nur mit server logs",
                "a service name, --since and --errors only work with server logs",
            )
            .into());
    }
    if args.health && args.command != Command::Doctor {
        return Err(lang
            .pick(
                "--health geht nur mit doctor",
                "--health only works with doctor",
            )
            .into());
    }
    if args.json && args.demo {
        return Err(lang
            .pick(
                "--json zeigt den echten Zustand und passt nicht zu --demo",
                "--json shows the real state; it does not combine with --demo",
            )
            .into());
    }
    if args.demo && !matches!(args.command, Command::Connect | Command::Status) {
        return Err(lang
            .pick(
                "--demo geht nur mit connect und status",
                "--demo only works with connect and status",
            )
            .into());
    }
    if (args.account.is_some() || args.relay.is_some() || args.sign_in_only)
        && args.command != Command::Connect
    {
        return Err(lang
            .pick(
                "--account, --relay und --sign-in-only gehen nur mit connect",
                "--account, --relay and --sign-in-only only work with connect",
            )
            .into());
    }
    if args.demo
        && (args.account.is_some() || args.relay.is_some() || args.sign_in_only || args.yes)
    {
        return Err(lang.pick("--demo spricht mit niemandem, deshalb passen --account, --relay, --sign-in-only und --yes nicht dazu", "--demo talks to nobody, so --account, --relay, --sign-in-only and --yes make no sense with it").into());
    }
    if args.dry_run && args.command == Command::Connect {
        return Err(lang.pick("connect hat kein --dry-run: `stonewave setup --dry-run` zeigt die Einrichtung, `connect --sign-in-only` meldet nur an", "connect has no --dry-run: `stonewave setup --dry-run` shows the setup, `connect --sign-in-only` only signs in").into());
    }
    let changes_server = matches!(
        args.command,
        Command::Setup | Command::Revoke | Command::Connect
    ) || changes_module;
    if (args.dry_run || args.yes) && !changes_server {
        return Err(lang
            .pick(
                "--dry-run und --yes gehen nur mit connect, setup und revoke",
                "--dry-run and --yes only work with connect, setup and revoke",
            )
            .into());
    }
    if !args.trust_files.is_empty() && !matches!(args.command, Command::Setup | Command::Connect) {
        return Err(lang
            .pick(
                "--trust-file geht nur mit connect und setup",
                "--trust-file only works with connect and setup",
            )
            .into());
    }
    if args.agent_ssh.is_some() && !matches!(args.command, Command::Setup | Command::Connect) {
        return Err(lang
            .pick(
                "--agent-ssh und --no-agent-ssh gehen nur mit connect und setup",
                "--agent-ssh and --no-agent-ssh only work with connect and setup",
            )
            .into());
    }
    if args.agent_ssh.is_some() && args.sign_in_only {
        return Err(lang
            .pick(
                "--sign-in-only richtet nichts ein: ohne --agent-ssh und --no-agent-ssh",
                "--sign-in-only sets nothing up: leave out --agent-ssh and --no-agent-ssh",
            )
            .into());
    }
    if args.own_logs && args.command != Command::Setup {
        return Err(lang
            .pick(
                "--own-logs geht nur mit setup",
                "--own-logs only works with setup",
            )
            .into());
    }
    if args.device.is_some() && args.command != Command::Revoke {
        return Err(lang
            .pick(
                "--device geht nur mit revoke",
                "--device only works with revoke",
            )
            .into());
    }
    Ok(())
}

/// `stonewave server check|health|updates|logs|services|status|setup|revoke` are other names for `doctor`, `doctor --health`, `status`, `setup` and `revoke`:
/// the words are rewritten before parsing, so options, checks and exit codes are exactly those of the old commands.
fn expand_server(raw: Vec<String>, lang: Lang) -> Result<Vec<String>, String> {
    if raw.first().map(String::as_str) == Some("module") {
        return expand_module(raw, lang);
    }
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
        Some("services") => vec!["server-services".into()],
        Some(c @ ("status" | "setup" | "revoke")) => vec![c.to_owned()],
        Some("-h" | "--help" | "help") => return Ok(vec!["--help".into()]),
        _ => {
            return Err(lang
                .pick(
                    "server braucht eins von: check, health, updates, logs, services, status, setup, revoke",
                    "server needs one of: check, health, updates, logs, services, status, setup, revoke",
                )
                .into());
        }
    };
    out.extend(rest[1..].iter().cloned());
    Ok(out)
}

/// `stonewave module list|check|plan|apply|remove` become one internal command word each, like the server words.
fn expand_module(raw: Vec<String>, lang: Lang) -> Result<Vec<String>, String> {
    let rest = &raw[1..];
    if rest.iter().any(|a| matches!(a.as_str(), "-h" | "--help")) {
        return Ok(vec!["--help".into()]);
    }
    let word = match rest.first().map(String::as_str) {
        Some("list") => "module-list",
        Some("check") => "module-check",
        Some("plan") => "module-plan",
        Some("apply") => "module-apply",
        Some("remove") => "module-remove",
        Some("help") => return Ok(vec!["--help".into()]),
        _ => {
            return Err(lang
                .pick(
                    "module braucht eins von: list, check, plan, apply, remove",
                    "module needs one of: list, check, plan, apply, remove",
                )
                .into());
        }
    };
    let mut out = vec![word.to_owned()];
    out.extend(rest[1..].iter().cloned());
    Ok(out)
}

/// The platform check of the commands that look at a Linux server: `doctor`, `status`, `setup`, `revoke`, `server updates` (and
/// `server logs`, which asks after its own checks of the command line). `None` on Linux and for the commands that are for any machine.
/// Plain `doctor` is also let through on a Windows PC and on a Mac (`checkup.rs`); `connect` and `daemon` also on a Windows PC: they have
/// a PC mode there (`flow.rs`, `daemon.rs`).
fn server_gate(args: &Args, lang: Lang) -> Option<ExitCode> {
    server_gate_in(
        &platform::Os::current(),
        args,
        lang,
        &mut std::io::stdout().lock(),
    )
    .map(ExitCode::from)
}

/// [`server_gate`] for any system, printing to `out`: the system is a parameter so the tests cover every case on every runner.
fn server_gate_in(
    os: &platform::Os,
    args: &Args,
    lang: Lang,
    out: &mut impl std::io::Write,
) -> Option<u8> {
    let schema = match args.command {
        Command::Doctor if args.health => Some(health_checks::SCHEMA),
        // plain `doctor` (and `server check`, which is the same command) has checks of its own on a Windows PC and on a Mac
        Command::Doctor if platform::has_doctor(os) => return None,
        // `connect` (also `--sign-in-only`) enrols a Windows PC (`flow.rs`, PC mode); on a Mac it is still for a Linux server only.
        // `connect --demo` is for any machine
        Command::Connect if platform::has_pc_connect(os) => return None,
        // `daemon` is the background part of a Windows PC there (`daemon.rs`, PC mode); `agent-shell` is the forced command of the agent sshd
        // of a Linux server and means nothing on a PC
        Command::Daemon if platform::has_pc_daemon(os) => return None,
        // `status` shows the state of the PC there (`pc_status.rs`); `status --demo` is let through below like everywhere
        Command::Status if platform::has_pc_status(os) => return None,
        // `revoke` disconnects a Windows PC there (`pc_revoke.rs`); `revoke --device` is for admin devices of a Linux server
        Command::Revoke if platform::has_pc_revoke(os) && args.device.is_none() => return None,
        // `server updates` asks Windows about a restart there (`pc_updates.rs`)
        Command::ServerUpdates if platform::has_pc_updates(os) => return None,
        Command::Doctor => Some(doctor::SCHEMA),
        Command::Status => Some(status::SCHEMA),
        Command::Setup
        | Command::Revoke
        | Command::Connect
        | Command::Daemon
        | Command::AgentShell => None,
        Command::ServerUpdates => Some(updates::SCHEMA),
        // no PC variant: a Windows PC says exit 4 like for `doctor --health`
        Command::ServerServices => Some(services::SCHEMA),
        // `module list` only shows what is in this program and runs anywhere; check and plan look at a Linux server
        Command::ModuleCheck => Some(templates::CHECK_SCHEMA),
        Command::ModulePlan => Some(templates::PLAN_SCHEMA),
        Command::ModuleApply => Some(apply::APPLY_SCHEMA),
        Command::ModuleRemove => Some(apply::REMOVE_SCHEMA),
        _ => return None,
    };
    // `status --demo` plays made-up screens and talks to nobody: it is for any machine
    if args.demo {
        return None;
    }
    platform::gate(os, args.json, schema, lang, out)
}

/// With `--no-input`: `connect` (which registers this machine), `setup` and `revoke` ask before they change anything unless `--yes` is given.
/// A dry run, `--sign-in-only` and the demos change nothing and ask nothing. `None` lets the command go on.
fn no_input_guard(args: &Args, lang: Lang) -> Option<ExitCode> {
    if !no_input::on() || args.yes || args.demo || args.dry_run {
        return None;
    }
    let name = match args.command {
        Command::Connect if !args.sign_in_only => "connect",
        Command::Setup => "setup",
        Command::Revoke => "revoke",
        _ => return None,
    };
    Some(no_input::refuse(lang, args.json, name, "--yes"))
}

/// The platform check of `server logs`, which asks after its own checks of the command line: a Windows PC reads its own files
/// (`pc_logs.rs`), everything that is not Linux says the calm sentence. `None` lets the command go on.
fn logs_gate_in(
    os: &platform::Os,
    json: bool,
    lang: Lang,
    out: &mut impl std::io::Write,
) -> Option<u8> {
    if platform::has_pc_logs(os) {
        return None;
    }
    platform::gate(os, json, Some(logs::SCHEMA), lang, out)
}

/// `stonewave module check|plan <module> [--param k=v]`: read only. 2 is a wrong command line (unknown module, bad parameter).
fn module_run(args: &Args, lang: Lang) -> ExitCode {
    let wrong = |msg: &str| {
        eprintln!("stonewave: {msg}\n{}", try_help(lang));
        ExitCode::from(2)
    };
    let name = args.module.as_deref().unwrap_or("");
    let module = match templates::load(name) {
        Some(Ok(m)) => m,
        Some(Err(_)) => {
            return wrong(lang.pick(
                "das Manifest dieses Moduls ist ungültig (ein Fehler in diesem Programm)",
                "the manifest of this module is invalid (a bug in this program)",
            ));
        }
        None => {
            return wrong(lang.pick(
                "kein solches Modul (`stonewave module list` zeigt die Module)",
                "no such module (`stonewave module list` shows the modules)",
            ));
        }
    };
    let plan = args.command == Command::ModulePlan;
    let params = match templates::resolve_params(&module, &args.params, plan) {
        Ok(p) => p,
        Err(e) => return wrong(e.text(lang)),
    };
    let now = daemon::now_secs();
    if plan {
        match templates::plan(&doctor::SYSTEM, &module, &params) {
            Ok(pl) if args.json => println!("{}", templates::plan_json(now, &module, &params, &pl)),
            Ok(pl) => print!("{}", templates::plan_text(&module, &params, &pl, lang)),
            Err(_) => {
                return wrong(lang.pick(
                    "ein nötiger Parameter fehlt",
                    "a required parameter is missing",
                ));
            }
        }
    } else {
        let run = templates::check(&doctor::SYSTEM, &module, &params);
        if args.json {
            println!("{}", templates::check_json(now, &module, &params, &run));
        } else {
            print!("{}", templates::check_text(&module, &params, &run, lang));
        }
    }
    ExitCode::SUCCESS
}

/// `stonewave module apply|remove <module> --plan-hash <sha256> [--dry-run]`: changes this machine (root). Exit codes: 0 done (or nothing to do),
/// 1 a step failed or the check afterwards is not all ok, 2 a wrong command line or a missing hash, 3 the plan is not the one with that hash,
/// 4 not root (and not Linux, see the platform gate).
fn module_change(args: &Args, lang: Lang) -> ExitCode {
    let wrong = |msg: &str| {
        eprintln!("stonewave: {msg}\n{}", try_help(lang));
        ExitCode::from(2)
    };
    let module = match templates::load(args.module.as_deref().unwrap_or("")) {
        Some(Ok(m)) => m,
        Some(Err(_)) => {
            return wrong(lang.pick(
                "das Manifest dieses Moduls ist ungültig (ein Fehler in diesem Programm)",
                "the manifest of this module is invalid (a bug in this program)",
            ));
        }
        None => {
            return wrong(lang.pick(
                "kein solches Modul (`stonewave module list` zeigt die Module)",
                "no such module (`stonewave module list` shows the modules)",
            ));
        }
    };
    let apply_cmd = args.command == Command::ModuleApply;
    let params = match templates::resolve_params(&module, &args.params, apply_cmd) {
        Ok(p) => p,
        Err(e) => return wrong(e.text(lang)),
    };
    let given = args.plan_hash.as_deref();
    let report = if apply_cmd {
        apply::apply(&apply::RealHost, &module, &params, given, args.dry_run)
    } else {
        apply::remove(&apply::RealHost, &module, given, args.dry_run)
    };
    if args.json {
        println!("{}", apply::report_json(daemon::now_secs(), &report));
    } else {
        print!("{}", apply::report_text(&report, lang));
    }
    ExitCode::from(report.exit_code())
}

/// `stonewave server logs [<service>] [--since 1h] [--errors] [--json]`. Exit code 0 also when the journal may not be read: that is one
/// sentence, not a failure. 2 is a wrong command line.
fn server_logs(args: &Args, lang: Lang) -> ExitCode {
    let since =
        match logs::Since::parse_in(args.since.as_deref().unwrap_or(logs::DEFAULT_SINCE), lang) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("stonewave: {e}\n{}", try_help(lang));
                return ExitCode::from(2);
            }
        };
    let scope = match args.unit.as_deref().map(|u| logs::valid_unit_in(u, lang)) {
        None => logs::Scope::System,
        Some(Ok(u)) => logs::Scope::Unit(u),
        Some(Err(e)) => {
            eprintln!("stonewave: {e}\n{}", try_help(lang));
            return ExitCode::from(2);
        }
    };
    // the command line is right; now: is this a server at all?
    let os = platform::Os::current();
    if let Some(code) = logs_gate_in(&os, args.json, lang, &mut std::io::stdout().lock()) {
        return ExitCode::from(code);
    }
    // a Windows PC has two log files of its own and no journal: its own reader, its own names
    if platform::has_pc_logs(&os) {
        return pc_logs::run(args.unit.as_deref(), since, args.errors, args.json, lang);
    }
    let own_files = [setup::DAEMON_DROPIN, setup::SSHD_DROPIN]
        .iter()
        .any(|f| std::path::Path::new(f).exists());
    let parts = logs::local_with_files(
        &doctor::SYSTEM,
        &logs::RealFiles {
            dir: logs::OWN_LOG_DIR.into(),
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
        print!("{}", logs::to_text(&name, since, args.errors, &parts, lang));
    }
    ExitCode::SUCCESS
}

fn env_url(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

/// What `stonewave [--plain] [agents]` asks for: the menu. None for any other words. (`--lang` is global: `main` has taken it out before.)
#[derive(Debug, PartialEq, Eq)]
struct MenuRequest {
    plain: bool,
    agents: bool,
}

fn menu_request(raw: &[String]) -> Option<MenuRequest> {
    let mut plain = false;
    let mut words: Vec<&str> = Vec::new();
    for a in raw {
        match a.as_str() {
            "--plain" => plain = true,
            _ => words.push(a.as_str()),
        }
    }
    let agents = words == ["agents"];
    (words.is_empty() || agents).then_some(MenuRequest { plain, agents })
}

fn main() -> ExitCode {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    // `--lang` is global: before or after the command, for every command
    let (raw, asked) = match lang::take(raw) {
        Ok(x) => x,
        Err(e) => {
            // the language is what is wrong: there is no `lang` to answer in yet, so the default one answers
            eprintln!("stonewave: {e}\n{}", try_help(Lang::De));
            return ExitCode::from(2);
        }
    };
    let lang = asked.unwrap_or_default();
    // `--no-input` is global too (and so is STONEWAVE_NO_INPUT=1): nothing below asks a question or opens the menu
    let (raw, no_input_flag) = no_input::take(raw);
    no_input::set(
        no_input_flag || no_input::env_asks(std::env::var(no_input::ENV).ok().as_deref()),
    );
    // agent mode: with an agent's own key (`--agent`, `--key-env`, or `WAVE_AGENT_KEY` in the environment) the program never uses a person's sign-in,
    // answers `whoami` and `fleet` over Wave's MCP tools, and refuses what only a person may do
    let (raw, explicit) = match agent::agent_mode::take(raw, lang) {
        Ok(x) => x,
        Err(e) => {
            eprintln!(
                "stonewave: {e}
{}",
                try_help(lang)
            );
            return ExitCode::from(2);
        }
    };
    // one parser for the command line, shared with agent mode
    let line = line::split(raw.clone(), lang);
    if let Some(code) = agent::agent_mode::main_gate(&raw, &line, &explicit, lang) {
        return code;
    }
    line::run(line, lang)
}

/// The menu of coding agents, or its plain page.
fn run_menu(req: MenuRequest, lang: Lang) -> ExitCode {
    use crossterm::tty::IsTty;
    let on_terminal = std::io::stdin().is_tty() && std::io::stdout().is_tty();
    // `--plain`: one plain screen, nobody is asked anything (scripts and agents never meet a menu). `--no-input` means the same
    if req.plain || no_input::on() {
        return if req.agents {
            agent::menu::main(false, lang)
        } else {
            agent::menu::start_main(lang)
        };
    }
    if on_terminal && !no_input::on() {
        // the home page, the search and the help speak the language asked for; the pages below the home page are German
        return agent::tui::main(req.agents, lang);
    }
    if req.agents {
        return agent::menu::main(false, lang);
    }
    // a bare `stonewave` with nobody at a terminal used to fall through to `connect`. On a PC that is no server command: the plain start
    // page is what a person who pipes it wants (exit 0), like `--plain`
    if platform::Os::current() != platform::Os::Linux {
        return agent::menu::start_main(lang);
    }
    match read(Vec::new(), lang) {
        Ok(args) => run_main(args, lang),
        Err(e) => {
            eprintln!("stonewave: {e}\n{}", try_help(lang));
            ExitCode::from(2)
        }
    }
}

/// The commands of [`read`].
fn run_main(args: Args, lang: Lang) -> ExitCode {
    // not a Linux server: one calm line and exit code 4, before any check runs (a wrong command line above stays exit 2)
    if let Some(code) = server_gate(&args, lang) {
        return code;
    }
    // `--no-input`: what would ask before it changes this machine needs `--yes`, said before anything happens
    if let Some(code) = no_input_guard(&args, lang) {
        return code;
    }
    match args.command {
        Command::Help => {
            let (status, help) = help_text(lang);
            println!(
                "stonewave {VERSION} · {}\n",
                lang.pick("frühe Version", "early build")
            );
            println!("{status}");
            println!();
            print!("{help}");
            println!();
            println!(
                "{}",
                lang.pick(
                    "Alles, was dieses Programm kann, als Liste (für Agenten und Skripte): `stonewave actions` oder `stonewave actions --json`.",
                    "Everything this program does, as one list (for agents and scripts): `stonewave actions` or `stonewave actions --json`."
                )
            );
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
                print!("{}", health_checks::to_text(&host.name, root, &areas, lang));
            }
            return ExitCode::from(health_checks::exit_code(&areas));
        }
        Command::Doctor if args.json => {
            let host = flow::Host::detect(args.host, args.os, args.user);
            let machine = checkup::Machine::detect();
            let env = machine.env();
            let items = checkup::collect(&env);
            println!("{}", checkup::to_json(&host.name, &env.os, &items));
            return if checkup::passed(&items) {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            };
        }
        Command::ServerUpdates if platform::has_pc_updates(&platform::Os::current()) => {
            let host = flow::Host::detect(args.host, args.os, args.user);
            let now = daemon::now_secs();
            let reboot = pc_updates::reboot_pending(&doctor::SYSTEM);
            if args.json {
                println!("{}", pc_updates::to_json(&host.name, now, reboot));
            } else {
                print!("{}", pc_updates::to_text(&host.name, reboot, lang));
            }
            return ExitCode::from(pc_updates::exit_code(reboot));
        }
        Command::ServerUpdates => {
            let host = flow::Host::detect(args.host, args.os, args.user);
            let now = daemon::now_secs();
            let (root, areas) = health_checks::collect(&doctor::SYSTEM, now);
            if args.json {
                println!("{}", updates::to_json(&host.name, root, now, &areas));
            } else {
                print!("{}", updates::to_text(&host.name, &areas, lang));
            }
            return ExitCode::from(updates::exit_code(&areas));
        }
        Command::ServerLogs => return server_logs(&args, lang),
        Command::ModuleList => {
            if args.json {
                println!("{}", templates::list_json());
            } else {
                print!("{}", templates::list_text(lang));
            }
            return ExitCode::SUCCESS;
        }
        Command::ModuleCheck | Command::ModulePlan => return module_run(&args, lang),
        Command::ModuleApply | Command::ModuleRemove => return module_change(&args, lang),
        Command::ServerServices => {
            let report = services::collect(&doctor::SYSTEM);
            if args.json {
                println!("{}", services::to_json(daemon::now_secs(), &report));
            } else {
                print!("{}", services::to_text(&report, lang));
            }
            return ExitCode::from(services::exit_code(&report));
        }
        Command::Status if args.json && platform::has_pc_status(&platform::Os::current()) => {
            return pc_status::print_json();
        }
        Command::Status if args.json => return status::print_json(),
        Command::Daemon => return daemon::run_daemon(),
        Command::AgentShell => return daemon::run_agent_shell(),
        _ => {}
    }

    let mut term = match term::Term::open(&args.term) {
        Ok(t) => t,
        Err(e) => {
            eprintln!(
                "stonewave: {}: {e}",
                lang.pick("kann nicht starten", "cannot start")
            );
            return ExitCode::FAILURE;
        }
    };
    let host = flow::Host::detect(args.host, args.os, args.user);
    let mut rng = flow::Rng::new(args.seed);

    let result = match args.command {
        Command::Connect if args.demo => flow::connect(&mut term, &host, &mut rng, lang),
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
            if !args.sign_in_only && !account.may_use_relay(&relay) {
                drop(term);
                eprintln!(
                    "stonewave: {}",
                    lang.pick(
                        "Das Konto von Stonewave geht nur mit dem Relay von Stonewave. Lass --relay und STONEWAVE_RELAY_URL weg.",
                        "The Stonewave account goes with the Stonewave relay only. Leave --relay and STONEWAVE_RELAY_URL out."
                    )
                );
                return ExitCode::from(2);
            }
            // Registering a server changes it. That needs root, and it is kinder to say so before the person signs in.
            // A PC has no root: it enrols for the current user (`flow::Machine::pc`), so there is nothing to ask for.
            if !args.sign_in_only
                && !platform::has_pc_connect(&platform::Os::current())
                && setup::Sys::euid(&realsys::RealSys) != 0
            {
                drop(term);
                eprintln!(
                    "stonewave: {}",
                    lang.pick(
                        "connect richtet diesen Server ein und braucht root. Starte `sudo stonewave connect` (oder hänge --sign-in-only an, um dich nur anzumelden).",
                        "connect sets this server up and needs root. Run `sudo stonewave connect` (or add --sign-in-only to only sign in)."
                    )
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
                agent_ssh: args.agent_ssh,
            };
            let trust = match flow::load_trust_files(&mut term, &args.trust_files, lang) {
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
                lang,
            )
        }
        Command::Status if args.demo => flow::status(&mut term, &host),
        Command::Status if platform::has_pc_status(&platform::Os::current()) => {
            pc_status::show(&mut term, &host, lang)
        }
        Command::Status => status::show(&mut term, &host, lang),
        Command::Revoke if platform::has_pc_revoke(&platform::Os::current()) => {
            pc_revoke::revoke_here(&mut term, &host, args.dry_run, args.yes, lang)
        }
        Command::Revoke => setup_flow::revoke(
            &mut term,
            &host,
            args.dry_run,
            args.yes,
            args.device.as_deref(),
            lang,
        ),
        Command::Setup => setup_flow::setup(
            &mut term,
            &host,
            &setup_flow::SetupArgs {
                dry_run: args.dry_run,
                yes: args.yes,
                own_logs: args.own_logs,
                agent_ssh: args.agent_ssh,
                trust_files: args.trust_files,
            },
            lang,
        ),
        Command::Banner => flow::banner_only(&mut term, lang),
        Command::Doctor => flow::doctor(&mut term, &host, lang),
        Command::Help
        | Command::Version
        | Command::Daemon
        | Command::AgentShell
        | Command::ServerUpdates
        | Command::ServerLogs
        | Command::ServerServices
        | Command::ModuleList
        | Command::ModuleCheck
        | Command::ModulePlan
        | Command::ModuleApply
        | Command::ModuleRemove => {
            unreachable!("handled above")
        }
    };
    // Restore the terminal (cursor, colours, raw mode) before any final message.
    drop(term);

    match result {
        Ok(Outcome::Done) => ExitCode::SUCCESS,
        Ok(Outcome::Declined | Outcome::Failed) => ExitCode::from(1),
        Err(term::Error::Interrupted) => {
            eprintln!(
                "\n  {}",
                lang.pick(
                    "gestoppt · nichts wurde geändert",
                    "stopped · nothing was changed"
                )
            );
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
        parse(args.iter().map(|s| (*s).to_owned()), Lang::En)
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
    fn the_menu_request_reads_plain_and_the_agents_word() {
        let r = |a: &[&str]| menu_request(&a.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>());
        let req = |plain, agents| Some(MenuRequest { plain, agents });
        assert_eq!(r(&[]), req(false, false));
        assert_eq!(r(&["--plain"]), req(true, false));
        assert_eq!(r(&["agents", "--plain"]), req(true, true));
        // other commands are not the menu
        assert_eq!(r(&["status"]), None);
    }

    #[test]
    fn lang_is_global_the_parser_never_sees_it() {
        let w = |a: &[&str]| a.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        // taken out first, wherever it stands, for every command
        for raw in [
            w(&["--lang", "en", "status"]),
            w(&["status", "--lang", "en"]),
            w(&["status", "--lang=en"]),
        ] {
            let (rest, lang) = lang::take(raw).unwrap();
            assert_eq!(lang, Some(Lang::En));
            assert_eq!(
                p(&rest.iter().map(String::as_str).collect::<Vec<_>>())
                    .unwrap()
                    .command,
                Command::Status
            );
        }
        let (rest, lang) = lang::take(w(&["server", "--lang", "en", "updates"])).unwrap();
        assert_eq!(lang, Some(Lang::En));
        assert_eq!(expand_server(rest, Lang::En).unwrap(), ["server-updates"]);
        // the parser itself does not know it
        assert!(p(&["status", "--lang", "en"]).is_err());
    }

    #[test]
    fn german_help_by_default_english_on_request() {
        let (st_de, de) = help_text(Lang::De);
        let (st_en, en) = help_text(Lang::En);
        assert!(de.starts_with("Aufruf: stonewave") && en.starts_with("Usage: stonewave"));
        assert!(st_de.starts_with("Echt (") && st_en.starts_with("Real ("));
        // the same commands in both, in the same order
        let words = |h: &str| -> Vec<String> {
            h.lines()
                .take_while(|l| !l.starts_with("Exit"))
                .filter(|l| l.starts_with("  ") && !l.starts_with("   "))
                .filter_map(|l| l.split_whitespace().next().map(str::to_owned))
                .collect()
        };
        assert_eq!(words(de), words(en));
        // `status --demo` is not under the "not a server" rule, said in both languages
        assert!(de.contains("`connect --demo` und `status --demo` sind davon nicht betroffen"));
        assert!(en.contains("`connect --demo` and `status --demo` are not affected"));
        assert!(de.contains("--lang <de|en>") && en.contains("--lang <de|en>"));
    }
    #[test]
    fn server_names_are_the_old_commands() {
        let e = |a: &[&str]| expand_server(a.iter().map(|s| (*s).to_owned()).collect(), Lang::En);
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

    /// The gate for a command line on a made-up system: the exit code and what was printed.
    fn gate_of(os: &platform::Os, args: &[&str]) -> (Option<u8>, String) {
        let raw: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
        let raw = expand_server(raw, Lang::En).unwrap();
        let a = parse(raw, Lang::En).unwrap();
        let mut out = Vec::new();
        let code = server_gate_in(os, &a, Lang::De, &mut out);
        (code, String::from_utf8(out).unwrap())
    }

    #[test]
    fn plain_doctor_is_not_gated_on_linux_windows_and_a_mac() {
        for os in [
            platform::Os::Linux,
            platform::Os::Windows,
            platform::Os::Mac,
        ] {
            for args in [
                &["doctor"][..],
                &["doctor", "--json"],
                &["server", "check"],
                &["server", "check", "--json"],
            ] {
                assert_eq!(gate_of(&os, args), (None, String::new()), "{os:?} {args:?}");
            }
        }
    }

    #[test]
    fn connect_is_not_gated_on_a_windows_pc_only() {
        for args in [
            &["connect"][..],
            &["connect", "--sign-in-only"],
            &["connect", "--yes"],
        ] {
            assert_eq!(
                gate_of(&platform::Os::Windows, args),
                (None, String::new()),
                "{args:?}"
            );
            let (code, out) = gate_of(&platform::Os::Mac, args);
            assert_eq!(code, Some(4), "{args:?}");
            assert!(out.contains("Das ist ein Mac."), "{args:?}: {out}");
            assert_eq!(
                gate_of(&platform::Os::Linux, args),
                (None, String::new()),
                "{args:?}"
            );
            let (code, _) = gate_of(&platform::Os::from_name("freebsd"), args);
            assert_eq!(code, Some(4), "{args:?}");
        }
    }

    #[test]
    fn status_is_not_gated_on_a_windows_pc_only() {
        for args in [
            &["status"][..],
            &["status", "--json"],
            &["server", "status"],
            &["server", "status", "--json"],
        ] {
            assert_eq!(
                gate_of(&platform::Os::Windows, args),
                (None, String::new()),
                "{args:?}"
            );
            assert_eq!(
                gate_of(&platform::Os::Linux, args),
                (None, String::new()),
                "{args:?}"
            );
            let (code, out) = gate_of(&platform::Os::Mac, args);
            assert_eq!(code, Some(4), "{args:?}");
            assert!(out.contains("Das ist ein Mac."), "{args:?}: {out}");
            let (code, _) = gate_of(&platform::Os::from_name("freebsd"), args);
            assert_eq!(code, Some(4), "{args:?}");
        }
        // the JSON of a Mac says it is not applicable, as before
        let (_, json) = gate_of(&platform::Os::Mac, &["status", "--json"]);
        assert!(
            json.contains(r#""applicable":false"#) && json.contains(r#""os":"macos""#),
            "{json}"
        );
    }

    #[test]
    fn everything_else_still_says_exit_4_on_a_windows_pc() {
        let win = platform::Os::Windows;
        for args in [
            &["doctor", "--health"][..],
            &["doctor", "--health", "--json"],
            &["server", "health"],
            &["setup", "--dry-run"],
            // a device is an admin device of a Linux server
            &["revoke", "--dry-run", "--device", "x"],
            &["server", "setup", "--dry-run"],
            // the forced command of the agent sshd of a Linux server: no meaning on a PC
            &["agent-shell"],
        ] {
            let (code, out) = gate_of(&win, args);
            assert_eq!(code, Some(4), "{args:?}");
            assert!(out.contains("Das ist ein Windows-PC."), "{args:?}: {out}");
        }
        // the schema stays in the JSON of what is still gated
        let (_, json) = gate_of(&win, &["doctor", "--health", "--json"]);
        assert!(json.contains(r#""schema":"stonewave.health/1""#), "{json}");
    }

    /// `server logs` asks its gate after its own checks of the command line, `server updates` asks the usual one.
    fn logs_gate_of(os: &platform::Os, json: bool) -> (Option<u8>, String) {
        let mut out = Vec::new();
        let code = logs_gate_in(os, json, Lang::De, &mut out);
        (code, String::from_utf8(out).unwrap())
    }

    #[test]
    fn server_logs_and_updates_run_on_a_windows_pc_and_linux_and_are_gated_on_a_mac() {
        for args in [&["server", "updates"][..], &["server", "updates", "--json"]] {
            assert_eq!(
                gate_of(&platform::Os::Windows, args),
                (None, String::new()),
                "{args:?}"
            );
            assert_eq!(
                gate_of(&platform::Os::Linux, args),
                (None, String::new()),
                "{args:?}"
            );
            let (code, out) = gate_of(&platform::Os::Mac, args);
            assert_eq!(code, Some(4), "{args:?}");
            assert!(out.contains("Das ist ein Mac."), "{args:?}: {out}");
            let (code, _) = gate_of(&platform::Os::from_name("freebsd"), args);
            assert_eq!(code, Some(4), "{args:?}");
        }
        // the schema stays in the JSON of a Mac
        let (_, json) = gate_of(&platform::Os::Mac, &["server", "updates", "--json"]);
        assert!(json.contains(r#""schema":"stonewave.updates/1""#), "{json}");
        assert!(
            json.contains(r#""applicable":false"#) && json.contains(r#""os":"macos""#),
            "{json}"
        );
        // logs
        assert_eq!(
            logs_gate_of(&platform::Os::Windows, false),
            (None, String::new())
        );
        assert_eq!(
            logs_gate_of(&platform::Os::Linux, false),
            (None, String::new())
        );
        let (code, out) = logs_gate_of(&platform::Os::Mac, false);
        assert_eq!(code, Some(4));
        assert!(out.contains("Das ist ein Mac."), "{out}");
        let (code, json) = logs_gate_of(&platform::Os::Mac, true);
        assert_eq!(code, Some(4));
        assert!(
            json.contains(r#""schema":"stonewave.logs/1""#)
                && json.contains(r#""applicable":false"#),
            "{json}"
        );
        assert_eq!(
            logs_gate_of(&platform::Os::from_name("freebsd"), false).0,
            Some(4)
        );
    }

    #[test]
    fn what_stays_gated_on_a_windows_pc_after_logs_and_updates() {
        // exit 4 stays for these four, said honestly in the docs
        let win = platform::Os::Windows;
        for args in [
            &["doctor", "--health"][..],
            &["doctor", "--health", "--json"],
            &["setup", "--dry-run"],
            &["agent-shell"],
            &["revoke", "--dry-run", "--device", "x"],
        ] {
            assert_eq!(gate_of(&win, args).0, Some(4), "{args:?}");
        }
        // and what is not gated there: doctor, status, connect, revoke, daemon, server logs and server updates
        for args in [
            &["doctor"][..],
            &["status"],
            &["connect"],
            &["revoke", "--dry-run"],
            &["daemon"],
            &["server", "updates"],
        ] {
            assert_eq!(gate_of(&win, args).0, None, "{args:?}");
        }
        assert_eq!(logs_gate_of(&win, false).0, None);
    }

    #[test]
    fn server_services_is_a_linux_server_command_and_says_exit_4_everywhere_else() {
        for args in [
            &["server", "services"][..],
            &["server", "services", "--json"],
        ] {
            assert_eq!(
                gate_of(&platform::Os::Linux, args),
                (None, String::new()),
                "{args:?}"
            );
            let (code, out) = gate_of(&platform::Os::Windows, args);
            assert_eq!(code, Some(4), "{args:?}");
            assert!(out.contains("Das ist ein Windows-PC."), "{args:?}: {out}");
            let (code, out) = gate_of(&platform::Os::Mac, args);
            assert_eq!(code, Some(4), "{args:?}");
            assert!(out.contains("Das ist ein Mac."), "{args:?}: {out}");
            assert_eq!(
                gate_of(&platform::Os::from_name("freebsd"), args).0,
                Some(4)
            );
        }
        // the JSON of a system that is not a server says so and names the schema
        let (_, json) = gate_of(&platform::Os::Windows, &["server", "services", "--json"]);
        assert!(
            json.contains(r#""schema":"stonewave.services/1""#),
            "{json}"
        );
        assert!(json.contains(r#""applicable":false"#), "{json}");
        // it takes --json, nothing else that belongs to another command
        let a = p(&["server-services", "--json"]).unwrap();
        assert_eq!(a.command, Command::ServerServices);
        assert!(a.json);
        assert!(p(&["server-services", "--health"]).is_err());
        assert!(p(&["server-services", "--demo"]).is_err());
        let raw = ["server", "services", "--json"].map(str::to_owned).to_vec();
        assert_eq!(
            expand_server(raw, Lang::En).unwrap(),
            ["server-services", "--json"]
        );
    }

    #[test]
    fn module_check_and_plan_are_linux_commands_and_module_list_runs_anywhere() {
        for args in [
            &["module", "check", "web"][..],
            &["module", "check", "web", "--json"],
            &[
                "module",
                "plan",
                "web",
                "--param",
                "domain=example.com",
                "--json",
            ],
        ] {
            assert_eq!(
                gate_of(&platform::Os::Linux, args),
                (None, String::new()),
                "{args:?}"
            );
            for os in [
                platform::Os::Windows,
                platform::Os::Mac,
                platform::Os::from_name("freebsd"),
            ] {
                assert_eq!(gate_of(&os, args).0, Some(4), "{args:?}");
            }
        }
        let (_, json) = gate_of(&platform::Os::Mac, &["module", "check", "web", "--json"]);
        assert!(
            json.contains(r#""schema":"stonewave.module_check/1""#),
            "{json}"
        );
        assert!(json.contains(r#""applicable":false"#), "{json}");
        let (_, json) = gate_of(
            &platform::Os::Windows,
            &[
                "module",
                "plan",
                "web",
                "--param",
                "domain=example.com",
                "--json",
            ],
        );
        assert!(
            json.contains(r#""schema":"stonewave.module_plan/1""#),
            "{json}"
        );
        for os in [
            platform::Os::Linux,
            platform::Os::Windows,
            platform::Os::Mac,
        ] {
            assert_eq!(gate_of(&os, &["module", "list"]), (None, String::new()));
            assert_eq!(
                gate_of(&os, &["module", "list", "--json"]),
                (None, String::new())
            );
        }
    }

    #[test]
    fn the_module_words_and_options_are_read_strictly() {
        let words =
            |a: &[&str]| expand_server(a.iter().map(|s| (*s).to_owned()).collect(), Lang::En);
        assert_eq!(
            words(&["module", "list", "--json"]).unwrap(),
            ["module-list", "--json"]
        );
        assert_eq!(
            words(&["module", "plan", "web", "--param", "domain=example.com"]).unwrap(),
            ["module-plan", "web", "--param", "domain=example.com"]
        );
        assert!(words(&["module"]).is_err());
        assert_eq!(
            words(&["module", "apply", "web", "--plan-hash", "abc"]).unwrap(),
            ["module-apply", "web", "--plan-hash", "abc"]
        );
        assert_eq!(
            words(&["module", "remove", "web"]).unwrap(),
            ["module-remove", "web"]
        );
        assert!(words(&["module", "install"]).is_err());
        let a = p(&[
            "module-plan",
            "web",
            "--param",
            "domain=example.com",
            "--param=email=admin@example.com",
            "--json",
        ])
        .unwrap();
        assert_eq!(a.command, Command::ModulePlan);
        assert_eq!(a.module.as_deref(), Some("web"));
        assert_eq!(a.params, ["domain=example.com", "email=admin@example.com"]);
        assert!(a.json);
        assert!(p(&["module-check"]).is_err(), "a module name is needed");
        assert!(p(&["module-check", "web", "extra"]).is_err());
        assert!(p(&["module-list", "web"]).is_err());
        assert!(p(&["module-list", "--param", "a=b"]).is_err());
        assert!(p(&["doctor", "--param", "a=b"]).is_err());
        assert!(p(&["module-check", "web", "--yes"]).is_err());
        assert!(p(&["module-check", "web", "--dry-run"]).is_err());
    }

    #[test]
    fn module_apply_and_remove_read_their_options_strictly() {
        let a = p(&[
            "module-apply",
            "web",
            "domain=example.com",
            "--param",
            "email=admin@example.com",
            "--plan-hash",
            "abc",
            "--dry-run",
            "--json",
        ])
        .unwrap();
        assert_eq!(a.command, Command::ModuleApply);
        assert_eq!(a.module.as_deref(), Some("web"));
        assert_eq!(a.params, ["domain=example.com", "email=admin@example.com"]);
        assert_eq!(a.plan_hash.as_deref(), Some("abc"));
        assert!(a.dry_run && a.json);
        let r = p(&["module-remove", "web", "--plan-hash", "abc"]).unwrap();
        assert_eq!(r.command, Command::ModuleRemove);
        // a module name is needed; remove has no parameters; --yes and --health do not belong here
        assert!(p(&["module-apply"]).is_err());
        assert!(p(&["module-remove"]).is_err());
        assert!(p(&["module-remove", "web", "--param", "domain=example.com"]).is_err());
        assert!(p(&["module-remove", "web", "domain=example.com"]).is_err());
        assert!(p(&["module-apply", "web", "--yes"]).is_err());
        assert!(p(&["module-apply", "web", "--health"]).is_err());
        // --plan-hash belongs to apply and remove only
        assert!(p(&["module-plan", "web", "--plan-hash", "abc"]).is_err());
        assert!(p(&["module-check", "web", "--plan-hash", "abc"]).is_err());
        // a bare name=value is a parameter of apply only
        assert!(p(&["module-check", "web", "domain=example.com"]).is_err());
    }

    #[test]
    fn module_apply_and_remove_are_linux_commands() {
        for args in [
            &["module", "apply", "web", "--plan-hash", "abc"][..],
            &["module", "apply", "web", "--dry-run", "--json"],
            &["module", "remove", "web", "--plan-hash", "abc", "--json"],
        ] {
            assert_eq!(
                gate_of(&platform::Os::Linux, args),
                (None, String::new()),
                "{args:?}"
            );
            for os in [
                platform::Os::Windows,
                platform::Os::Mac,
                platform::Os::from_name("freebsd"),
            ] {
                assert_eq!(gate_of(&os, args).0, Some(4), "{args:?}");
            }
        }
        let (_, json) = gate_of(
            &platform::Os::Mac,
            &["module", "apply", "web", "--plan-hash", "abc", "--json"],
        );
        assert!(
            json.contains(r#""schema":"stonewave.module_apply/1""#),
            "{json}"
        );
        let (_, json) = gate_of(
            &platform::Os::Windows,
            &["module", "remove", "web", "--plan-hash", "abc", "--json"],
        );
        assert!(
            json.contains(r#""schema":"stonewave.module_remove/1""#),
            "{json}"
        );
    }

    #[test]
    fn revoke_runs_on_a_windows_pc_and_linux_and_is_gated_on_a_mac() {
        for args in [&["revoke"][..], &["revoke", "--yes"], &["server", "revoke"]] {
            assert_eq!(
                gate_of(&platform::Os::Windows, args),
                (None, String::new()),
                "{args:?}"
            );
            assert_eq!(
                gate_of(&platform::Os::Linux, args),
                (None, String::new()),
                "{args:?}"
            );
            let (code, out) = gate_of(&platform::Os::Mac, args);
            assert_eq!(code, Some(4), "{args:?}");
            assert!(out.contains("Das ist ein Mac."), "{args:?}: {out}");
        }
    }

    #[test]
    fn a_mac_stays_gated_for_every_server_command_and_linux_for_none() {
        for args in [
            &["doctor", "--health"][..],
            &["status"],
            &["connect"],
            &["server", "updates"],
            &["daemon"],
            &["agent-shell"],
        ] {
            let (code, out) = gate_of(&platform::Os::Mac, args);
            assert_eq!(code, Some(4), "{args:?}");
            assert!(out.contains("Das ist ein Mac."), "{args:?}: {out}");
            assert_eq!(
                gate_of(&platform::Os::Linux, args),
                (None, String::new()),
                "{args:?}"
            );
        }
        // any other system is gated, too
        let (code, _) = gate_of(&platform::Os::from_name("freebsd"), &["doctor"]);
        assert_eq!(code, Some(4));
    }

    #[test]
    fn the_daemon_runs_on_linux_and_on_a_windows_pc_only() {
        assert_eq!(
            gate_of(&platform::Os::Windows, &["daemon"]),
            (None, String::new())
        );
        assert_eq!(
            gate_of(&platform::Os::Linux, &["daemon"]),
            (None, String::new())
        );
        for os in [platform::Os::Mac, platform::Os::from_name("freebsd")] {
            let (code, out) = gate_of(&os, &["daemon"]);
            assert_eq!(code, Some(4), "{os:?}");
            assert!(
                out.contains("Server-Befehle sind für Linux-Server"),
                "{out}"
            );
        }
        // `agent-shell` is for Linux only, and says the calm sentence on a PC
        let (code, out) = gate_of(&platform::Os::Windows, &["agent-shell"]);
        assert_eq!(code, Some(4));
        assert!(out.contains("Das ist ein Windows-PC."), "{out}");
        assert_eq!(
            gate_of(&platform::Os::Linux, &["agent-shell"]),
            (None, String::new())
        );
    }

    #[test]
    fn the_demos_are_never_gated() {
        for os in [platform::Os::Windows, platform::Os::Mac] {
            assert_eq!(gate_of(&os, &["status", "--demo"]).0, None);
            assert_eq!(gate_of(&os, &["connect", "--demo"]).0, None);
        }
    }
}
