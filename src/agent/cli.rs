//! The command line of `stonewave agent ...`.

use super::engine::Engine;
use crate::lang::Lang;

/// The help in German, the language of the program unless `--lang en` is given. Same commands, options and order as [`HELP_EN`].
const HELP_DE: &str = "\
Aufruf: stonewave agent <Befehl> [Optionen]

Verbindet einen Coding-Agenten auf diesem Computer (Claude Code, Codex, Grok Build oder einen anderen) mit Wave, als externen Agenten.
Alles liegt in deinem Home-Ordner und läuft als du; nichts braucht sudo, und als root wird abgelehnt.

Befehle:
  connect      Mit einem Code anmelden, den Schlüssel des Agenten von Wave holen, in einer privaten Datei ablegen, Wave beim
               Agenten eintragen (ohne den Schlüssel in dessen Konfiguration) und, wenn du willst, den Weck-Dienst einrichten
  status       Was hier eingerichtet ist und was Wave sagt (--json: ein JSON-Objekt, ohne Geheimnisse)
  rotate       Den Schlüssel durch einen neuen ersetzen (der alte gilt nicht mehr); das Ablaufdatum bleibt gleich
  disconnect   Den Schlüssel in Wave widerrufen, dann die Schlüsseldatei, den Eintrag `wave` und den Weck-Dienst löschen, die dieses Programm angelegt hat
  run          Einen Befehl mit dem Schlüssel in seiner Umgebung starten: stonewave agent run [--agent <Name>] -- claude
  inbox        Was für den Agenten neu ist in Wave, mit Inhalt
  call         Ein Wave-Werkzeug aufrufen: stonewave agent call [<Werkzeug> ['<JSON>' | - | --file <Pfad>]]; ohne Werkzeug: alle mit
               ihren Angaben. `-` liest das JSON von der Standardeingabe, --file aus einer Datei (UTF-8): so muss kein Zeichen für die
               Shell maskiert werden.
               Ein Aufruf endet nach 20 s (wait_for_events also mit höchstens 15 s)
  station      Den Agenten wecken, wenn jemand ihn in Wave erwähnt, und dazu seine Sitzung weiterführen (eine pro Raum): `stonewave agent station --help`

Optionen:
  --engine <claude-code|codex|grok|other>  connect: welcher Agent (Standard: der, der auf deinem PATH liegt)
  --company <Kurzname>  connect: eine Firma auf der Bestätigungsseite vorschlagen
  --name <Name>         connect: einen Namen für den Agenten auf der Bestätigungsseite vorschlagen
  --start               connect in zwei Schritten: Code und vier Wörter zeigen und enden (für Agenten, die Ausgaben erst am Ende sehen)
  --finish              connect: nach der Bestätigung abholen (auch --wait); wartet höchstens etwa eine Minute, dann noch einmal
  --link <Adresse>      connect mit der Zeile aus Wave („Gerät verbinden“): dein Mensch bestätigt in Wave; danach: connect --finish
  --allow-root          auch als root laufen (nur in einer Sandbox, die nichts anderes kennt)
  --no-station          connect: den Weck-Dienst nicht anbieten
  --no-browser          connect: den Browser nicht öffnen, nur den Link und den Code zeigen
  --lang <de|en>        die Sprache aller Texte, für jeden Befehl, vor oder nach ihm (Standard: de = Deutsch; die Systemsprache wird nicht gefragt)
  --yes                 connect: den Weck-Dienst ohne Nachfrage einrichten; disconnect: nicht nachfragen
  --keep-remote         disconnect: nur hier aufräumen; der Schlüssel gilt in Wave weiter, bis jemand ihn widerruft
  --json                status; connect --link, --start, --finish: genau ein JSON-Objekt, ohne Geheimnisse (state: pending_approval,
                        pending_setup, connected, declined, expired, error). Exit: 0 erledigt, 1 Fehler, 2 Aufruf abgelehnt;
                        bei --finish außerdem 3 noch nicht, 4 abgelehnt, 5 abgelaufen
  --agent <Name>        status, rotate, disconnect, run: welcher Agent, wenn hier mehrere verbunden sind (Kurzname oder angezeigter Name)
  --account <url>       connect: Adresse des Kontos (oder STONEWAVE_ACCOUNT_URL); https, http nur für diesen Computer
  --wave <url>          Adresse der Wave-API, wenn das Konto keine nennt (oder STONEWAVE_WAVE_URL); https, http nur für diesen Computer
  --no-anim             nur die Endzustände
  -h, --help            diese Hilfe

Dateien (nur du: Ordner 0700, Dateien 0600, unter Windows nur dein Konto):
  ~/.config/wave/<agent>.key      der Schlüssel (Windows: %LOCALAPPDATA%\\wave, nie das Roaming-Profil)
  ~/.config/wave/<agent>.json     was dieses Programm angelegt hat, für `disconnect`; kein Schlüssel darin
  ~/.local/state/wave/<agent>.wake.log   das Protokoll des Weck-Dienstes (Windows: %LOCALAPPDATA%\\wave)
<agent> ist der Kurzname des Agenten in Wave. Hat ihn hier schon eine andere Verbindung (andere Firma, anderes Wave),
heißt die neue <Kurzname>-<Firma>, dann nummeriert; `connect` sagt es, und --agent nimmt diesen Namen.
";

const HELP_EN: &str = "\
Usage: stonewave agent <command> [options]

Connect a coding agent on this machine (Claude Code, Codex, Grok Build, or another one) to Wave as an external agent.
Everything lives in your home folder and runs as you; nothing needs sudo, and root is refused.

Commands:
  connect      Sign in with a code, get the agent's key from Wave, keep it in a private file, add Wave to the
               agent (without the key in its configuration) and, if you want, set up the wake service
  status       What is set up here and what Wave says (--json: one JSON object, no secrets)
  rotate       Replace the key with a new one (the old one stops working); the expiry date stays the same
  disconnect   Revoke the key in Wave, then remove the key file, the `wave` entry and the wake service this tool made
  run          Start a command with the key in its environment: stonewave agent run [--agent <name>] -- claude
  inbox        What is new for the agent in Wave, with the content
  call         Call a Wave tool: stonewave agent call [<tool> ['<json>' | - | --file <path>]]; without a tool: all of them with their
               arguments. `-` reads the JSON from standard input, --file from a file (UTF-8): nothing has to be escaped for the shell.
               A call ends after 20 s (so give wait_for_events at most 15 s)
  station      Wake the agent when a person mentions it in Wave, by continuing its session (one per room): `stonewave agent station --help`

Options:
  --engine <claude-code|codex|grok|other>  connect: which agent (default: the one found on your PATH)
  --company <slug>      connect: suggest a company on the confirmation page
  --name <name>         connect: suggest a name for the agent on the confirmation page
  --start               connect in two steps: show the code and the four words and end (for agents that see output only at the end)
  --finish              connect: fetch it after the confirmation (also --wait); waits about a minute at most, then run it again
  --link <url>          connect with the line from Wave (“Connect device”): your person confirms in Wave; then: connect --finish
  --allow-root          run as root too (only in a sandbox that knows nothing else)
  --no-station          connect: do not offer the wake service
  --no-browser          connect: do not open the browser, only show the link and the code
  --lang <de|en>        the language of all text, for every command, before or after it (default: de = German; the locale is not used)
  --yes                 connect: set up the wake service without asking; disconnect: do not ask
  --keep-remote         disconnect: only clean up here; the key keeps working in Wave until someone revokes it
  --json                status; connect --link, --start, --finish: exactly one JSON object, no secrets (state: pending_approval,
                        pending_setup, connected, declined, expired, error). Exit: 0 done, 1 error, 2 command line refused;
                        with --finish also 3 not yet, 4 declined, 5 ran out
  --agent <name>        status, rotate, disconnect, run: which agent, when more than one is connected here (short or shown name)
  --account <url>       connect: address of the account (or STONEWAVE_ACCOUNT_URL); https, http only for this machine
  --wave <url>          address of Wave's API where the account names none (or STONEWAVE_WAVE_URL); https, http only for this machine
  --no-anim             final states only
  -h, --help            this help

Files (user only: folders 0700, files 0600, on Windows only your account):
  ~/.config/wave/<agent>.key      the key (Windows: %LOCALAPPDATA%\\wave, never the roaming profile)
  ~/.config/wave/<agent>.json     what this tool made, for `disconnect`; no key inside
  ~/.local/state/wave/<agent>.wake.log   the wake service's log (Windows: %LOCALAPPDATA%\\wave)
<agent> is the agent's short name in Wave. When another connection here already has it (another company, another Wave), the
new one is called <short name>-<company>, then numbered; `connect` says so, and --agent takes that name.
";

/// The help of `stonewave agent`, in the language of the text for people (German unless `--lang en`).
pub fn help(lang: Lang) -> &'static str {
    lang.pick(HELP_DE, HELP_EN)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sub {
    Connect,
    Status,
    Rotate,
    Disconnect,
    Run,
    Inbox,
    Call,
    Help,
}

#[derive(Debug)]
pub struct Args {
    pub sub: Sub,
    pub engine: Option<Engine>,
    pub company: Option<String>,
    pub name: Option<String>,
    pub agent: Option<String>,
    pub account: Option<String>,
    pub wave: Option<String>,
    pub no_station: bool,
    pub yes: bool,
    pub json: bool,
    pub keep_remote: bool,
    pub no_anim: bool,
    /// `connect`: do not open the browser.
    pub no_browser: bool,
    /// `run`: the command after `--`.
    pub cmd: Vec<String>,
    /// `connect --start`
    pub start: bool,
    /// `connect --finish`
    pub finish: bool,
    /// `connect --link <url>`: ask with the one-time link from Wave.
    pub link: Option<String>,
    pub allow_root: bool,
    /// `call`: the tool and its arguments (one JSON object).
    pub tool: Option<String>,
    pub tool_args: Option<String>,
    /// `call --file <path>`: the arguments are in this file.
    pub tool_file: Option<String>,
}

fn slug_ok(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// The words after `stonewave agent`, or what is wrong with them in words of `lang` (German unless `--lang en`; exit code 2 either way).
#[cfg(test)]
pub fn parse(raw: &[String], lang: Lang) -> Result<Args, String> {
    let (mut a, used) = read(raw, lang)?;
    check(&mut a, &used, lang)?;
    Ok(a)
}

/// The words and options, and which of the options were given. Whether they go together is [`check`]'s.
pub(crate) fn read(raw: &[String], lang: Lang) -> Result<(Args, Vec<&'static str>), String> {
    let mut a = Args {
        sub: Sub::Help,
        engine: None,
        company: None,
        name: None,
        agent: None,
        account: None,
        wave: None,
        no_station: false,
        yes: false,
        json: false,
        keep_remote: false,
        no_anim: false,
        no_browser: false,
        cmd: Vec::new(),
        start: false,
        finish: false,
        link: None,
        allow_root: false,
        tool: None,
        tool_args: None,
        tool_file: None,
    };
    let mut sub_set = false;
    let mut used: Vec<&'static str> = Vec::new();
    let mut it = raw.iter().cloned();
    while let Some(arg) = it.next() {
        if arg == "--" {
            a.cmd = it.by_ref().collect();
            used.push("--");
            break;
        }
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
        match flag.as_str() {
            "-h" | "--help" | "help" => {
                a.sub = Sub::Help;
                return Ok((a, used));
            }
            "--engine" => {
                let v = value("--engine")?;
                a.engine = Some(Engine::parse(&v).ok_or_else(|| {
                    lang.pick(
                        format!("--engine: `{v}` ist keins von claude-code, codex, grok, other"),
                        format!("--engine: `{v}` is not one of claude-code, codex, grok, other"),
                    )
                })?);
                used.push("--engine");
            }
            "--company" => {
                let v = value("--company")?;
                if !slug_ok(&v) {
                    return Err(lang
                        .pick(
                            "--company: nimm den Kurznamen der Firma (Kleinbuchstaben, Ziffern, Bindestriche)",
                            "--company: use the company's short name (lower case letters, digits, dashes)",
                        )
                        .into());
                }
                a.company = Some(v);
                used.push("--company");
            }
            "--name" => {
                let v = value("--name")?;
                if v.chars().count() > 60 || v.chars().any(char::is_control) {
                    return Err(lang
                        .pick(
                            "--name: höchstens 60 Zeichen, keine Steuerzeichen",
                            "--name: at most 60 characters, no control characters",
                        )
                        .into());
                }
                a.name = Some(v);
                used.push("--name");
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
                used.push("--agent");
            }
            "--account" => {
                a.account = Some(value("--account")?);
                used.push("--account");
            }
            "--wave" => {
                a.wave = Some(value("--wave")?);
                used.push("--wave");
            }
            "--no-station" => {
                a.no_station = true;
                used.push("--no-station");
            }
            "--yes" => {
                a.yes = true;
                used.push("--yes");
            }
            "--keep-remote" => {
                a.keep_remote = true;
                used.push("--keep-remote");
            }
            "--json" => {
                a.json = true;
                used.push("--json");
            }
            "--no-anim" => a.no_anim = true,
            "--no-browser" => {
                a.no_browser = true;
                used.push("--no-browser");
            }
            "--start" => {
                a.start = true;
                used.push("--start");
            }
            "--link" => {
                a.link = Some(value("--link")?);
                used.push("--link");
            }
            "--finish" | "--wait" => {
                a.finish = true;
                used.push("--finish");
            }
            "--allow-root" => a.allow_root = true,
            "--file" => {
                if a.tool_file.is_some() {
                    return Err(one_source(lang));
                }
                a.tool_file = Some(value("--file")?);
                used.push("--file");
            }
            // `call <tool> -`: the arguments come from standard input
            "-" if a.sub == Sub::Call && a.tool.is_some() => {
                if a.tool_args.is_some() {
                    return Err(one_source(lang));
                }
                a.tool_args = Some(arg.clone());
            }
            s if s.starts_with('-') => {
                return Err(lang.pick(
                    format!("unbekannte Option {s}"),
                    format!("unknown option {s}"),
                ));
            }
            word if !sub_set => {
                a.sub = match word {
                    "connect" => Sub::Connect,
                    "status" => Sub::Status,
                    "rotate" => Sub::Rotate,
                    "disconnect" => Sub::Disconnect,
                    "run" => Sub::Run,
                    "inbox" => Sub::Inbox,
                    "call" => Sub::Call,
                    other => {
                        return Err(lang.pick(
                            format!("unbekannter Befehl {other}"),
                            format!("unknown command {other}"),
                        ));
                    }
                };
                sub_set = true;
            }
            word if a.sub == Sub::Call && a.tool.is_none() => a.tool = Some(word.to_owned()),
            word if a.sub == Sub::Call && a.tool_args.is_none() => {
                a.tool_args = Some(word.to_owned());
            }
            // never said back: a further word is most likely a piece of the JSON that a shell split
            _ if a.sub == Sub::Call => return Err(one_source(lang)),
            extra if a.sub == Sub::Run => {
                return Err(lang.pick(
                    format!("unerwartet: `{extra}`. Der Befehl kommt nach `--`"),
                    format!("unexpected `{extra}`: put the command after `--`"),
                ));
            }
            extra => {
                return Err(lang.pick(
                    format!("unerwartetes Argument {extra}"),
                    format!("unexpected argument {extra}"),
                ));
            }
        }
    }
    if !sub_set {
        a.sub = Sub::Help;
    }
    Ok((a, used))
}

/// Whether the options fit the command.
pub(crate) fn check(a: &mut Args, used: &[&'static str], lang: Lang) -> Result<(), String> {
    if a.sub == Sub::Help {
        return Ok(());
    }
    let allowed: &[&str] = match a.sub {
        Sub::Connect => &[
            "--engine",
            "--company",
            "--name",
            "--no-station",
            "--yes",
            "--account",
            "--wave",
            "--no-browser",
            "--start",
            "--finish",
            "--link",
            "--json",
        ],
        Sub::Status => &["--json", "--agent", "--wave"],
        Sub::Rotate => &["--agent", "--wave"],
        Sub::Disconnect => &["--yes", "--keep-remote", "--agent", "--wave"],
        Sub::Run => &["--agent", "--"],
        Sub::Inbox => &["--agent"],
        Sub::Call => &["--agent", "--file"],
        Sub::Help => &[],
    };
    for &u in used {
        if !allowed.contains(&u) {
            return Err(lang.pick(
                format!("{u} geht nicht mit `{}`", sub_name(a.sub)),
                format!("{u} does not work with `{}`", sub_name(a.sub)),
            ));
        }
    }
    if a.link.is_some() {
        // the link says which agent, which team and which program: nothing to add
        if a.finish || a.engine.is_some() || a.company.is_some() || a.name.is_some() {
            return Err(lang
                .pick(
                    "--link braucht keine weiteren Angaben (danach: connect --finish)",
                    "--link takes no further options (afterwards: connect --finish)",
                )
                .into());
        }
        a.start = true;
    }
    if a.start && a.finish {
        return Err(lang
            .pick(
                "--start und --finish sind zwei Schritte: nimm einen",
                "--start and --finish are two steps: use one",
            )
            .into());
    }
    // --finish takes everything from --start
    if a.finish
        && (a.engine.is_some() || a.company.is_some() || a.name.is_some() || a.account.is_some())
    {
        return Err(lang
            .pick(
                "--finish braucht keine weiteren Angaben (sie kommen aus --start)",
                "--finish takes no further options (they come from --start)",
            )
            .into());
    }
    if a.sub == Sub::Connect && a.json && !(a.link.is_some() || a.start || a.finish) {
        return Err(lang
            .pick(
                "--json geht bei connect nur mit --link, --start oder --finish",
                "--json works with connect --link, --start and --finish only",
            )
            .into());
    }
    // root only where a sandbox needs it: a plain `connect` as root could set up a service, `disconnect` deletes files
    let sandbox_step = matches!(a.sub, Sub::Inbox | Sub::Call | Sub::Status) || a.start || a.finish;
    if a.allow_root && !sandbox_step {
        return Err(lang
            .pick(
                "--allow-root geht nur mit connect --start/--finish, inbox, call und status",
                "--allow-root only works with connect --start/--finish, inbox, call and status",
            )
            .into());
    }
    if a.tool_file.is_some() && a.tool_args.is_some() {
        return Err(one_source(lang));
    }
    if a.tool_file.is_some() && a.tool.is_none() {
        return Err(lang
            .pick(
                "--file braucht das Werkzeug davor: stonewave agent call <Werkzeug> --file <Pfad>",
                "--file needs the tool: stonewave agent call <tool> --file <path>",
            )
            .into());
    }
    // the two steps never set up a wake service: nobody is there to be asked, and a sandbox does not keep it running
    a.no_station |= a.start || a.finish;
    if a.sub == Sub::Run && a.cmd.is_empty() {
        return Err(lang
            .pick(
                "`run` braucht einen Befehl nach `--`: stonewave agent run [--agent <Name>] -- claude",
                "`run` needs a command after `--`: stonewave agent run [--agent <name>] -- claude",
            )
            .into());
    }
    Ok(())
}

fn one_source(lang: Lang) -> String {
    lang.pick(
        "gib die Angaben eines Aufrufs genau einmal an: als JSON hinter dem Werkzeug, als `-` (von der Standardeingabe) oder mit --file <Pfad>",
        "give the arguments of a call once: as JSON after the tool, as `-` (read from standard input) or with --file <path>",
    )
    .into()
}

fn sub_name(s: Sub) -> &'static str {
    match s {
        Sub::Connect => "connect",
        Sub::Status => "status",
        Sub::Rotate => "rotate",
        Sub::Disconnect => "disconnect",
        Sub::Run => "run",
        Sub::Inbox => "inbox",
        Sub::Call => "call",
        Sub::Help => "help",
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

    fn pd(a: &[&str]) -> Result<Args, String> {
        parse(
            &a.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>(),
            Lang::De,
        )
    }

    #[test]
    fn connect_options() {
        let a = p(&[
            "connect",
            "--engine",
            "grok",
            "--company=acme",
            "--name",
            "Grok (Mac)",
            "--no-station",
            "--yes",
            "--wave",
            "https://wave.test",
        ])
        .unwrap();
        assert_eq!(a.sub, Sub::Connect);
        assert_eq!(a.engine, Some(Engine::Grok));
        assert_eq!(a.company.as_deref(), Some("acme"));
        assert_eq!(a.name.as_deref(), Some("Grok (Mac)"));
        assert!(a.no_station && a.yes);
        assert_eq!(a.wave.as_deref(), Some("https://wave.test"));
    }

    #[test]
    fn run_takes_everything_after_the_dashes() {
        let a = p(&[
            "run",
            "--agent",
            "agent-demo",
            "--",
            "claude",
            "--resume",
            "--agent",
            "x",
        ])
        .unwrap();
        assert_eq!(a.sub, Sub::Run);
        assert_eq!(a.agent.as_deref(), Some("agent-demo"));
        assert_eq!(a.cmd, vec!["claude", "--resume", "--agent", "x"]);
        assert!(p(&["run"]).is_err());
        assert!(p(&["run", "claude"]).unwrap_err().contains("after `--`"));
        assert!(p(&["run", "--"]).is_err());
    }

    #[test]
    fn options_only_where_they_mean_something() {
        assert!(p(&["status", "--json"]).unwrap().json);
        assert!(p(&["connect", "--json"]).is_err());
        assert!(p(&["status", "--yes"]).is_err());
        assert!(p(&["rotate", "--engine", "grok"]).is_err());
        assert!(p(&["disconnect", "--keep-remote", "--yes"]).is_ok());
        assert!(p(&["connect", "--keep-remote"]).is_err());
        assert!(p(&["connect", "--account"]).is_err());
        assert!(p(&["connect", "--engine", "cursor"]).is_err());
        assert!(p(&["connect", "--company", "Acme Corp"]).is_err());
        assert!(p(&["connect", "--agent", "BAD"]).is_err());
        assert!(p(&["deploy"]).is_err());
        assert!(p(&["status", "extra"]).is_err());
    }

    #[test]
    fn the_arguments_of_a_call_come_from_one_source() {
        assert_eq!(
            p(&["call", "post", "-"]).unwrap().tool_args.as_deref(),
            Some("-")
        );
        let a = p(&["call", "post", "--file", "a.json"]).unwrap();
        assert_eq!(a.tool_file.as_deref(), Some("a.json"));
        assert_eq!(a.tool_args, None);
        let a = p(&["call", "--file=a.json", "post"]).unwrap();
        assert_eq!(a.tool_file.as_deref(), Some("a.json"));
        let secret = r#"{"body":"SECRET"}"#;
        for bad in [
            &["call", "post", "-", "--file", "a.json"][..],
            &["call", "post", secret, "--file", "a.json"],
            &["call", "post", secret, "-"],
            &["call", "post", "-", secret],
            &["call", "post", secret, "SECRET"],
            &["call", "post", "-", "-"],
            &["call", "post", "--file", "a.json", "--file", "b.json"],
        ] {
            let e = p(bad).unwrap_err();
            assert!(e.contains("once") && !e.contains("SECRET"), "{bad:?}: {e}");
        }
        assert!(p(&["call", "--file", "a.json"]).is_err(), "no tool named");
        assert!(p(&["call", "-"]).is_err());
        assert!(p(&["inbox", "--file", "a.json"]).is_err());
        assert!(p(&["call", "post", "--file"]).is_err());
    }

    #[test]
    fn help_forms() {
        assert_eq!(p(&[]).unwrap().sub, Sub::Help);
        assert_eq!(p(&["--help"]).unwrap().sub, Sub::Help);
        assert_eq!(p(&["connect", "--help"]).unwrap().sub, Sub::Help);
        assert!(help(Lang::En).contains("stonewave agent run"));
        assert!(help(Lang::De).contains("stonewave agent run"));
        // `--lang` is global: `main` takes it out before this parser runs, so the parser does not know it
        assert!(p(&["connect", "--lang", "en"]).is_err());
        assert!(
            help(Lang::En).contains("--lang <de|en>") && help(Lang::En).contains("default: de")
        );
        assert!(
            help(Lang::De).contains("--lang <de|en>") && help(Lang::De).contains("Standard: de")
        );
    }

    #[test]
    fn the_help_is_german_by_default_and_has_the_same_options_in_english() {
        let (de, en) = (help(Lang::De), help(Lang::En));
        assert!(
            de.starts_with("Aufruf: stonewave agent") && en.starts_with("Usage: stonewave agent")
        );
        assert!(!de.contains("Usage:") && !en.contains("Aufruf"));
        // the same commands and the same options, in the same order
        let words = |h: &str| -> Vec<String> {
            h.lines()
                .filter(|l| l.starts_with("  ") && !l.starts_with("   "))
                .filter_map(|l| l.split_whitespace().next().map(str::to_owned))
                .collect()
        };
        assert_eq!(words(de), words(en));
    }

    #[test]
    fn the_mistakes_are_said_in_german_unless_english_is_asked() {
        for (args, de, en) in [
            (
                &["--bogus"][..],
                "unbekannte Option --bogus",
                "unknown option --bogus",
            ),
            (
                &["deploy"][..],
                "unbekannter Befehl deploy",
                "unknown command deploy",
            ),
            (
                &["status", "extra"][..],
                "unerwartetes Argument extra",
                "unexpected argument extra",
            ),
            (
                &["connect", "--account"][..],
                "braucht einen Wert",
                "needs a value",
            ),
            (
                &["status", "--yes"][..],
                "geht nicht mit `status`",
                "does not work with `status`",
            ),
            (
                &["run"][..],
                "braucht einen Befehl nach `--`",
                "needs a command after `--`",
            ),
            (
                &["connect", "--engine", "cursor"][..],
                "ist keins von",
                "is not one of",
            ),
        ] {
            let (d, e) = (pd(args).unwrap_err(), p(args).unwrap_err());
            assert!(d.contains(de), "{args:?}: {d}");
            assert!(e.contains(en), "{args:?}: {e}");
        }
    }
}
