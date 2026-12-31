//! The screens: connect, status, doctor.
//!
//! This is a demo. Values that would come from Wave (sign-in code, account,
//! key fingerprint, health, rights) are made up, and nothing on the machine
//! is changed. The only things read from the machine are its host name, OS
//! name and the current user name, for the host rows.

use std::time::{Duration, Instant};

use crate::banner;
use crate::connect::{self, Account, ConnectError, Http, Pace, Wait};
use crate::lang::Lang;
use crate::relay::{self, ServerKey};
use crate::setup;
use crate::style::{ColorMode, pal};
use crate::term::{Input, Key, Result, Term};
use crate::ui::{
    DETAIL, INDENT, MARGIN, Step, StepState, kv, meter, progress_bar, pulse_dot, spread, step_row,
    wave_spinner,
};

/// Where the person enters the sign-in code.
const LINK_URL: &str = "account.stonewavetech.com/link";
/// How long a sign-in code stays valid.
const CODE_VALID: Duration = Duration::from_secs(15 * 60);
/// How long the demo waits before it "signs in" by itself.
const DEMO_SIGN_IN: Duration = Duration::from_millis(3600);

const DEMO_ACCOUNT: &str = "lena@acme.example · Acme GmbH";
const DEMO_DEVICE: &str = "Office PC";

/// Width that right-aligned parts of a screen line up to.
const SCREEN_W: usize = 72;

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Done,
    /// The person said no; nothing happened.
    Declined,
    /// Could not finish (no answer from the account, code expired, ...); the reason was shown. Nothing was changed.
    Failed,
}

/// The machine as shown in the host rows.
pub struct Host {
    pub name: String,
    pub os: String,
    pub user: String,
}

impl Host {
    /// Reads host name, OS and user (read only). Each can be overridden for screenshots.
    pub fn detect(name: Option<String>, os: Option<String>, user: Option<String>) -> Host {
        Host {
            name: name
                .or_else(read_hostname)
                .unwrap_or_else(|| "this-server".into()),
            // Wave cuts the system name at 80 characters; send what fits
            os: cut(os.unwrap_or_else(read_os), MAX_OS_CHARS),
            user: user
                .or_else(|| env_nonempty("USER"))
                .or_else(|| env_nonempty("USERNAME"))
                .unwrap_or_else(|| "unknown".into()),
        }
    }

    fn is_root(&self) -> bool {
        self.user == "root"
    }
}

/// How long the system name may be that is sent to Wave.
const MAX_OS_CHARS: usize = 80;

fn cut(s: String, max: usize) -> String {
    if s.chars().count() <= max {
        s
    } else {
        s.chars().take(max).collect()
    }
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

fn read_hostname() -> Option<String> {
    std::fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .or_else(|| env_nonempty("HOSTNAME"))
        .or_else(|| env_nonempty("COMPUTERNAME").map(|s| s.to_lowercase()))
}

/// "Ubuntu 24.04" from `/etc/os-release`, else the OS family.
fn read_os() -> String {
    if let Ok(text) = std::fs::read_to_string("/etc/os-release")
        && let Some(os) = parse_os_release(&text)
    {
        return os;
    }
    // a Windows PC says which one it is ("Windows 11 (26300)"), read the way the doctor reads it
    if let Some(v) = crate::pc_doctor::sys::windows_version() {
        return v.label();
    }
    match std::env::consts::OS {
        "linux" => "Linux",
        "windows" => "Windows",
        "macos" => "macOS",
        other => other,
    }
    .to_owned()
}

fn parse_os_release(text: &str) -> Option<String> {
    let field = |key| crate::doctor::os_release_field(text, key);
    match (field("NAME"), field("VERSION_ID")) {
        (Some(n), Some(v)) => Some(format!("{n} {v}")),
        (Some(n), None) => Some(n),
        _ => field("PRETTY_NAME"),
    }
}

/// Demo randomness: xorshift64*, seeded from the clock or `--seed`.
/// Never used for anything secret; in the real CLI the code and keys come from elsewhere.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: Option<u64>) -> Rng {
        use std::hash::BuildHasher;
        let seed = seed.unwrap_or_else(|| {
            std::collections::hash_map::RandomState::new().hash_one(std::time::SystemTime::now())
        });
        Rng(seed | 1)
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn pick<T: Copy>(&mut self, xs: &[T]) -> T {
        xs[(self.next() % xs.len() as u64) as usize]
    }
}

/// A sign-in code like `WAVE-7K4Q`. Letters that look alike (0/O, 1/I) are left out.
/// In the real flow the account service issues the code, not the server.
fn demo_code(rng: &mut Rng) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let tail: String = (0..4).map(|_| char::from(rng.pick(ALPHABET))).collect();
    format!("WAVE-{tail}")
}

/// Four words that both sides show, easier to compare than a hash.
/// In the real flow they are derived from the key's fingerprint.
fn demo_words(rng: &mut Rng) -> [&'static str; 4] {
    const WORDS: [&str; 48] = [
        "anchor", "amber", "basalt", "beacon", "birch", "cedar", "comet", "coral", "delta",
        "ember", "fern", "fjord", "garnet", "glacier", "harbor", "hazel", "heron", "island",
        "jade", "juniper", "kelp", "lagoon", "lantern", "maple", "meadow", "nectar", "orbit",
        "otter", "pebble", "pine", "quartz", "raven", "reef", "river", "saffron", "seven", "shale",
        "spruce", "summit", "tidal", "timber", "tundra", "umber", "violet", "willow", "zephyr",
        "slate", "dune",
    ];
    // Four different words: a repeated word reads like a typo and is harder to compare.
    let mut words = [""; 4];
    let mut i = 0;
    while i < words.len() {
        let w = rng.pick(&WORDS);
        if !words[..i].contains(&w) {
            words[i] = w;
            i += 1;
        }
    }
    words
}

/// A made-up OpenSSH-style fingerprint: `SHA256:` and 43 base64 characters.
fn demo_fingerprint(rng: &mut Rng) -> String {
    const B64: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let body: String = (0..43).map(|_| char::from(rng.pick(B64))).collect();
    format!("SHA256:{body}")
}

fn mmss(d: Duration) -> String {
    let s = d.as_secs();
    format!("{}:{:02}", s / 60, s % 60)
}

fn summary(m: ColorMode, label: &str, detail: &str) -> String {
    let pad = " ".repeat(20usize.saturating_sub(label.chars().count()));
    format!(
        "{INDENT}{} {}{pad}{}",
        m.fg_bold(pal::GREEN, "✓"),
        m.bold(label),
        m.fg(pal::GREY, detail)
    )
}

fn heading(m: ColorMode, icon: &str, text: &str) -> String {
    format!("{INDENT}{icon} {}", m.bold(text))
}

fn dim_note(m: ColorMode, text: &str) -> String {
    format!("{MARGIN}{}", m.fg(pal::DIM, text))
}

fn yes_no_hint(m: ColorMode, question: &str, lang: Lang) -> String {
    format!(
        "{DETAIL}{}  {} {}  {}  {} {}",
        m.bold(question),
        m.fg_bold(pal::AMBER, lang.pick("j", "y")),
        m.fg(pal::GREY, lang.pick("ja", "yes")),
        m.fg(pal::DIM, "·"),
        m.fg_bold(pal::GREY, "n"),
        m.fg(pal::GREY, lang.pick("nein", "no"))
    )
}

/// Shows the y/n hint, waits for the answer and echoes it on the prompt line.
pub(crate) fn ask(term: &mut Term, question: &str) -> Result<bool> {
    ask_in(term, question, Lang::En)
}

/// [`ask`] in the reader's language (the hint and the echoed answer: `j ja · n nein`; `y` still says yes).
pub(crate) fn ask_in(term: &mut Term, question: &str, lang: Lang) -> Result<bool> {
    let m = term.mode();
    let prompt_mark = term.mark();
    term.line(&yes_no_hint(m, question, lang));
    term.show_cursor();
    let yes = term.ask_yes_no()?;
    term.hide_cursor();
    echo_answer(term, prompt_mark, question, yes, lang)?;
    Ok(yes)
}

/// A question whose answer is *no* unless the person says yes: Enter, n and Esc are no. Nothing is asked of a script (no terminal: no).
pub(crate) fn ask_default_no(term: &mut Term, question: &str, lang: Lang) -> Result<bool> {
    let m = term.mode();
    let prompt_mark = term.mark();
    term.line(&format!(
        "{DETAIL}{}  {} {}  {}  {} {}",
        m.bold(question),
        m.fg_bold(pal::AMBER, lang.pick("j", "y")),
        m.fg(pal::GREY, lang.pick("ja", "yes")),
        m.fg(pal::DIM, "·"),
        m.fg_bold(pal::GREY, lang.pick("n oder Enter", "n or Enter")),
        m.fg(pal::GREY, lang.pick("nein", "no"))
    ));
    term.show_cursor();
    let yes = term.ask_yes_no_with(Some(false))?;
    term.hide_cursor();
    echo_answer(term, prompt_mark, question, yes, lang)?;
    Ok(yes)
}

/// Says why a prompt was answered no when there was nobody to ask.
fn no_terminal_note(term: &mut Term) {
    if term.caps.input == Input::None {
        let m = term.mode();
        term.line(&format!(
            "{DETAIL}{}",
            m.fg(
                pal::GREY,
                "No terminal to ask, so the answer is no. The demo plays through with --autoplay."
            )
        ));
    }
}

/// Shows the answer on the prompt line for a moment, so the choice is visible.
fn echo_answer(term: &mut Term, mark: usize, question: &str, yes: bool, lang: Lang) -> Result<()> {
    let (yes_word, no_word) = (lang.pick("ja", "yes"), lang.pick("nein", "no"));
    if !term.caps.live {
        term.line(&format!(
            "{DETAIL}{question}  {}",
            if yes { yes_word } else { no_word }
        ));
        return Ok(());
    }
    let m = term.mode();
    let answer = if yes {
        m.fg_bold(pal::AMBER, yes_word)
    } else {
        m.fg_bold(pal::GREY, no_word)
    };
    term.repaint(mark, &[format!("{DETAIL}{}  {answer}", m.bold(question))]);
    term.wait(Duration::from_millis(350))?;
    Ok(())
}

// ---------------------------------------------------------------- connect

/// The real sign-in (device code, RFC 8628) against the account. Changes nothing on this machine.
/// Where to enrol after the sign-in, and how to talk to it. `None`: sign in only.
pub struct Enrol<'a> {
    pub relay: &'a Account,
    pub http: &'a dyn Http,
    pub yes: bool,
    /// Admin device keys to trust right away (until Wave hands them over, from `--trust-file`).
    pub trust: Vec<crate::setup::TrustKey>,
    /// `--no-agent-ssh` / `--agent-ssh`, see [`crate::setup::Config::agent_ssh`].
    pub agent_ssh: Option<bool>,
}

pub fn load_trust_files(
    term: &mut Term,
    files: &[String],
    lang: Lang,
) -> std::result::Result<Vec<crate::setup::TrustKey>, ()> {
    crate::setup_flow::load_trust(term, files, lang)
}

/// The words of the account's answer in the reader's language. English keeps the exact words the account used; the German ones are plain
/// sentences, with the code of the account added where it says more than the sentence.
fn account_trouble(e: &ConnectError, lang: Lang) -> String {
    if !lang.is_de() {
        return e.to_string();
    }
    match e {
        ConnectError::Network(_) => "Das Konto ist gerade nicht erreichbar. Prüfe deine Verbindung und versuche es noch einmal.".to_owned(),
        ConnectError::Server(m) if m.contains("too many") => "Zu viele Versuche von dieser Adresse. Warte ein paar Minuten und versuche es noch einmal.".to_owned(),
        ConnectError::Server(m) => format!("Das Konto hat abgelehnt (Meldung: {m}). Versuche es später noch einmal."),
        ConnectError::Protocol(_) | ConnectError::BadAddress(_) => "Das Konto hat anders geantwortet, als diese Version der CLI es erwartet. Installiere die neueste Version und versuche es noch einmal.".to_owned(),
    }
}

/// The same for Wave's relay, which takes the server's key.
fn relay_trouble(e: &ConnectError, lang: Lang) -> String {
    if !lang.is_de() {
        return e.to_string();
    }
    match e {
        ConnectError::Network(_) => "Wave ist gerade nicht erreichbar. Prüfe deine Verbindung und versuche es noch einmal.".to_owned(),
        ConnectError::Server(m) => format!("Wave hat abgelehnt (Meldung: {m})."),
        ConnectError::Protocol(_) | ConnectError::BadAddress(_) => "Wave hat anders geantwortet, als diese Version der CLI es erwartet. Installiere die neueste Version und versuche es noch einmal.".to_owned(),
    }
}

/// "Nothing was changed on this server (or PC)."
fn nothing_changed(lang: Lang, pc: bool) -> &'static str {
    match (pc, lang.is_de()) {
        (true, true) => "Auf diesem PC wurde nichts geändert.",
        (true, false) => "Nothing was changed on this PC.",
        (false, true) => "Auf diesem Server wurde nichts geändert.",
        (false, false) => "Nothing was changed on this server.",
    }
}

/// What Wave says when the relay is not switched on for the company (HTTP 403, error `relay_not_enabled`): one calm sentence, no code.
pub(crate) const RELAY_NOT_ENABLED: &str = "relay_not_enabled";

fn relay_not_enabled_text(lang: Lang) -> &'static str {
    lang.pick(
        "Deine Firma hat Server-Verbindungen bei Wave noch nicht eingeschaltet. Es wurde nichts geändert; frag bitte bei Stonewave nach.",
        "Your company does not have server connections switched on at Wave yet. Nothing was changed; please ask Stonewave.",
    )
}

/// What `connect` changes on this machine, in one place so a test can put a made-up server there.
pub(crate) struct Machine<'a> {
    pub sys: &'a dyn setup::Sys,
    /// Where the server's key and identity are kept.
    pub paths: relay::Paths,
    /// The system checks the first setup step looks at.
    pub checks: &'a dyn Fn() -> Vec<crate::doctor::Check>,
    /// `Some` on a Windows PC ("PC mode"): there is no root and no setup. The key and the identity go to `paths`, locked to the current
    /// user with this [`Acl`](crate::agent::key::Acl), and `sys` and `checks` are never used.
    pub pc: Option<crate::agent::key::Acl<'a>>,
    /// The background part of a PC: its scheduled task, and how `connect` waits for the line to come up. `Some` with `pc`.
    pub bg: Option<&'a dyn crate::pc_service::Background>,
}

pub fn connect_real(
    term: &mut Term,
    host: &Host,
    account: &Account,
    http: &dyn Http,
    enrol: Option<&Enrol<'_>>,
    lang: Lang,
) -> Result<Outcome> {
    let sys = crate::realsys::RealSys;
    if crate::platform::has_pc_connect(&crate::platform::Os::current()) {
        return connect_pc(term, host, account, http, enrol, lang, &sys);
    }
    let machine = Machine {
        sys: &sys,
        paths: relay::Paths::system(),
        checks: &|| crate::doctor::run_all(&crate::doctor::SYSTEM),
        pc: None,
        bg: None,
    };
    connect_on(term, host, account, http, enrol, lang, &machine)
}

/// `connect` on a Windows PC: the same sign-in and enrolment, then the key and identity go to `%LOCALAPPDATA%\stonewave\server`, for the
/// current user only, and a scheduled task of this user starts the background part (`stonewave daemon`, PC mode). No root, no administrator,
/// no sshd. A PC that is connected already only gets its task (re)installed.
fn connect_pc(
    term: &mut Term,
    host: &Host,
    account: &Account,
    http: &dyn Http,
    enrol: Option<&Enrol<'_>>,
    lang: Lang,
    sys: &dyn setup::Sys,
) -> Result<Outcome> {
    let (Some(paths), Some(layout)) = (relay::Paths::pc(), crate::pc_service::Layout::current())
    else {
        return fail(
            term,
            lang.pick(
                "Der Ordner für deine Programmdaten ist nicht bekannt",
                "The folder for your program data is not known",
            ),
            lang.pick(
                "LOCALAPPDATA ist nicht gesetzt.",
                "LOCALAPPDATA is not set.",
            ),
            lang.pick(
                "Auf diesem PC wurde nichts geändert.",
                "Nothing was changed on this PC.",
            ),
        );
    };
    let user = crate::agent::dirs::Dirs::system()
        .map(|d| d.win_user)
        .unwrap_or_default();
    let exec = crate::agent::exec::System;
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            return fail(
                term,
                lang.pick(
                    "Der Ort dieses Programms ist nicht bekannt",
                    "The location of this program is not known",
                ),
                &e.to_string(),
                nothing_changed(lang, true),
            );
        }
    };
    let bg = crate::pc_service::RealBackground {
        layout,
        exe,
        user: user.clone(),
        exec: &exec,
        wait: crate::pc_service::WAIT_ONLINE,
    };
    let machine = Machine {
        sys,
        paths,
        checks: &Vec::new,
        pc: Some(crate::agent::key::Acl {
            exec: &exec,
            user: &user,
        }),
        bg: Some(&bg),
    };
    if let Some(enrol) = enrol
        && pc_already_connected(&machine).is_some()
    {
        return connect_pc_again(term, host, enrol, lang, &machine);
    }
    connect_on(term, host, account, http, enrol, lang, &machine)
}

/// The identity of a PC that is connected already: its key and identity are there, Wave has not cut it off (no marker), and the
/// relay address in the identity is one the daemon can use. A PC whose address is unusable is enrolled anew by `connect`, which
/// replaces the bad file (reusing it would stop the daemon again at once).
fn pc_already_connected(machine: &Machine<'_>) -> Option<relay::Identity> {
    // Wave's cut-off (its marker, or the state `revoked`) means the key is dead; the user's own `revoke` leaves the key good, so
    // `connect` reuses it. `revoke` asks the same function.
    if crate::pc_service::wave_cut_off_in(&machine.paths.dir) {
        return None;
    }
    relay::load(&machine.paths)
        .map(|(_, id)| id)
        .filter(|id| Account::parse(&id.relay).is_ok())
}

/// `connect` on a PC that is connected already: no second enrolment, no sign-in (nothing new is asked of Wave). The key stays; the
/// task is made again and started, so a task that was deleted or an old program path is repaired.
fn connect_pc_again(
    term: &mut Term,
    host: &Host,
    enrol: &Enrol<'_>,
    lang: Lang,
    machine: &Machine<'_>,
) -> Result<Outcome> {
    let Some(id) = pc_already_connected(machine) else {
        unreachable!("checked by the caller");
    };
    let m = term.mode();
    let w = lang.pick(9, 7);
    banner::show_pc(term, lang.is_de())?;
    term.line(&kv(
        m,
        INDENT,
        lang.pick("Rechner", "host"),
        w,
        &format!("{} ({})", host.name, host.os),
    ));
    term.line(&kv(m, INDENT, lang.pick("Benutzer", "user"), w, &host.user));
    term.blank();
    term.line(&summary(
        m,
        lang.pick("Schon verbunden", "Already connected"),
        &format!("{} · {}", id.name, id.company),
    ));
    for line in lang.pick(
        [
            "Dieser PC hat seinen Schlüssel schon, es wird nichts neu eingetragen.",
            "Die Hintergrundaufgabe wird neu eingerichtet und gestartet.",
        ],
        [
            "This PC has its key already; nothing is enrolled again.",
            "The background task is set up again and started.",
        ],
    ) {
        term.line(&format!("{DETAIL}{}", m.fg(pal::GREY, line)));
    }
    term.blank();
    if !enrol.yes && !ask_in(term, lang.pick("Weiter?", "Go on?"), lang)? {
        term.line(&format!(
            "{INDENT}{}",
            m.fg(
                pal::GREY,
                lang.pick("Es wurde nichts geändert.", "Nothing was changed.")
            )
        ));
        term.flush()?;
        return Ok(Outcome::Declined);
    }
    pc_online(term, machine, lang)
}

pub(crate) fn connect_on(
    term: &mut Term,
    host: &Host,
    account: &Account,
    http: &dyn Http,
    enrol: Option<&Enrol<'_>>,
    lang: Lang,
    machine: &Machine<'_>,
) -> Result<Outcome> {
    let m = term.mode();
    let w = lang.pick(9, 7);
    let wd = lang.pick(8, 6);
    let pc = machine.pc.is_some();
    let nothing = nothing_changed(lang, pc);
    if pc {
        banner::show_pc(term, lang.is_de())?;
    } else {
        banner::show(term, lang.is_de())?;
    }
    term.line(&kv(
        m,
        INDENT,
        lang.pick("Rechner", "host"),
        w,
        &format!("{} ({})", host.name, host.os),
    ));
    term.line(&kv(m, INDENT, lang.pick("Benutzer", "user"), w, &host.user));
    term.line(&kv(
        m,
        INDENT,
        lang.pick("Konto", "to"),
        w,
        &account.host_text(),
    ));
    term.blank();
    term.flush()?;

    let started = match connect::start(http, account, &host.name, &host.os) {
        Ok(s) => s,
        Err(e) => {
            return fail(
                term,
                lang.pick(
                    "Das Anmelden ließ sich nicht starten",
                    "Could not start the sign-in",
                ),
                &account_trouble(&e, lang),
                nothing,
            );
        }
    };
    let mark = term.mark();
    term.line(&heading(
        m,
        &m.fg(pal::CYAN, "●"),
        if pc {
            lang.pick(
                "Im Browser anmelden, um diesen PC zu verbinden",
                "Sign in to connect this PC",
            )
        } else {
            lang.pick(
                "Im Browser anmelden, um diesen Server zu verbinden",
                "Sign in to connect this server",
            )
        },
    ));
    term.line(&kv(
        m,
        DETAIL,
        lang.pick("Seite", "Open"),
        wd,
        &m.link(pal::CYAN, &account.link_text()),
    ));
    term.line(&kv(
        m,
        DETAIL,
        "Code",
        wd,
        &m.fg_bold(pal::AMBER, &started.user_code),
    ));
    term.line(&kv(
        m,
        DETAIL,
        lang.pick("Wörter", "Words"),
        wd,
        &m.bold(&started.words.join(" · ")),
    ));
    term.line(&format!(
        "{DETAIL}{}",
        m.fg(
            pal::GREY,
            lang.pick(
                "Die Seite zeigt dieselben vier Wörter. Bestätige nur, wenn sie gleich sind und du das selbst gestartet hast.",
                "The page shows the same four words. Confirm only if they match and you started this yourself."
            )
        )
    ));
    term.blank();
    term.flush()?;

    let waited = {
        let mut pace = TermPace::new(term, lang);
        connect::wait_for_approval(http, account, &started, &mut pace)
    };
    term.show_cursor();
    let waited = waited?;
    term.erase_since(mark);
    let waited = match waited {
        Ok(w) => w,
        Err(e) => {
            return fail(
                term,
                lang.pick(
                    "Die Verbindung zum Konto ist abgebrochen",
                    "Lost the connection to the account",
                ),
                &account_trouble(&e, lang),
                nothing,
            );
        }
    };
    match waited.end {
        Wait::Approved => {
            let approved = waited.approved.expect("approved comes with the answer");
            // Proof that the token works and who it belongs to; the token is dropped right after.
            let company = match connect::whoami(http, account, &approved.token) {
                Ok(name) if !name.is_empty() => name,
                Ok(_) => approved.company_name.clone(),
                Err(e) => {
                    return fail(
                        term,
                        lang.pick(
                            "Das Konto hat die neue Anmeldung nicht angenommen",
                            "The account did not accept the new sign-in",
                        ),
                        &account_trouble(&e, lang),
                        nothing,
                    );
                }
            };
            term.line(&summary(
                m,
                lang.pick("Angemeldet", "Signed in"),
                &format!("{company} · {}", approved.company),
            ));
            term.blank();
            let Some(enrol) = enrol else {
                term.line(&format!(
                    "{DETAIL}{}",
                    m.fg(
                        pal::GREY,
                        if pc {
                            lang.pick(
                                "Nur angemeldet: Auf diesem PC wurde nichts geändert, und die Anmeldung wurde nicht gespeichert.",
                                "Sign-in only: nothing was changed on this PC, and the sign-in was not saved.",
                            )
                        } else {
                            lang.pick(
                                "Nur angemeldet: Auf diesem Server wurde nichts geändert, und die Anmeldung wurde nicht gespeichert.",
                                "Sign-in only: nothing was changed on this server, and the sign-in was not saved.",
                            )
                        }
                    )
                ));
                term.flush()?;
                return Ok(Outcome::Done);
            };
            enrol_and_set_up(term, host, &approved, &company, enrol, lang, machine)
        }
        Wait::Denied => {
            term.line(&format!(
                "{INDENT}{} {}",
                m.fg_bold(pal::RED, "✗"),
                m.bold(lang.pick(
                    "Nicht verbunden · die Anmeldung wurde abgelehnt",
                    "Not connected · the sign-in was declined"
                ))
            ));
            term.line(&format!("{DETAIL}{}", m.fg(pal::GREY, nothing)));
            term.flush()?;
            Ok(Outcome::Declined)
        }
        Wait::Expired => {
            term.line(&format!(
                "{INDENT}{} {}",
                m.fg_bold(pal::RED, "✗"),
                m.bold(lang.pick("Der Code ist abgelaufen", "The code ran out"))
            ));
            term.line(&format!(
                "{DETAIL}{}",
                m.fg(
                    pal::GREY,
                    if pc {
                        lang.pick(
                            "Starte `stonewave connect` noch einmal, dann bekommst du einen neuen Code. Es wurde nichts geändert.",
                            "Run `stonewave connect` again for a new code. Nothing was changed.",
                        )
                    } else {
                        lang.pick(
                            "Starte `sudo stonewave connect` noch einmal, dann bekommst du einen neuen Code. Es wurde nichts geändert.",
                            "Run `sudo stonewave connect` again for a new code. Nothing was changed.",
                        )
                    }
                )
            ));
            term.flush()?;
            Ok(Outcome::Failed)
        }
    }
}

/// After the sign-in: ask once, enrol this server's own key at the relay, save it, then run the base setup
/// (which starts the daemon). Nothing on this machine changes before the relay has accepted the key.
fn enrol_and_set_up(
    term: &mut Term,
    host: &Host,
    approved: &connect::Approved,
    company: &str,
    enrol: &Enrol<'_>,
    lang: Lang,
    machine: &Machine<'_>,
) -> Result<Outcome> {
    let m = term.mode();
    term.line(&heading(
        m,
        &m.fg_bold(pal::AMBER, "◆"),
        &lang.pick(
            format!("{} mit {company} verbinden?", host.name),
            format!("Connect {} to {company}?", host.name),
        ),
    ));
    let pc = machine.pc.is_some();
    let door = enrol
        .agent_ssh
        .unwrap_or_else(|| !machine.sys.exists(setup::NO_AGENT_SSH));
    let lines: [&str; 3] = match (pc, lang.is_de()) {
        (false, true) if !door => [
            "Das macht einen Schlüssel für diesen Server und meldet ihn bei Wave an. Danach richtet es den Agenten-Benutzer,",
            "den Stonewave-Dienst und das Protokoll ein, ohne SSH-Zugang für Agenten (siehe `stonewave setup --dry-run --no-agent-ssh`).",
            "Der Dienst baut die Verbindung nur nach außen auf und meldet den Zustand. Ein Agent bekommt auf diesem Server keine Shell.",
        ],
        (false, false) if !door => [
            "Makes a key for this server and registers it with Wave, then sets up the agent user,",
            "the daemon and the audit log, with no SSH for agents (see `stonewave setup --dry-run --no-agent-ssh`).",
            "The daemon only connects outbound and reports. No agent gets a shell on this server.",
        ],
        (false, true) => [
            "Das macht einen Schlüssel für diesen Server und meldet ihn bei Wave an. Danach richtet es den Agenten-Benutzer,",
            "einen SSH-Zugang, der nur von diesem Server selbst erreichbar ist, den Stonewave-Dienst und das Protokoll ein (siehe `stonewave setup --dry-run`).",
            "Der Dienst baut die Verbindung nur nach außen auf. Neue Server starten mit reinen Leserechten für den Agenten.",
        ],
        (false, false) => [
            "Makes a key for this server and registers it with Wave, then sets up the agent user,",
            "a localhost-only SSH, the daemon and the audit log (see `stonewave setup --dry-run`).",
            "The daemon only connects outbound. New servers start with read-only rights for the agent.",
        ],
        (true, true) => [
            "Das macht einen Schlüssel für diesen PC und trägt ihn bei Wave ein. Der Schlüssel liegt nur für dein Konto in deinem Benutzerordner.",
            "Dazu kommt eine Aufgabe, die startet, wenn du dich in Windows anmeldest (ohne Administratorrechte). Sie meldet jede Minute den Zustand des PCs nach außen.",
            "Wave kann auf diesem PC nichts starten und nichts lesen: Der PC öffnet keinen Port und nimmt nichts an.",
        ],
        (true, false) => [
            "Makes a key for this PC and enrols it with Wave. The key is kept for your account only, in your user folder.",
            "It adds a task that starts when you sign in to Windows (no administrator rights). Every minute it reports the state of the PC, outbound only.",
            "Wave cannot start or read anything on this PC: it opens no port and accepts nothing.",
        ],
    };
    for line in lines {
        term.line(&format!("{DETAIL}{}", m.fg(pal::GREY, line)));
    }
    term.blank();
    if !enrol.yes && !ask_in(term, lang.pick("Verbinden?", "Connect?"), lang)? {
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
                        "Kein Terminal zum Fragen, die Antwort ist also nein. Mit --yes verbindest du ohne Frage.",
                        "No terminal to ask, so the answer is no. Add --yes to connect without a question."
                    )
                )
            ));
        }
        term.flush()?;
        return Ok(Outcome::Declined);
    }

    let key = ServerKey::generate();
    let enrolled = match relay::enrol(
        enrol.http,
        enrol.relay,
        &approved.token,
        &key,
        &host.name,
        &host.os,
    ) {
        Ok(e) => e,
        Err(ConnectError::Server(code)) if code == RELAY_NOT_ENABLED => {
            term.line(&format!(
                "{INDENT}{} {}",
                m.fg_bold(pal::RED, "✗"),
                m.bold(relay_not_enabled_text(lang))
            ));
            term.flush()?;
            return Ok(Outcome::Failed);
        }
        Err(e) => {
            return fail(
                term,
                if pc {
                    lang.pick(
                        "Wave hat diesen PC nicht angenommen",
                        "Wave did not accept this PC",
                    )
                } else {
                    lang.pick(
                        "Wave hat diesen Server nicht angenommen",
                        "Wave did not accept this server",
                    )
                },
                &relay_trouble(&e, lang),
                nothing_changed(lang, pc),
            );
        }
    };
    let saved = match &machine.pc {
        Some(acl) => relay::save_private(&machine.paths, &key, &enrolled.identity, acl),
        None => relay::save(&machine.paths, &key, &enrolled.identity),
    };
    if let Err(e) = saved {
        term.line(&format!(
            "{INDENT}{} {}",
            m.fg_bold(pal::RED, "✗"),
            m.bold(if pc {
                lang.pick(
                    "Der Schlüssel dieses PCs ließ sich nicht speichern",
                    "Could not save the key of this PC",
                )
            } else {
                lang.pick(
                    "Der Schlüssel des Servers ließ sich nicht speichern",
                    "Could not save the server key",
                )
            })
        ));
        term.line(&format!(
            "{DETAIL}{}",
            m.fg(
                pal::GREY,
                &match (pc, lang.is_de()) {
                    (true, true) => format!(
                        "{e} · es wurde kein Schlüssel auf diesem PC abgelegt; der PC ist aber bei Wave eingetragen, starte connect noch einmal"
                    ),
                    (true, false) => format!(
                        "{e} · no key was left on this PC, but the PC is registered at Wave; run connect again"
                    ),
                    (false, true) => format!(
                        "{e} · der Server ist bei Wave angemeldet; starte connect noch einmal"
                    ),
                    (false, false) => format!(
                        "{e} · the server is registered at Wave; run connect again"
                    ),
                }
            )
        ));
        term.flush()?;
        return Ok(Outcome::Failed);
    }
    term.line(&summary(
        m,
        lang.pick("Registriert", "Registered"),
        &format!(
            "{} · {} ({})",
            enrolled.identity.name, enrolled.identity.company, enrolled.status
        ),
    ));

    if pc {
        // a new key starts the line afresh: a state the old key left in `tunnel.json` (`revoked`) must not outlive it when the daemon never
        // starts. (A failure is in the audit log; the daemon writes the next state anyway.)
        if let Some(bg) = machine.bg
            && let Err(e) = bg.reset_line(crate::daemon::now_secs())
        {
            bg.audit(
                "connect.line_reset",
                crate::pc_audit::Verdict::Attention,
                &e.to_string(),
            );
        }
        return pc_online(term, machine, lang);
    }

    let cfg = setup::Config {
        lang,
        version: crate::VERSION,
        trust: enrol.trust.clone(),
        restart_daemon: true,
        agent_ssh: enrol.agent_ssh,
    };
    let checks = (machine.checks)();
    let result = setup::run_steps(machine.sys, false, &cfg, &checks, |_| {});
    match result {
        Ok(done) => {
            for r in &done {
                for line in crate::setup_flow::row(m, r, false, lang) {
                    term.line(&line);
                }
            }
            term.blank();
            if done
                .iter()
                .any(|r| matches!(r.outcome, setup::Outcome::Attention(_)))
            {
                term.line(&format!(
                    "{INDENT}{}",
                    m.fg(
                        pal::RED,
                        lang.pick(
                            "Registriert, aber oben braucht ein Schritt einen Blick (ein rotes Kreuz). Behebe es und starte `sudo stonewave setup`.",
                            "Registered, but a step above needs a look (a red cross). Fix it and run `sudo stonewave setup`."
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
                        "Verbunden. Wave zeigt diesen Server innerhalb einer Minute.",
                        "Connected. Wave shows this server within a minute."
                    )
                )
            ));
            term.line(&format!(
                "{DETAIL}{}",
                m.fg(
                    pal::GREY,
                    lang.pick(
                        "`stonewave status` zeigt die Verbindung; `sudo stonewave revoke` schließt sie für immer.",
                        "`stonewave status` shows the line; `sudo stonewave revoke` closes it for good."
                    )
                )
            ));
            term.flush()?;
            Ok(Outcome::Done)
        }
        Err((done, e)) => {
            for r in &done {
                for line in crate::setup_flow::row(m, r, false, lang) {
                    term.line(&line);
                }
            }
            term.line(&format!(
                "{INDENT}{} {}",
                m.fg_bold(pal::RED, "✗"),
                m.bold(&lang.pick(
                    format!("Einrichtung angehalten: {e}"),
                    format!("Setup stopped: {e}")
                ))
            ));
            term.line(&format!(
                "{DETAIL}{}",
                m.fg(
                    pal::GREY,
                    lang.pick(
                        "Der Server ist registriert. Behebe die Stelle oben und starte `sudo stonewave setup`; es ist sicher, es zu wiederholen.",
                        "The server is registered. Fix the point above and run `sudo stonewave setup`; it is safe to repeat."
                    )
                )
            ));
            term.flush()?;
            Ok(Outcome::Failed)
        }
    }
}

/// The end of `connect` on a PC, once its key is stored: the task is set up and started, the line to Wave is waited for (a little), and
/// then what is true is said: online, still connecting, or refused because the company has no server connections yet.
fn pc_online(term: &mut Term, machine: &Machine<'_>, lang: Lang) -> Result<Outcome> {
    use crate::pc_audit::Verdict;
    use crate::pc_service::{Line, TASK_NAME};
    let m = term.mode();
    let bg = machine
        .bg
        .expect("a PC always has its background part (`connect_pc`)");
    // a new key makes the old cut-off void; the wrapper must not find the marker and stay off
    let since = crate::daemon::now_secs().saturating_sub(1);
    bg.audit("connect.start", Verdict::Ok, "");
    let installed = bg
        .clear_revoked()
        .map_err(|e| {
            lang.pick(
                format!("Die Sperr-Datei ließ sich nicht entfernen: {e}"),
                format!("could not remove the marker file: {e}"),
            )
        })
        .and_then(|()| bg.install(lang));
    match &installed {
        Ok(_) => bg.audit(
            "connect.task_installed",
            Verdict::Ok,
            crate::pc_service::TASK_NAME,
        ),
        Err(e) => bg.audit("connect.task_installed", Verdict::Attention, e),
    }
    let notes = match installed {
        Ok(n) => n,
        Err(e) => {
            term.blank();
            term.line(&format!(
                "{INDENT}{} {}",
                m.fg_bold(pal::RED, "✗"),
                m.bold(lang.pick(
                    "Der PC ist in Wave eingetragen, aber die Hintergrundaufgabe ließ sich nicht einrichten",
                    "The PC is enrolled in Wave, but the background task could not be set up"
                ))
            ));
            term.line(&format!("{DETAIL}{}", m.fg(pal::GREY, &e)));
            term.line(&format!(
                "{DETAIL}{}",
                m.fg(
                    pal::GREY,
                    lang.pick(
                        "Der Schlüssel bleibt. Starte `stonewave connect` noch einmal: Es richtet dann nur die Aufgabe neu ein.",
                        "The key stays. Run `stonewave connect` again: it then only sets up the task."
                    )
                )
            ));
            term.flush()?;
            return Ok(Outcome::Failed);
        }
    };
    term.line(&summary(
        m,
        lang.pick("Aufgabe", "Task"),
        &lang.pick(
            format!("{TASK_NAME} · startet, wenn du dich in Windows anmeldest"),
            format!("{TASK_NAME} · starts when you sign in to Windows"),
        ),
    ));
    for n in notes {
        term.line(&format!("{DETAIL}{}", m.fg(pal::GREY, &n)));
    }
    term.line(&format!(
        "{DETAIL}{}",
        m.fg(
            pal::GREY,
            lang.pick(
                "Warte kurz auf die Verbindung zu Wave …",
                "Waiting a moment for the line to Wave …"
            )
        )
    ));
    term.flush()?;
    let line = bg.wait_online(since);
    bg.audit(
        "connect.line",
        if line == Line::Up {
            Verdict::Ok
        } else {
            Verdict::Attention
        },
        match line {
            Line::Up => "up",
            Line::NotYet => "not up yet",
            Line::NotEnabled => "not switched on at Wave",
        },
    );
    term.blank();
    match line {
        Line::Up => {
            term.line(&format!(
                "{INDENT}{}",
                m.fg_bold(
                    pal::GREEN,
                    lang.pick("Der PC ist online in Wave.", "The PC is online in Wave.")
                )
            ));
            term.line(&format!(
                "{DETAIL}{}",
                m.fg(
                    pal::GREY,
                    lang.pick(
                        "Er ist online, solange du in Windows angemeldet bist, und meldet jede Minute seinen Zustand. Wave kann auf diesem PC nichts starten oder lesen.",
                        "It is online as long as you are signed in to Windows, and reports its state every minute. Wave cannot start or read anything on this PC."
                    )
                )
            ));
            term.line(&format!(
                "{DETAIL}{}",
                m.fg(
                    pal::GREY,
                    lang.pick(
                        "`stonewave doctor` zeigt, ob alles läuft.",
                        "`stonewave doctor` shows whether everything runs."
                    )
                )
            ));
            term.flush()?;
            Ok(Outcome::Done)
        }
        Line::NotYet => {
            term.line(&format!(
                "{INDENT}{}",
                m.fg_bold(
                    pal::AMBER,
                    lang.pick(
                        "Der PC ist in Wave eingetragen und verbindet sich noch.",
                        "The PC is enrolled in Wave and is still connecting."
                    )
                )
            ));
            term.line(&format!(
                "{DETAIL}{}",
                m.fg(
                    pal::GREY,
                    lang.pick(
                        "Das kann einen Moment dauern. Mit `stonewave doctor` siehst du, ob die Hintergrundaufgabe läuft. Online ist der PC, sobald die Verbindung steht und du in Windows angemeldet bist.",
                        "This can take a moment. `stonewave doctor` shows whether the background task runs. The PC is online as soon as the line is up and while you are signed in to Windows."
                    )
                )
            ));
            term.flush()?;
            Ok(Outcome::Done)
        }
        Line::NotEnabled => {
            term.line(&format!(
                "{INDENT}{} {}",
                m.fg_bold(pal::AMBER, "◆"),
                m.bold(crate::pc_service::relay_not_enabled_line(lang))
            ));
            term.flush()?;
            Ok(Outcome::Failed)
        }
    }
}

fn fail(term: &mut Term, what: &str, detail: &str, nothing: &str) -> Result<Outcome> {
    let m = term.mode();
    term.line(&format!(
        "{INDENT}{} {}",
        m.fg_bold(pal::RED, "✗"),
        m.bold(what)
    ));
    term.line(&format!("{DETAIL}{}", m.fg(pal::GREY, detail)));
    term.line(&format!("{DETAIL}{}", m.fg(pal::GREY, nothing)));
    term.flush()?;
    Ok(Outcome::Failed)
}

/// Draws the waiting line and listens for Ctrl-C while the poll loop runs.
pub(crate) struct TermPace<'a> {
    term: &'a mut Term,
    lang: Lang,
    started: Instant,
    mark: usize,
}

impl<'a> TermPace<'a> {
    pub(crate) fn new(term: &'a mut Term, lang: Lang) -> Self {
        term.hide_cursor();
        let mark = term.mark();
        TermPace {
            term,
            lang,
            started: Instant::now(),
            mark,
        }
    }
}

impl Pace for TermPace<'_> {
    fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    fn tick(&mut self, left: Duration) -> Result<()> {
        let m = self.term.mode();
        if self.term.caps.live {
            let t = if self.term.caps.animate {
                self.started.elapsed().as_secs_f32()
            } else {
                0.0
            };
            let line = format!(
                "{DETAIL}{}  {}",
                wave_spinner(m, t, 5),
                m.fg(
                    pal::GREY,
                    &if self.lang.is_de() {
                        format!(
                            "Warte auf deine Bestätigung im Browser · {} vergangen · der Code gilt noch {}",
                            mmss(self.started.elapsed()),
                            mmss(left)
                        )
                    } else {
                        format!(
                            "Waiting for you to confirm · {} so far · code valid for {}",
                            mmss(self.started.elapsed()),
                            mmss(left)
                        )
                    }
                )
            );
            self.term.repaint(self.mark, &[line]);
            self.term.wait(Duration::from_millis(50))?;
        } else {
            // no terminal to draw on: wait quietly
            std::thread::sleep(Duration::from_millis(250));
        }
        Ok(())
    }
}

pub fn connect(term: &mut Term, host: &Host, rng: &mut Rng, lang: Lang) -> Result<Outcome> {
    let m = term.mode();
    banner::show(term, lang.is_de())?;
    term.line(&dim_note(
        m,
        "demo · this prototype changes nothing on this machine",
    ));
    term.blank();

    term.line(&kv(
        m,
        INDENT,
        "host",
        7,
        &format!("{} ({})", host.name, host.os),
    ));
    term.line(&kv(m, INDENT, "user", 7, &host.user));
    if !host.is_root() {
        term.line(&format!(
            "{INDENT}{}",
            m.fg(
                pal::AMBER,
                "◆ the real setup needs root once (sudo stonewave); this demo does not"
            )
        ));
    }
    term.blank();
    term.flush()?;

    sign_in(term, rng)?;
    if !confirm_key(term, rng)? {
        return Ok(Outcome::Declined);
    }
    let steps = vec![
        Step::new("Agent user", "stonewave-agent · no sudo · no password", 600),
        Step::new("Admin key", "1 device trusted · Office PC", 450),
        Step::new("Agent SSH", "certificates only · listens on 127.0.0.1", 800),
        Step::new("Daemon", "stonewaved · outbound only · no open port", 1000),
        Step::kept("Firewall", "ufw already active · kept as it is"),
        Step::new("Audit log", "/var/log/stonewave · every agent action", 450),
        Step::new("Health check", "tunnel · sshd · disk · clock", 1100),
    ];
    run_steps(
        term,
        &format!("Setting up {}", host.name),
        &format!("Set up {}", host.name),
        steps,
    )?;
    connected(term, host)?;
    Ok(Outcome::Done)
}

fn sign_in(term: &mut Term, rng: &mut Rng) -> Result<()> {
    let m = term.mode();
    let code = demo_code(rng);
    let mark = term.mark();

    term.line(&heading(
        m,
        &m.fg(pal::CYAN, "●"),
        "Sign in to connect this server",
    ));
    term.line(&kv(m, DETAIL, "Code", 6, &m.fg_bold(pal::AMBER, &code)));
    term.line(&kv(m, DETAIL, "Open", 6, &m.link(pal::CYAN, LINK_URL)));
    term.blank();

    if term.caps.live {
        term.hide_cursor();
        let wait_mark = term.mark();
        let started = Instant::now();
        loop {
            let elapsed = started.elapsed();
            if elapsed >= DEMO_SIGN_IN {
                break;
            }
            let t = if term.caps.animate {
                elapsed.as_secs_f32()
            } else {
                0.0
            };
            let lines = [
                format!(
                    "{DETAIL}{}  {}",
                    wave_spinner(m, t, 5),
                    m.fg(
                        pal::GREY,
                        &format!(
                            "Waiting for sign-in · code valid for {}",
                            mmss(CODE_VALID.saturating_sub(elapsed))
                        )
                    )
                ),
                format!(
                    "{DETAIL}{}",
                    m.fg(pal::DIM, "demo: signs in by itself · Enter skips")
                ),
            ];
            term.repaint(wait_mark, &lines);
            if let Some(Key::Enter | Key::Yes) = term.wait(Duration::from_millis(50))? {
                break;
            }
        }
    } else {
        term.line(&format!(
            "{DETAIL}waiting for sign-in (demo: signs in by itself)"
        ));
    }

    term.erase_since(mark);
    term.line(&summary(m, "Signed in", DEMO_ACCOUNT));
    term.flush()?;
    Ok(())
}

/// The fingerprint check. Returns whether the person confirmed the key.
fn confirm_key(term: &mut Term, rng: &mut Rng) -> Result<bool> {
    let m = term.mode();
    let words = demo_words(rng).join(" · ");
    let fingerprint = demo_fingerprint(rng);
    let question = "Same words?";

    let mark = term.mark();
    term.blank();
    term.line(&heading(
        m,
        &m.fg_bold(pal::AMBER, "◆"),
        "Is this your admin key?",
    ));
    term.line(&format!(
        "{DETAIL}{}",
        m.fg(
            pal::GREY,
            &format!("Wave on “{DEMO_DEVICE}” made this key. Only its public half came here.")
        )
    ));
    term.line(&format!(
        "{DETAIL}{}",
        m.fg(pal::GREY, "Wave shows four words. Check that they match:")
    ));
    term.blank();
    term.line(&format!("{DETAIL}    {}", m.bold(&words)));
    term.line(&format!("{DETAIL}    {}", m.fg(pal::DIM, &fingerprint)));
    term.blank();
    let yes = ask(term, question)?;
    term.erase_since(mark);

    if yes {
        term.line(&summary(
            m,
            "Admin key trusted",
            &format!("{words} · {DEMO_DEVICE}"),
        ));
    } else {
        term.line(&format!(
            "{INDENT}{} {}",
            m.fg_bold(pal::RED, "✗"),
            m.bold("Key not trusted · nothing was changed")
        ));
        term.line(&format!(
            "{DETAIL}{}",
            m.fg(
                pal::GREY,
                "Start again from Wave → Systems → Connect server."
            )
        ));
        no_terminal_note(term);
    }
    term.flush()?;
    Ok(yes)
}

/// Runs a list of steps with a live progress view. Steps run one after another;
/// each first checks whether it is already in place (shown as "kept").
fn run_steps(term: &mut Term, running: &str, done: &str, mut steps: Vec<Step>) -> Result<()> {
    let m = term.mode();
    let label_w = steps
        .iter()
        .map(|s| s.label.chars().count())
        .max()
        .unwrap_or(0);
    let finish = |s: &mut Step| {
        s.state = if s.already_done {
            StepState::Kept
        } else {
            StepState::Done
        };
    };

    term.blank();
    if !term.caps.live {
        term.line(&heading(m, "·", running));
        for s in &mut steps {
            finish(s);
            term.line(&step_row(m, s, label_w, 0.0));
        }
        term.flush()?;
        return Ok(());
    }

    term.hide_cursor();
    let mark = term.mark();
    let t0 = Instant::now();
    let total = steps.len();
    for i in 0..total {
        steps[i].state = StepState::Running;
        let started = Instant::now();
        loop {
            let elapsed = started.elapsed();
            let part = (elapsed.as_secs_f32() / steps[i].takes.as_secs_f32()).min(1.0);
            let t = if term.caps.animate {
                t0.elapsed().as_secs_f32()
            } else {
                0.0
            };
            let head = spread(
                &heading(m, &pulse_dot(m, t), running),
                &format!(
                    "{} {}",
                    progress_bar(m, (i as f32 + part) / total as f32, 20),
                    m.fg(pal::GREY, &format!("{}/{total}", i + 1))
                ),
                SCREEN_W,
            );
            let mut lines = vec![head];
            lines.extend(steps.iter().map(|s| step_row(m, s, label_w, t)));
            term.repaint(mark, &lines);
            if elapsed >= steps[i].takes {
                break;
            }
            term.wait(Duration::from_millis(40))?;
        }
        finish(&mut steps[i]);
    }

    let took = format!("{:.1} s", t0.elapsed().as_secs_f32());
    let head = spread(
        &heading(m, &m.fg_bold(pal::GREEN, "✓"), done),
        &format!("{} {}", progress_bar(m, 1.0, 20), m.fg(pal::GREY, &took)),
        SCREEN_W,
    );
    let mut lines = vec![head];
    lines.extend(steps.iter().map(|s| step_row(m, s, label_w, 0.0)));
    term.repaint(mark, &lines);
    term.flush()?;
    Ok(())
}

fn connected(term: &mut Term, host: &Host) -> Result<()> {
    let m = term.mode();
    term.blank();
    term.line(&heading(
        m,
        &m.fg_bold(pal::GREEN, "✓"),
        &format!("{} is connected to Wave", host.name),
    ));
    term.line(&format!(
        "{DETAIL}{}",
        m.fg(
            pal::GREY,
            "Your dev agent can work here now, with the rights set in Wave → Systems."
        )
    ));
    term.blank();
    let w = 10;
    term.line(&kv(
        m,
        DETAIL,
        "Rights",
        w,
        &format!("read · logs · health  {}", m.fg(pal::GREY, "default")),
    ));
    term.line(&kv(
        m,
        DETAIL,
        "Logs",
        w,
        &format!(
            "{}  {}",
            m.fg(pal::CYAN, "stonewave server logs"),
            m.fg(pal::GREY, "read only")
        ),
    ));
    term.line(&kv(
        m,
        DETAIL,
        "Critical",
        w,
        &format!(
            "sudo, delete, firewall  {}",
            m.fg(pal::GREY, "always a click in Wave")
        ),
    ));
    term.line(&kv(
        m,
        DETAIL,
        "Revoke",
        w,
        &format!(
            "{}  {}",
            m.fg(pal::CYAN, "sudo stonewave revoke"),
            m.fg(pal::GREY, "works offline")
        ),
    ));
    term.blank();
    term.line(&dim_note(
        m,
        "demo finished · nothing on this machine was changed",
    ));
    term.flush()?;
    Ok(())
}

// ---------------------------------------------------------------- status

/// What `stonewave status` shows on every start after the first: no banner.
pub fn status(term: &mut Term, host: &Host) -> Result<Outcome> {
    let m = term.mode();
    term.blank();
    term.line(&banner::compact(m, &host.name));
    term.blank();

    let w = 13;
    let rows = |fill: f32| -> Vec<String> {
        let pct = |p: u8| (f32::from(p) * fill).round() as u8;
        vec![
            kv(
                m,
                INDENT,
                "Connection",
                w,
                &format!(
                    "{} {}",
                    m.fg_bold(pal::GREEN, "● online"),
                    m.fg(pal::GREY, "· relay eu-central · 38 ms · since 09.11. 14:02")
                ),
            ),
            kv(
                m,
                INDENT,
                "Agent",
                w,
                &format!(
                    "elara for Acme GmbH {}",
                    m.fg(pal::GREY, "· read, logs, health")
                ),
            ),
            kv(
                m,
                INDENT,
                "Admin keys",
                w,
                &format!("Office PC · iPhone {}", m.fg(pal::GREY, "· 2 devices")),
            ),
            kv(m, INDENT, "Disk", w, &meter(m, pct(41), 16)),
            kv(m, INDENT, "Memory", w, &meter(m, pct(38), 16)),
            kv(
                m,
                INDENT,
                "Load",
                w,
                &format!("0.31 {}", m.fg(pal::GREY, "· 4 cores")),
            ),
            kv(
                m,
                INDENT,
                "Last action",
                w,
                &format!(
                    "14:12  elara read the nginx log {}",
                    m.fg(pal::GREY, "· for Lena")
                ),
            ),
        ]
    };

    if term.caps.animate {
        term.hide_cursor();
        let mark = term.mark();
        let started = Instant::now();
        let fill_in = Duration::from_millis(600);
        loop {
            let t = (started.elapsed().as_secs_f32() / fill_in.as_secs_f32()).min(1.0);
            let eased = 1.0 - (1.0 - t).powi(3);
            term.repaint(mark, &rows(eased));
            if t >= 1.0 {
                break;
            }
            term.wait(Duration::from_millis(16))?;
        }
    } else {
        for r in rows(1.0) {
            term.line(&r);
        }
    }
    term.blank();
    term.line(&dim_note(
        m,
        "demo values · nothing was read from this machine",
    ));
    term.flush()?;
    Ok(Outcome::Done)
}

// ---------------------------------------------------------------- doctor

/// `stonewave doctor`: the real, read-only report of this computer, with the compact header.
pub fn doctor(term: &mut Term, host: &Host, lang: crate::lang::Lang) -> Result<Outcome> {
    let m = term.mode();
    term.blank();
    term.line(&banner::compact(m, &host.name));
    let machine = std::sync::Arc::new(crate::checkup::Machine::detect());
    let items = crate::checkup::show(term, &host.name, lang, machine)?;
    Ok(if crate::checkup::passed(&items) {
        Outcome::Done
    } else {
        Outcome::Declined
    })
}

// ---------------------------------------------------------------- banner

pub fn banner_only(term: &mut Term, lang: Lang) -> Result<Outcome> {
    banner::show(term, lang.is_de())?;
    term.blank();
    term.flush()?;
    Ok(Outcome::Done)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn os_release_name_and_version() {
        let text = "PRETTY_NAME=\"Ubuntu 24.04.1 LTS\"\nNAME=\"Ubuntu\"\nVERSION_ID=\"24.04\"\n";
        assert_eq!(parse_os_release(text).as_deref(), Some("Ubuntu 24.04"));
        assert_eq!(
            parse_os_release("PRETTY_NAME=\"Arch Linux\"\n").as_deref(),
            Some("Arch Linux")
        );
        assert_eq!(parse_os_release("").as_deref(), None);
    }

    #[test]
    fn os_release_ignores_similar_keys() {
        // NAME must not match PRETTY_NAME or CPE_NAME.
        let text = "CPE_NAME=\"cpe:/o:x\"\nNAME=Debian GNU/Linux\nVERSION_ID=\"12\"\n";
        assert_eq!(
            parse_os_release(text).as_deref(),
            Some("Debian GNU/Linux 12")
        );
    }

    #[test]
    fn demo_code_shape() {
        let mut rng = Rng::new(Some(7));
        for _ in 0..50 {
            let code = demo_code(&mut rng);
            assert_eq!(code.len(), 9);
            assert!(code.starts_with("WAVE-"));
            assert!(!code[5..].contains(['0', 'O', '1', 'I']));
        }
    }

    #[test]
    fn demo_is_reproducible_with_a_seed() {
        let a = demo_code(&mut Rng::new(Some(42)));
        let b = demo_code(&mut Rng::new(Some(42)));
        assert_eq!(a, b);
    }

    #[test]
    fn demo_words_differ() {
        let mut rng = Rng::new(Some(7));
        for _ in 0..200 {
            let w = demo_words(&mut rng);
            for i in 0..w.len() {
                assert!(!w[i + 1..].contains(&w[i]), "{w:?}");
            }
        }
    }

    #[test]
    fn fingerprint_shape() {
        let fp = demo_fingerprint(&mut Rng::new(Some(1)));
        assert_eq!(fp.len(), 7 + 43);
    }

    #[test]
    fn countdown_format() {
        assert_eq!(mmss(Duration::from_secs(15 * 60)), "15:00");
        assert_eq!(mmss(Duration::from_secs(61)), "1:01");
    }

    // ---------------------------------------------------------------- the real connect, against made-up accounts and a made-up server

    use crate::agent::key::testdir::TempDir;
    use crate::agent::testkit::{FakeHttp, reply};
    use crate::doctor::{Check, Level};

    const STARTED: &str = r#"{"device_code":"abcdefghijklmnopqrstuvwxyz0123456789ABCDEFG","user_code":"WAVE-7K4Q-X2MP","verification_uri":"https://account.test/link","expires_in":600,"interval":1,"words":["amber","river","cedar","fox"]}"#;
    const SERVER_TOKEN: &str = r#"{"access_token":"aaaaaaaaaaaaaaaa.bbbbbbbbbbbbbbbbb.cccccccccccccc","token_type":"Bearer","expires_in":900,"scope":"server:register","company":"acme","company_name":"Acme GmbH"}"#;
    const REF: &str = "11111111-1111-4111-8111-111111111111.22222222-2222-4222-8222-222222222222";
    const ENROLLED: &str = r#"{"server_ref":"11111111-1111-4111-8111-111111111111.22222222-2222-4222-8222-222222222222","server_id":"x","name":"web-01","status":"new","company":"acme"}"#;

    fn host() -> Host {
        Host {
            name: "web-01".into(),
            os: "Ubuntu 24.04".into(),
            user: "root".into(),
        }
    }

    fn good_checks() -> Vec<Check> {
        ["os", "cpu", "disk"]
            .into_iter()
            .map(|id| Check {
                id,
                label: "Check",
                label_de: "Prüfung",
                level: Level::Ok,
                detail: "fine".into(),
                detail_de: "in Ordnung".into(),
            })
            .collect()
    }

    /// One run of `connect` in `lang` against a made-up account, a made-up Wave relay and a made-up server (nothing real is read or written).
    /// Returns what was shown.
    fn run_connect(
        lang: Lang,
        account: Vec<std::result::Result<crate::connect::Reply, ConnectError>>,
        relay_replies: Vec<std::result::Result<crate::connect::Reply, ConnectError>>,
        yes: bool,
        sign_in_only: bool,
    ) -> (Outcome, String) {
        let dir = TempDir::new("connect-screens");
        let sys = crate::setup::fake::Fake::new();
        let machine = Machine {
            sys: &sys,
            paths: relay::Paths {
                dir: dir.path().join("lib"),
            },
            checks: &good_checks,
            pc: None,
            bg: None,
        };
        let account_http = FakeHttp::new(account);
        let relay_http = FakeHttp::new(relay_replies);
        let acct = Account::parse("https://account.test").unwrap();
        let relay_acct = Account::parse("https://relay.test").unwrap();
        let enrol = Enrol {
            relay: &relay_acct,
            http: &relay_http,
            yes,
            trust: Vec::new(),
            agent_ssh: None,
        };
        let mut term = Term::capture();
        let out = connect_on(
            &mut term,
            &host(),
            &acct,
            &account_http,
            (!sign_in_only).then_some(&enrol),
            lang,
            &machine,
        )
        .unwrap();
        (out, term.shown())
    }

    fn signed_in() -> Vec<std::result::Result<crate::connect::Reply, ConnectError>> {
        vec![
            reply(200, STARTED),
            reply(200, SERVER_TOKEN),
            reply(200, r#"{"company_name":"Acme GmbH"}"#),
        ]
    }

    /// Words that only the other language has: a screen in one language must have none of them.
    const GERMAN_WORDS: [&str; 15] = [
        "Dev-Agenten",
        "verbinden",
        "Verbunden",
        "angemeldet",
        "Angemeldet",
        "Schlüssel",
        "Rechner",
        "Konto",
        "Wörter",
        "Registriert",
        "Zugang",
        "wurde",
        "Behebe",
        "Einrichtung",
        "Seite",
    ];
    const ENGLISH_WORDS: [&str; 11] = [
        "dev agent",
        "Sign in",
        "Signed in",
        "Connected.",
        "Registered",
        "Nothing was changed",
        "Connect ",
        "server key",
        "Open ",
        "Words",
        "the daemon",
    ];

    #[test]
    fn the_server_connect_is_german_by_default_and_english_with_lang_en_from_the_first_line_to_the_last()
     {
        let (de_out, de) = run_connect(
            Lang::De,
            signed_in(),
            vec![reply(201, ENROLLED)],
            true,
            false,
        );
        let (en_out, en) = run_connect(
            Lang::En,
            signed_in(),
            vec![reply(201, ENROLLED)],
            true,
            false,
        );
        println!("---- stonewave connect (German, the default)\n{de}");
        println!("---- stonewave --lang en connect\n{en}");
        assert!(matches!(de_out, Outcome::Done), "{de}");
        assert!(matches!(en_out, Outcome::Done), "{en}");
        for want in [
            "Rechner",
            "Konto",
            "Im Browser anmelden, um diesen Server zu verbinden",
            "Wörter",
            "Die Seite zeigt dieselben vier Wörter",
            "Angemeldet",
            "web-01 mit Acme GmbH verbinden?",
            "Das macht einen Schlüssel für diesen Server",
            "Registriert",
            "Vorprüfung",
            "Verbunden. Wave zeigt diesen Server innerhalb einer Minute.",
            "`sudo stonewave revoke` schließt sie für immer",
        ] {
            assert!(de.contains(want), "{want} missing in:\n{de}");
        }
        for want in [
            "host",
            "Sign in to connect this server",
            "Words",
            "Signed in",
            "Connect web-01 to Acme GmbH?",
            "Makes a key for this server",
            "Registered",
            "Precheck",
            "Connected. Wave shows this server within a minute.",
        ] {
            assert!(en.contains(want), "{want} missing in:\n{en}");
        }
        for w in ENGLISH_WORDS {
            assert!(!de.contains(w), "{w:?} in the German screen:\n{de}");
        }
        for w in GERMAN_WORDS {
            assert!(!en.contains(w), "{w:?} in the English screen:\n{en}");
        }
    }

    #[test]
    fn the_questions_and_the_ends_of_the_server_connect_follow_the_language() {
        // nobody to ask: the question is shown with the hint of the language, the answer is no
        let (out, de) = run_connect(Lang::De, signed_in(), vec![], false, false);
        assert!(matches!(out, Outcome::Declined), "{de}");
        assert!(de.contains("Verbinden?"), "{de}");
        assert!(de.contains("j ja"), "{de}");
        assert!(de.contains("n nein"), "{de}");
        assert!(de.contains("Es wurde nichts geändert."), "{de}");
        assert!(de.contains("Mit --yes verbindest du ohne Frage."), "{de}");
        let (_, en) = run_connect(Lang::En, signed_in(), vec![], false, false);
        assert!(en.contains("Connect?"), "{en}");
        assert!(en.contains("y yes"), "{en}");
        assert!(en.contains("Nothing was changed."), "{en}");

        // sign in only
        let (out, de) = run_connect(Lang::De, signed_in(), vec![], false, true);
        assert!(matches!(out, Outcome::Done));
        assert!(de.contains("Nur angemeldet"), "{de}");
        let (_, en) = run_connect(Lang::En, signed_in(), vec![], false, true);
        assert!(en.contains("Sign-in only"), "{en}");

        // the sign-in is declined, or the code runs out
        let denied = vec![
            reply(200, STARTED),
            reply(400, r#"{"error":"access_denied"}"#),
        ];
        let (out, de) = run_connect(Lang::De, denied, vec![], true, false);
        assert!(matches!(out, Outcome::Declined), "{de}");
        assert!(de.contains("Nicht verbunden"), "{de}");
        assert!(
            de.contains("Auf diesem Server wurde nichts geändert."),
            "{de}"
        );
        let expired = vec![
            reply(200, STARTED),
            reply(400, r#"{"error":"expired_token"}"#),
        ];
        let (out, de) = run_connect(Lang::De, expired, vec![], true, false);
        assert!(matches!(out, Outcome::Failed), "{de}");
        assert!(de.contains("Der Code ist abgelaufen"), "{de}");
        assert!(de.contains("sudo stonewave connect"), "{de}");

        // the account does not start the sign-in, or Wave does not take the server: plain sentences, never a raw code
        let (out, de) = run_connect(
            Lang::De,
            vec![reply(500, r#"{"error":"boom"}"#)],
            vec![],
            true,
            false,
        );
        assert!(matches!(out, Outcome::Failed));
        assert!(de.contains("Das Anmelden ließ sich nicht starten"), "{de}");
        assert!(de.contains("Das Konto hat abgelehnt"), "{de}");
        let (out, de) = run_connect(
            Lang::De,
            signed_in(),
            vec![reply(403, r#"{"error":{"code":"forbidden"}}"#)],
            true,
            false,
        );
        assert!(matches!(out, Outcome::Failed));
        assert!(
            de.contains("Wave hat diesen Server nicht angenommen"),
            "{de}"
        );
        assert!(de.contains("Wave hat abgelehnt"), "{de}");
        for w in ENGLISH_WORDS {
            assert!(!de.contains(w), "{w:?} in:\n{de}");
        }
        let _ = REF;
    }

    // ---------------------------------------------------------------- the connect of a Windows PC

    /// A made-up background part: it records what `connect` asked of it and answers as the test says.
    struct FakeBg {
        calls: std::cell::RefCell<Vec<String>>,
        install: std::cell::RefCell<std::result::Result<Vec<String>, String>>,
        line: std::cell::Cell<crate::pc_service::Line>,
        dir: std::path::PathBuf,
    }

    impl crate::pc_service::Background for FakeBg {
        fn install(&self, _: Lang) -> std::result::Result<Vec<String>, String> {
            self.calls.borrow_mut().push("install".into());
            // the key is on disk when the task is made
            assert!(self.dir.join("server.key").is_file());
            self.install.borrow().clone()
        }
        fn wait_online(&self, _since: u64) -> crate::pc_service::Line {
            self.calls.borrow_mut().push("wait".into());
            self.line.get()
        }
        fn reset_line(&self, now: u64) -> std::io::Result<()> {
            // not in `calls`: the order of the others is what the tests check
            let layout = crate::pc_service::Layout {
                server: self.dir.clone(),
                logs: self.dir.clone(),
            };
            crate::pc_service::write_connecting(&layout, now)
        }
        fn clear_revoked(&self) -> std::io::Result<()> {
            self.calls.borrow_mut().push("clear".into());
            match std::fs::remove_file(self.dir.join("revoked")) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            }
        }
    }

    /// A made-up PC: the folder under `%LOCALAPPDATA%`, the machine that must not be touched, and what `icacls` was asked.
    struct Pc {
        dir: TempDir,
        sys: crate::setup::fake::Fake,
        exec: crate::agent::exec::fake::Fake,
        bg: FakeBg,
    }

    impl Pc {
        fn new() -> Pc {
            let dir = TempDir::new("connect-pc");
            let server = relay::Paths::pc_in(dir.path()).dir;
            Pc {
                bg: FakeBg {
                    calls: Default::default(),
                    install: std::cell::RefCell::new(Ok(Vec::new())),
                    line: std::cell::Cell::new(crate::pc_service::Line::Up),
                    dir: server,
                },
                dir,
                sys: crate::setup::fake::Fake::new(),
                exec: crate::agent::exec::fake::Fake::new(&[]),
            }
        }

        fn calls(&self) -> Vec<String> {
            self.bg.calls.borrow().clone()
        }

        fn paths(&self) -> relay::Paths {
            relay::Paths::pc_in(self.dir.path())
        }

        /// The files of the PC's folder, by name.
        fn names(&self) -> Vec<String> {
            let mut v: Vec<String> = std::fs::read_dir(self.paths().dir)
                .map(|d| {
                    d.map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                        .collect()
                })
                .unwrap_or_default();
            v.sort();
            v
        }
    }

    fn host_pc() -> Host {
        Host {
            name: "office-pc".into(),
            os: "Windows 11 (26300)".into(),
            user: "ada".into(),
        }
    }

    /// `connect` as on a Windows PC, against made-up accounts: what was shown, and how it ended.
    fn run_connect_pc(
        pc: &Pc,
        lang: Lang,
        account: Vec<std::result::Result<crate::connect::Reply, ConnectError>>,
        relay_replies: Vec<std::result::Result<crate::connect::Reply, ConnectError>>,
        yes: bool,
        sign_in_only: bool,
    ) -> (Outcome, String) {
        let machine = Machine {
            sys: &pc.sys,
            paths: pc.paths(),
            checks: &|| panic!("a PC runs no checks of a server"),
            pc: Some(crate::agent::key::Acl {
                exec: &pc.exec,
                user: "TESTPC\\ada",
            }),
            bg: Some(&pc.bg),
        };
        let account_http = FakeHttp::new(account);
        let relay_http = FakeHttp::new(relay_replies);
        let acct = Account::parse("https://account.test").unwrap();
        let relay_acct = Account::parse("https://relay.test").unwrap();
        let enrol = Enrol {
            relay: &relay_acct,
            http: &relay_http,
            yes,
            trust: Vec::new(),
            agent_ssh: None,
        };
        let mut term = Term::capture();
        let out = connect_on(
            &mut term,
            &host_pc(),
            &acct,
            &account_http,
            (!sign_in_only).then_some(&enrol),
            lang,
            &machine,
        )
        .unwrap();
        (out, term.shown())
    }

    #[test]
    fn a_pc_signs_in_enrols_and_keeps_the_key_without_any_server_setup() {
        for lang in [Lang::De, Lang::En] {
            let pc = Pc::new();
            let (out, shown) = run_connect_pc(
                &pc,
                lang,
                signed_in(),
                vec![reply(201, ENROLLED)],
                true,
                false,
            );
            println!("---- stonewave connect on a Windows PC ({lang:?})\n{shown}");
            assert!(matches!(out, Outcome::Done), "{shown}");

            // the key and the identity are where `doctor` looks for them, and they are the ones Wave answered
            assert_eq!(pc.names(), ["server.json", "server.key", "tunnel.json"]);
            let (key, id) = relay::load(&pc.paths()).expect("what was saved can be read again");
            assert_eq!(id.server_ref, REF);
            assert_eq!(id.name, "web-01");
            assert_eq!(id.relay, "https://relay.test");
            assert_eq!(key.public_b64u().len(), 43);
            let local = pc.dir.path().join("stonewave").join("server");
            assert!(local.join("server.json").is_file());

            // nothing of the Linux setup ran: no command, no file, no user, no service
            assert!(pc.sys.commands().is_empty(), "{:?}", pc.sys.commands());
            assert!(pc.sys.users.borrow().is_empty());
            assert!(pc.sys.enabled.borrow().is_empty() && pc.sys.active.borrow().is_empty());
            assert_eq!(
                pc.sys.files.borrow().len(),
                2,
                "only the two files it started with"
            );
            for linux in [
                "sudo",
                "sshd",
                "SSH",
                "Vorprüfung",
                "Precheck",
                "daemon",
                "Server einrichten",
                "server setup",
                "Daemon",
                "systemd",
            ] {
                assert!(!shown.contains(linux), "{linux:?} in:\n{shown}");
            }

            // the rights go through icacls for this user and take SYSTEM and the Administrators out (Windows only)
            let icacls = pc.exec.lines();
            if cfg!(windows) {
                assert_eq!(icacls.len(), 3, "folder, key, identity: {icacls:?}");
                for l in &icacls {
                    assert!(l.starts_with("icacls "), "{l}");
                    assert!(l.contains("/inheritance:r /grant:r TESTPC\\ada:"), "{l}");
                    assert!(l.ends_with("/remove:g *S-1-5-18 *S-1-5-32-544"), "{l}");
                }
            } else {
                assert!(icacls.is_empty(), "{icacls:?}");
            }

            // the task was set up after the key was stored, and the line was waited for; the marker was cleared first
            assert_eq!(pc.calls(), ["clear", "install", "wait"]);
            // `stonewave status` is not promised yet
            assert!(!shown.contains("stonewave status"), "{shown}");

            // the secret is not on the screen
            let seed = std::fs::read_to_string(pc.paths().seed()).unwrap();
            assert!(!shown.contains(seed.trim()), "the key is on the screen");
            if lang == Lang::De {
                for want in [
                    "diesen PC zu verbinden",
                    "Diesen PC mit Wave verbinden",
                    "office-pc mit Acme GmbH verbinden?",
                    "ohne Administratorrechte",
                    "Registriert",
                    "Der PC ist online in Wave.",
                    "solange du in Windows angemeldet bist",
                    "Wave kann auf diesem PC nichts starten oder lesen",
                    "`stonewave doctor`",
                ] {
                    assert!(shown.contains(want), "{want} missing in:\n{shown}");
                }
                for w in ENGLISH_WORDS {
                    assert!(!shown.contains(w), "{w:?} in the German screen:\n{shown}");
                }
            } else {
                for want in [
                    "Sign in to connect this PC",
                    "Connect office-pc to Acme GmbH?",
                    "no administrator rights",
                    "The PC is online in Wave.",
                    "as long as you are signed in to Windows",
                    "Wave cannot start or read anything on this PC",
                    "`stonewave doctor`",
                ] {
                    assert!(shown.contains(want), "{want} missing in:\n{shown}");
                }
                for w in GERMAN_WORDS {
                    assert!(!shown.contains(w), "{w:?} in the English screen:\n{shown}");
                }
            }
        }
    }

    #[test]
    fn a_pc_that_says_no_or_signs_in_only_writes_nothing() {
        let pc = Pc::new();
        let (out, de) = run_connect_pc(&pc, Lang::De, signed_in(), vec![], false, false);
        assert!(matches!(out, Outcome::Declined), "{de}");
        assert!(de.contains("Es wurde nichts geändert."), "{de}");
        assert!(pc.names().is_empty());
        let (out, de) = run_connect_pc(&pc, Lang::De, signed_in(), vec![], false, true);
        assert!(matches!(out, Outcome::Done), "{de}");
        assert!(
            de.contains("Nur angemeldet: Auf diesem PC wurde nichts geändert"),
            "{de}"
        );
        let denied = vec![
            reply(200, STARTED),
            reply(400, r#"{"error":"access_denied"}"#),
        ];
        let (out, de) = run_connect_pc(&pc, Lang::De, denied, vec![], true, false);
        assert!(matches!(out, Outcome::Declined), "{de}");
        assert!(de.contains("Auf diesem PC wurde nichts geändert."), "{de}");
        let expired = vec![
            reply(200, STARTED),
            reply(400, r#"{"error":"expired_token"}"#),
        ];
        let (_, de) = run_connect_pc(&pc, Lang::De, expired, vec![], true, false);
        assert!(
            de.contains("Starte `stonewave connect` noch einmal"),
            "{de}"
        );
        assert!(!de.contains("sudo"), "{de}");
        assert!(pc.names().is_empty());
        assert!(pc.exec.lines().is_empty());
        assert!(pc.calls().is_empty(), "no task without an enrolment");
    }

    #[test]
    fn a_line_that_is_not_up_yet_is_said_as_it_is() {
        for lang in [Lang::De, Lang::En] {
            let pc = Pc::new();
            pc.bg.line.set(crate::pc_service::Line::NotYet);
            let (out, shown) = run_connect_pc(
                &pc,
                lang,
                signed_in(),
                vec![reply(201, ENROLLED)],
                true,
                false,
            );
            println!("---- still connecting ({lang:?})\n{shown}");
            // the PC is enrolled and the task runs: that is no failure
            assert!(matches!(out, Outcome::Done), "{shown}");
            let (want, not) = if lang == Lang::De {
                ("verbindet sich noch", "ist online in Wave")
            } else {
                ("is still connecting", "is online in Wave")
            };
            assert!(shown.contains(want), "{shown}");
            assert!(shown.contains("`stonewave doctor`"), "{shown}");
            assert!(!shown.contains(not), "must not claim online:\n{shown}");
            assert!(!shown.contains("stonewave status"), "{shown}");
        }
    }

    #[test]
    fn a_company_without_server_connections_gets_the_calm_sentence_at_the_end_too() {
        for lang in [Lang::De, Lang::En] {
            let pc = Pc::new();
            pc.bg.line.set(crate::pc_service::Line::NotEnabled);
            let (out, shown) = run_connect_pc(
                &pc,
                lang,
                signed_in(),
                vec![reply(201, ENROLLED)],
                true,
                false,
            );
            assert!(matches!(out, Outcome::Failed), "{shown}");
            let want = crate::pc_service::relay_not_enabled_line(lang);
            assert!(shown.trim_end().ends_with(want), "{shown}");
            assert!(!shown.contains("relay_not_enabled"), "{shown}");
            // the key stays
            assert_eq!(pc.names(), ["server.json", "server.key", "tunnel.json"]);
        }
    }

    #[test]
    fn a_task_that_cannot_be_made_leaves_the_pc_enrolled_and_says_so_calmly() {
        for lang in [Lang::De, Lang::En] {
            let pc = Pc::new();
            *pc.bg.install.borrow_mut() =
                Err("`schtasks /Create` failed: Access is denied.".into());
            let (out, shown) = run_connect_pc(
                &pc,
                lang,
                signed_in(),
                vec![reply(201, ENROLLED)],
                true,
                false,
            );
            println!("---- no task ({lang:?})\n{shown}");
            assert!(matches!(out, Outcome::Failed), "{shown}");
            // the key stays, nothing was waited for
            assert_eq!(pc.names(), ["server.json", "server.key", "tunnel.json"]);
            assert_eq!(pc.calls(), ["clear", "install"]);
            let want = if lang == Lang::De {
                "ließ sich nicht einrichten"
            } else {
                "could not be set up"
            };
            assert!(shown.contains(want), "{shown}");
            assert!(shown.contains("Access is denied"), "{shown}");
            assert!(shown.contains("`stonewave connect`"), "{shown}");
            assert!(!shown.contains("online in Wave"), "{shown}");
        }
    }

    /// A PC that is connected already: the key is reused, nothing is enrolled, nobody is asked to sign in, and only the task is made again.
    #[test]
    fn a_connected_pc_only_gets_its_task_again() {
        for lang in [Lang::De, Lang::En] {
            let pc = Pc::new();
            // first connect
            let (out, _) = run_connect_pc(
                &pc,
                lang,
                signed_in(),
                vec![reply(201, ENROLLED)],
                true,
                false,
            );
            assert!(matches!(out, Outcome::Done));
            let seed = std::fs::read_to_string(pc.paths().seed()).unwrap();
            pc.bg.calls.borrow_mut().clear();

            let machine = Machine {
                sys: &pc.sys,
                paths: pc.paths(),
                checks: &|| panic!("a PC runs no checks of a server"),
                pc: Some(crate::agent::key::Acl {
                    exec: &pc.exec,
                    user: "TESTPC\\ada",
                }),
                bg: Some(&pc.bg),
            };
            assert_eq!(
                pc_already_connected(&machine).map(|i| i.name),
                Some("web-01".to_owned())
            );
            // no answers are given for the account or the relay: any call to them would fail the test
            let relay_acct = Account::parse("https://relay.test").unwrap();
            let relay_http = FakeHttp::new(vec![]);
            let enrol = Enrol {
                relay: &relay_acct,
                http: &relay_http,
                yes: true,
                trust: Vec::new(),
                agent_ssh: None,
            };
            let mut term = Term::capture();
            let out = connect_pc_again(&mut term, &host_pc(), &enrol, lang, &machine).unwrap();
            let shown = term.shown();
            println!("---- connect again ({lang:?})\n{shown}");
            assert!(matches!(out, Outcome::Done), "{shown}");
            assert_eq!(pc.calls(), ["clear", "install", "wait"]);
            assert_eq!(
                std::fs::read_to_string(pc.paths().seed()).unwrap(),
                seed,
                "the same key"
            );
            assert!(shown.contains("web-01"), "{shown}");
            assert!(
                shown.contains(lang.pick("Schon verbunden", "Already connected")),
                "{shown}"
            );
            // and without --yes it asks first, and a no changes nothing
            pc.bg.calls.borrow_mut().clear();
            let ask = Enrol {
                yes: false,
                ..Enrol {
                    relay: &relay_acct,
                    http: &relay_http,
                    yes: false,
                    trust: Vec::new(),
                    agent_ssh: None,
                }
            };
            let mut term = Term::capture();
            let out = connect_pc_again(&mut term, &host_pc(), &ask, lang, &machine).unwrap();
            assert!(matches!(out, Outcome::Declined), "{}", term.shown());
            assert!(pc.calls().is_empty());
        }
    }

    /// After a NEW enrolment `tunnel.json` is a fresh "connecting" state: a `revoked` state of the old key cannot survive when the daemon never
    /// starts. A PC that is only connected again does not touch it (the user's own revoke leaves its `stopped` state for the daemon to replace).
    #[test]
    fn a_new_enrolment_resets_a_stale_revoked_state_but_connecting_again_does_not() {
        use crate::pc_service::TunnelNote;
        let pc = Pc::new();
        std::fs::create_dir_all(pc.paths().dir).unwrap();
        let tunnel = pc.paths().dir.join("tunnel.json");
        let stale = r#"{"state":"revoked","detail":"Wave cut this server off","ts":1}"#;
        std::fs::write(&tunnel, stale).unwrap();
        assert!(crate::pc_service::wave_cut_off_in(&pc.paths().dir));
        let (out, _) = run_connect_pc(
            &pc,
            Lang::En,
            signed_in(),
            vec![reply(201, ENROLLED)],
            true,
            false,
        );
        assert!(matches!(out, Outcome::Done));
        let note = TunnelNote::parse(&std::fs::read_to_string(&tunnel).unwrap()).unwrap();
        assert_eq!(note.state, "connecting");
        assert!(note.ts > 1, "a fresh time, not the old one: {}", note.ts);
        assert!(
            !crate::pc_service::wave_cut_off_in(&pc.paths().dir),
            "the stale cut-off is gone with the old key"
        );
        // a PC that is connected already keeps what is in the file: the daemon writes the next state
        let kept = r#"{"state":"connected","detail":"","ts":7}"#;
        std::fs::write(&tunnel, kept).unwrap();
        let machine = Machine {
            sys: &pc.sys,
            paths: pc.paths(),
            checks: &|| panic!("a PC runs no checks of a server"),
            pc: Some(crate::agent::key::Acl {
                exec: &pc.exec,
                user: "TESTPC\\ada",
            }),
            bg: Some(&pc.bg),
        };
        let relay_acct = Account::parse("https://relay.test").unwrap();
        let relay_http = FakeHttp::new(vec![]);
        let enrol = Enrol {
            relay: &relay_acct,
            http: &relay_http,
            yes: true,
            trust: Vec::new(),
            agent_ssh: None,
        };
        let mut term = Term::capture();
        let out = connect_pc_again(&mut term, &host_pc(), &enrol, Lang::En, &machine).unwrap();
        assert!(matches!(out, Outcome::Done), "{}", term.shown());
        assert_eq!(std::fs::read_to_string(&tunnel).unwrap(), kept);
    }

    /// Wave cut the PC off earlier (the marker is there): the old key is no use, so `connect` goes the whole way again.
    #[test]
    fn a_pc_that_wave_cut_off_is_not_taken_as_connected() {
        let pc = Pc::new();
        let (out, _) = run_connect_pc(
            &pc,
            Lang::En,
            signed_in(),
            vec![reply(201, ENROLLED)],
            true,
            false,
        );
        assert!(matches!(out, Outcome::Done));
        let machine = Machine {
            sys: &pc.sys,
            paths: pc.paths(),
            checks: &|| panic!("no checks"),
            pc: None,
            bg: None,
        };
        assert!(pc_already_connected(&machine).is_some());
        std::fs::write(pc.paths().dir.join("revoked"), "x").unwrap();
        assert!(pc_already_connected(&machine).is_none());
        // a new connect clears the marker before the task is made
        let (out, _) = run_connect_pc(
            &pc,
            Lang::En,
            signed_in(),
            vec![reply(201, ENROLLED)],
            true,
            false,
        );
        assert!(matches!(out, Outcome::Done));
        assert!(!pc.paths().dir.join("revoked").exists());
    }

    /// The user disconnected this PC with `stonewave revoke`: the key is still good, so `connect` reuses it (no sign-in, no new enrolment),
    /// clears the marker and makes the task again. Status says "von dir getrennt" until then.
    #[test]
    fn connect_after_revoke_reuses_the_key_and_clears_the_marker() {
        for lang in [Lang::De, Lang::En] {
            let pc = Pc::new();
            let (out, _) = run_connect_pc(
                &pc,
                lang,
                signed_in(),
                vec![reply(201, ENROLLED)],
                true,
                false,
            );
            assert!(matches!(out, Outcome::Done));
            let seed = std::fs::read_to_string(pc.paths().seed()).unwrap();
            let layout = crate::pc_service::Layout::in_local(pc.dir.path());
            crate::pc_service::mark_stopped_by_user(&layout, crate::daemon::now_secs()).unwrap();
            crate::pc_service::write_stopped_by_user(&layout, crate::daemon::now_secs()).unwrap();
            // status says it is the user's doing, not Wave's
            let inputs = crate::pc_status::read_files(&layout, crate::daemon::now_secs());
            assert_eq!(
                crate::pc_status::brief(&inputs),
                crate::pc_status::Brief::StoppedByYou
            );
            assert!(!inputs.cut_off);
            pc.bg.calls.borrow_mut().clear();
            let machine = Machine {
                sys: &pc.sys,
                paths: pc.paths(),
                checks: &|| panic!("a PC runs no checks of a server"),
                pc: Some(crate::agent::key::Acl {
                    exec: &pc.exec,
                    user: "TESTPC\\ada",
                }),
                bg: Some(&pc.bg),
            };
            assert!(pc_already_connected(&machine).is_some());
            let relay_acct = Account::parse("https://relay.test").unwrap();
            // no answers for the relay: a second enrolment would fail the test
            let relay_http = FakeHttp::new(vec![]);
            let enrol = Enrol {
                relay: &relay_acct,
                http: &relay_http,
                yes: true,
                trust: Vec::new(),
                agent_ssh: None,
            };
            let mut term = Term::capture();
            let out = connect_pc_again(&mut term, &host_pc(), &enrol, lang, &machine).unwrap();
            assert!(matches!(out, Outcome::Done), "{}", term.shown());
            assert_eq!(pc.calls(), ["clear", "install", "wait"]);
            assert!(!layout.revoked().exists(), "the marker is gone");
            assert_eq!(std::fs::read_to_string(pc.paths().seed()).unwrap(), seed);
        }
    }

    /// The daemon got 78 but could not write the marker: the state `revoked` alone means the key is dead, so `connect` enrols anew, also
    /// when the user's own marker is there too.
    #[test]
    fn a_revoked_state_without_a_marker_is_not_taken_as_connected() {
        let pc = Pc::new();
        let (out, _) = run_connect_pc(
            &pc,
            Lang::En,
            signed_in(),
            vec![reply(201, ENROLLED)],
            true,
            false,
        );
        assert!(matches!(out, Outcome::Done));
        let machine = Machine {
            sys: &pc.sys,
            paths: pc.paths(),
            checks: &|| panic!("no checks"),
            pc: None,
            bg: None,
        };
        assert!(pc_already_connected(&machine).is_some());
        std::fs::write(
            pc.paths().dir.join("tunnel.json"),
            r#"{"state":"revoked","detail":"x","ts":1}"#,
        )
        .unwrap();
        assert!(pc_already_connected(&machine).is_none());
        let layout = crate::pc_service::Layout::in_local(pc.dir.path());
        crate::pc_service::mark_stopped_by_user(&layout, 2).unwrap();
        assert!(pc_already_connected(&machine).is_none());
    }

    /// The daemon stopped because the relay address in `server.json` is unusable: `connect` must not reuse that file, it enrols anew.
    #[test]
    fn a_pc_with_an_unusable_relay_address_is_enrolled_anew_by_connect() {
        let pc = Pc::new();
        let (out, _) = run_connect_pc(
            &pc,
            Lang::En,
            signed_in(),
            vec![reply(201, ENROLLED)],
            true,
            false,
        );
        assert!(matches!(out, Outcome::Done));
        let machine = Machine {
            sys: &pc.sys,
            paths: pc.paths(),
            checks: &|| panic!("no checks"),
            pc: None,
            bg: None,
        };
        let good = relay::load(&pc.paths()).unwrap().1;
        assert!(Account::parse(&good.relay).is_ok());
        assert!(pc_already_connected(&machine).is_some());
        // the file now holds an address nobody can use
        let bad = relay::Identity {
            relay: "this is not an address".into(),
            ..good.clone()
        };
        std::fs::write(pc.paths().identity(), bad.to_json()).unwrap();
        assert!(
            pc_already_connected(&machine).is_none(),
            "not taken as connected"
        );
        // connect goes the whole way again and replaces the file
        let (out, _) = run_connect_pc(
            &pc,
            Lang::En,
            signed_in(),
            vec![reply(201, ENROLLED)],
            true,
            false,
        );
        assert!(matches!(out, Outcome::Done));
        let now = relay::load(&pc.paths()).unwrap().1;
        assert!(Account::parse(&now.relay).is_ok(), "{}", now.relay);
        assert!(pc_already_connected(&machine).is_some());
    }

    /// Wave only switches the relay on for some companies: one calm sentence, nothing written, no code on the screen.
    #[test]
    fn relay_not_enabled_is_one_calm_sentence_and_changes_nothing() {
        let refused = || {
            vec![reply(
                403,
                r#"{"error":{"code":"relay_not_enabled","message":"not for this company"}}"#,
            )]
        };
        for lang in [Lang::De, Lang::En] {
            let pc = Pc::new();
            let (out, shown) = run_connect_pc(&pc, lang, signed_in(), refused(), true, false);
            println!("---- relay_not_enabled on a PC ({lang:?})\n{shown}");
            assert!(matches!(out, Outcome::Failed), "{shown}");
            assert!(pc.names().is_empty(), "nothing is stored");
            assert!(pc.exec.lines().is_empty());
            let want = if lang == Lang::De {
                "Deine Firma hat Server-Verbindungen bei Wave noch nicht eingeschaltet. Es wurde nichts geändert; frag bitte bei Stonewave nach."
            } else {
                "Your company does not have server connections switched on at Wave yet. Nothing was changed; please ask Stonewave."
            };
            assert!(shown.contains(want), "{shown}");
            for dump in ["relay_not_enabled", "403", "error", "Meldung", "abgelehnt"] {
                assert!(!shown.contains(dump), "{dump:?} in:\n{shown}");
            }
            // the last line of the screen is that sentence: nothing follows it
            assert!(shown.trim_end().ends_with(want), "{shown}");
        }
        // the same on a Linux server: the setup does not start
        let (out, de) = run_connect(Lang::De, signed_in(), refused(), true, false);
        assert!(matches!(out, Outcome::Failed), "{de}");
        assert!(
            de.contains("Server-Verbindungen bei Wave noch nicht eingeschaltet"),
            "{de}"
        );
        assert!(!de.contains("Vorprüfung"), "{de}");
        // another refusal is still told with the account's own word
        let (_, de) = run_connect(
            Lang::De,
            signed_in(),
            vec![reply(403, r#"{"error":{"code":"forbidden"}}"#)],
            true,
            false,
        );
        assert!(
            de.contains("Wave hat abgelehnt (Meldung: forbidden)"),
            "{de}"
        );
    }

    #[test]
    fn the_system_name_sent_to_wave_fits_what_wave_keeps() {
        assert_eq!(cut("Windows 11 (26300)".into(), 80), "Windows 11 (26300)");
        let long = "x".repeat(200);
        assert_eq!(cut(long, 80).chars().count(), 80);
        let umlauts = "ä".repeat(100);
        assert_eq!(cut(umlauts, 80).chars().count(), 80);
        assert!(Host::detect(None, None, None).os.chars().count() <= 80);
        assert_eq!(
            Host::detect(None, Some("y".repeat(300)), None)
                .os
                .chars()
                .count(),
            80
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_windows_pc_names_its_system_like_windows_11_and_a_build_number() {
        let os = Host::detect(None, None, None).os;
        assert!(os.starts_with("Windows "), "{os}");
        let open = os.find('(').expect("the build number is in brackets");
        assert!(
            os.ends_with(')')
                && os[open + 1..os.len() - 1]
                    .chars()
                    .all(|c| c.is_ascii_digit()),
            "{os}"
        );
        assert!(os.chars().count() <= 80);
    }
}
