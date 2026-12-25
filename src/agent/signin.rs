//! `stonewave login | logout | whoami | company show`: sign in once, then see who you are and which company it is.
//!
//! The sign-in is the device code flow the other commands use (`purpose: "cli"`): the browser opens, the four words stay on the screen,
//! the person confirms. The token the account hands out is for read access only and lives **only in the system's keychain**
//! ([`super::vault`]): never in a file, an environment variable, a log or any output. Where there is no keychain nothing is stored and
//! the command says so; it then signs in per run.
//!
//! What Wave says goes through `GET /v1/cli/me` and `GET /v1/cli/company` (read only). Every refusal becomes one sentence (German unless
//! `--lang en`, see [`Ctx::lang`]), never a code. The JSON never depends on the language.

use std::process::ExitCode;

use serde_json::{Value, json};

mod account;
mod fleet;
#[cfg(test)]
pub use account::Subscription;
pub use account::{AccountErr, AccountView, account_result, account_rows, read_account};
#[cfg(test)]
pub use account::{account_json, account_text};
#[cfg(test)]
pub use fleet::{Approval, FleetAgent};
pub use fleet::{
    FleetErr, FleetState, FleetView, agent_line, fleet_json, fleet_text, open_in_browser,
    read_fleet,
};

use super::connect_flow::open_link;
use super::dirs::Dirs;
use super::timefmt;
use super::ui::Ui;
use super::vault::{Keychain, Vault, VaultError};
use super::{Ctx, Timing, exec, real_http};
use crate::connect::{
    self, Account, ConnectError, MAX_CLI_TOKEN, Purpose, Token, Wait, error_code, tame,
};
use crate::flow::{Host, Outcome};
use crate::lang::Lang;
use crate::term;

// ------------------------------------------------------------------ what is kept

const ACCESS: &str = "access";
const REFRESH: &str = "refresh";
const INFO: &str = "info";

/// The plain facts about the sign-in: no secret in here, so the start page can show them without reading the token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Info {
    /// The account that issued the token (renewal and logout go there).
    pub account: String,
    /// Wave, where the read routes are.
    pub wave: String,
    pub person: String,
    pub company: String,
    pub expires_at: String,
    /// Whether a renewal token is kept, so an old access token is not the end.
    pub renewable: bool,
}

impl Info {
    fn to_json(&self) -> String {
        json!({
            "v": 1, "account": self.account, "wave": self.wave, "person": self.person,
            "company": self.company, "expires_at": self.expires_at, "renewable": self.renewable
        })
        .to_string()
    }

    fn parse(text: &str) -> Option<Info> {
        let v: Value = serde_json::from_str(text).ok()?;
        let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
        Some(Info {
            account: s("account")?,
            wave: s("wave")?,
            person: tame(&s("person")?, 120),
            company: tame(&s("company")?, 120),
            expires_at: s("expires_at").unwrap_or_default(),
            renewable: v.get("renewable").and_then(Value::as_bool).unwrap_or(false),
        })
    }

    /// The access token is past its time (and nothing can renew it).
    pub fn expired(&self, now: i64) -> bool {
        !self.renewable && timefmt::parse_iso(&self.expires_at).is_some_and(|t| t <= now)
    }
}

/// What the menu and `--plain` know about the sign-in without asking anybody: read from the keychain's plain facts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// No keychain here: nothing can be kept.
    NoKeychain,
    SignedOut,
    SignedIn(Info),
    /// The access token ran out and there is nothing to renew it with: signing in again is the way on.
    Expired(Info),
}

pub fn state(vault: &dyn Vault, now: i64) -> State {
    match vault.get(INFO) {
        Err(_) => State::NoKeychain,
        Ok(None) => State::SignedOut,
        Ok(Some(t)) => match Info::parse(&t) {
            None => State::SignedOut,
            Some(i) if i.expired(now) => State::Expired(i),
            Some(i) => State::SignedIn(i),
        },
    }
}

/// The secrets and the facts together, while a command runs.
pub struct Session {
    token: Token,
    refresh: Option<Token>,
    pub info: Info,
}

fn load(vault: &dyn Vault) -> Result<Option<Session>, VaultError> {
    let Some(info) = vault.get(INFO)?.and_then(|t| Info::parse(&t)) else {
        return Ok(None);
    };
    let Some(token) = vault.get(ACCESS)?.as_deref().and_then(Token::parse) else {
        return Ok(None);
    };
    let refresh = vault.get(REFRESH)?.as_deref().and_then(Token::parse);
    Ok(Some(Session {
        token,
        refresh,
        info,
    }))
}

fn save(vault: &dyn Vault, s: &Session) -> Result<(), VaultError> {
    vault.set(ACCESS, s.token.secret())?;
    match &s.refresh {
        Some(r) => vault.set(REFRESH, r.secret())?,
        None => vault.delete(REFRESH)?,
    }
    // the plain facts last: a sign-in only shows as "angemeldet" when the secrets are in
    vault.set(INFO, &s.info.to_json())
}

fn forget(vault: &dyn Vault) -> Result<(), VaultError> {
    // the plain facts first, so a half-done removal never shows "angemeldet" any more
    vault.delete(INFO)?;
    vault.delete(ACCESS)?;
    vault.delete(REFRESH)
}

// ------------------------------------------------------------------ Wave's read routes

/// Why a read did not work. [`Fail::sentence`] is what the person sees.
#[derive(Debug, PartialEq, Eq)]
enum Fail {
    Network,
    /// 401: the sign-in is no longer valid (renewal is tried once).
    Unauthorized,
    /// 403 `not_a_member`
    NotAMember,
    /// This Wave server does not know the CLI's read access yet: 404 (no such route), 401 `wrong_channel` or 403 `wrong_role` (it does
    /// not accept the CLI's token). It comes with a server update; signing in again would not help, so the sentence says so.
    NotYet,
    /// 405
    Method,
    Other(u16),
    /// A 200 with an answer that does not have the contract's shape.
    Shape,
}

impl Fail {
    fn sentence(&self, lang: Lang) -> String {
        match self {
            Fail::Network => lang.pick("Wave ist gerade nicht erreichbar. Prüfe deine Verbindung und versuche es noch einmal.", "Wave cannot be reached right now. Check your connection and try again.").into(),
            Fail::Unauthorized => lang.pick("Deine Anmeldung gilt nicht mehr. Melde dich mit `stonewave login` neu an.", "Your sign-in is no longer valid. Sign in again with `stonewave login`.").into(),
            Fail::NotAMember => lang.pick("Du bist in dieser Firma kein Mitglied, deshalb zeigt Wave dir nichts. Frag einen Admin der Firma.", "You are not a member of this company, so Wave shows you nothing. Ask an admin of the company.").into(),
            Fail::NotYet => lang.pick("Das ist auf diesem Wave-Server noch nicht verfügbar: Er kennt die Anmeldung der CLI noch nicht. Es kommt mit dem nächsten Server-Update.", "This is not available on this Wave server yet: it does not know the CLI's sign-in. It comes with the next server update.").into(),
            Fail::Method => lang.pick("Wave hat diese Anfrage dieser Version der CLI abgelehnt. Installiere die neueste Version und versuche es noch einmal.", "Wave refused this request from this version of the CLI. Install the newest version and try again.").into(),
            Fail::Other(s) => lang.pick(
                format!("Wave hat unerwartet geantwortet (HTTP {s}). Versuche es später noch einmal."),
                format!("Wave answered unexpectedly (HTTP {s}). Try again later."),
            ),
            Fail::Shape => lang.pick("Wave hat anders geantwortet, als diese Version der CLI es erwartet. Installiere die neueste Version und versuche es noch einmal.", "Wave answered differently than this version of the CLI expects. Install the newest version and try again.").into(),
        }
    }
}

fn read_json(
    http: &dyn connect::Http,
    wave: &Account,
    path: &str,
    token: &Token,
) -> Result<Value, Fail> {
    let r = http
        .send("GET", &wave.url(path), Some(token.secret()), None)
        .map_err(|_| Fail::Network)?;
    match r.status {
        200 => serde_json::from_str(&r.body).map_err(|_| Fail::Shape),
        401 | 403 => {
            let code = serde_json::from_str::<Value>(&r.body)
                .map(|v| error_code(&v))
                .unwrap_or_default();
            Err(match (r.status, code.as_str()) {
                (401, "wrong_channel") | (403, "wrong_role") => Fail::NotYet,
                (401, _) => Fail::Unauthorized,
                _ => Fail::NotAMember,
            })
        }
        404 => Err(Fail::NotYet),
        405 => Err(Fail::Method),
        s => Err(Fail::Other(s)),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Me {
    person_id: String,
    person: String,
    role: String,
    company_id: String,
    company: String,
    slug: String,
    expires_at: String,
}

fn text<'a>(v: &'a Value, k: &str) -> Result<&'a str, Fail> {
    v.get(k).and_then(Value::as_str).ok_or(Fail::Shape)
}

fn parse_me(v: &Value) -> Result<Me, Fail> {
    let m = v.get("member").ok_or(Fail::Shape)?;
    let c = v.get("company").ok_or(Fail::Shape)?;
    Ok(Me {
        person_id: tame(text(m, "id")?, 80),
        person: tame(text(m, "display_name")?, 120),
        role: tame(text(m, "role")?, 40),
        company_id: tame(text(c, "id")?, 80),
        company: tame(text(c, "name")?, 120),
        slug: tame(text(c, "slug")?, 60),
        expires_at: tame(
            v.get("token")
                .and_then(|t| t.get("expires_at"))
                .and_then(Value::as_str)
                .unwrap_or(""),
            40,
        ),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unit {
    id: String,
    name: String,
    parent_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompanyView {
    id: String,
    name: String,
    slug: String,
    member_count: u64,
    modules: Vec<String>,
    units: Vec<Unit>,
}

/// More than this many units or modules are cut (a hostile or broken answer must not flood the screen).
const MAX_ITEMS: usize = 200;

fn parse_company(v: &Value) -> Result<CompanyView, Fail> {
    let list = |k: &str| v.get(k).and_then(Value::as_array).ok_or(Fail::Shape);
    let modules = list("modules")?
        .iter()
        .filter_map(Value::as_str)
        .take(MAX_ITEMS)
        .map(|m| tame(m, 40))
        .collect();
    let mut units = Vec::new();
    for u in list("units")?.iter().take(MAX_ITEMS) {
        units.push(Unit {
            id: tame(text(u, "id")?, 80),
            name: tame(text(u, "name")?, 120),
            parent_id: u
                .get("parent_id")
                .and_then(Value::as_str)
                .map(|p| tame(p, 80)),
        });
    }
    Ok(CompanyView {
        id: tame(text(v, "id")?, 80),
        name: tame(text(v, "name")?, 120),
        slug: tame(text(v, "slug")?, 60),
        member_count: v
            .get("member_count")
            .and_then(Value::as_u64)
            .ok_or(Fail::Shape)?,
        modules,
        units,
    })
}

// ------------------------------------------------------------------ the sign-in

pub struct Opts {
    pub account: Account,
    /// The account was named (`--account` or `STONEWAVE_ACCOUNT_URL`): a kept sign-in of another one is then not used.
    pub account_said: bool,
    /// `--wave` or `STONEWAVE_WAVE_URL`, parsed.
    pub wave: Option<Account>,
    pub no_browser: bool,
    pub env: fn(&str) -> Option<String>,
}

/// Where Wave is: what the account says; where it says nothing, `--wave` or `STONEWAVE_WAVE_URL`. Those never move a sign-in away from
/// the address the account names. There is no built-in address: a guess could send the token to the wrong place.
fn wave_address(o: &Opts, grant: Option<&str>, lang: Lang) -> Result<Account, String> {
    let named = grant.map(|from| Account::parse_as("Wave", from));
    match (&o.wave, named) {
        (Some(w), Some(Ok(theirs))) if !w.same_as(&theirs) => Err(lang.pick(
            format!("Nichts gesendet: Das Konto nennt für Wave {}. Lass --wave und STONEWAVE_WAVE_URL weg.", theirs.base()),
            format!("Nothing was sent: the account names {} for Wave. Leave --wave and STONEWAVE_WAVE_URL out.", theirs.base()),
        )),
        (Some(w), _) => Ok(w.clone()),
        (None, Some(Ok(theirs))) => Ok(theirs),
        (None, Some(Err(_))) => Err(lang.pick("Die Adresse von Wave, die das Konto geschickt hat, ist nicht brauchbar. Gib sie mit --wave an.", "The address of Wave that the account sent is not usable. Give it with --wave.").to_owned()),
        (None, None) => Err(lang.pick("Das Konto hat nicht gesagt, wo Wave ist. Gib die Adresse mit --wave an (oder setze STONEWAVE_WAVE_URL).", "The account did not say where Wave is. Give the address with --wave (or set STONEWAVE_WAVE_URL).").into()),
    }
}

/// Why the kept sign-in is not used: it belongs to another account than the one that was named.
fn other_account(o: &Opts, kept: &str, lang: Lang) -> Option<String> {
    let theirs = o.account_said && !Account::parse(kept).is_ok_and(|kept| kept.same_as(&o.account));
    theirs.then(|| {
        let kept = tame(kept, 120);
        lang.pick(
            format!("Nichts gesendet: Deine Anmeldung gehört zum Konto {kept}. Lass --account und STONEWAVE_ACCOUNT_URL weg."),
            format!("Nothing was sent: your sign-in belongs to the account {kept}. Leave --account and STONEWAVE_ACCOUNT_URL out."),
        )
    })
}

/// One plain sentence (German unless `--lang en`) for whatever the account refused or did wrong while signing in; never a raw code.
pub(super) fn account_sentence(e: &ConnectError, lang: Lang) -> String {
    match e {
        ConnectError::Network(_) => lang.pick("Das Konto ist gerade nicht erreichbar. Prüfe deine Verbindung und versuche es noch einmal.", "The account cannot be reached right now. Check your connection and try again.").into(),
        ConnectError::Server(c) if c == "wave_url_not_configured" => lang.pick("Anmelden geht gerade nicht: Der Server ist noch nicht fertig eingerichtet.", "Signing in does not work right now: the server is not fully set up yet.").into(),
        ConnectError::Server(c) if c == "invalid_request" => lang.pick("Anmelden geht noch nicht: Das Konto bietet die Anmeldung für die CLI noch nicht an.", "Signing in does not work yet: the account does not offer the sign-in for the CLI yet.").into(),
        ConnectError::Server(c) if c == crate::connect::LINK_USED => lang.pick("Dieser Link wurde schon benutzt. Warst das nicht du, sag deinem Menschen: in Wave „Ablehnen“ drücken und dir eine neue Zeile schicken.", crate::connect::LINK_USED).into(),
        ConnectError::Server(c) if c == crate::connect::LINK_INVALID => lang.pick("Dieser Link gilt nicht mehr. Bitte deinen Menschen um eine neue Zeile aus Wave.", crate::connect::LINK_INVALID).into(),
        ConnectError::Server(m) if m.contains("too many") => lang.pick("Zu viele Versuche von dieser Adresse. Warte ein paar Minuten und versuche es noch einmal.", "Too many tries from this address. Wait a few minutes and try again.").into(),
        ConnectError::Server(_) => lang.pick("Das Konto hat das Anmelden abgelehnt. Versuche es später noch einmal.", "The account refused the sign-in. Try again later.").into(),
        ConnectError::Protocol(_) | ConnectError::BadAddress(_) => lang.pick("Das Konto hat anders geantwortet, als diese Version der CLI es erwartet. Installiere die neueste Version und versuche es noch einmal.", "The account answered differently than this version of the CLI expects. Install the newest version and try again.").into(),
    }
}

/// The name of this computer as the account wants it: it becomes the `device` of the session, and renewal must repeat it exactly, so the rule
/// is fixed and the same on every call: lower case, only the first label (before the first dot), only `[a-z0-9-]` (anything else, non-ASCII
/// included, is dropped), no `-` at the ends, at most 63 characters, and at least 3: a shorter name gets `-cli` appended (and an empty one
/// becomes `cli-host`).
pub(crate) fn device_name(host: &str) -> String {
    let first = host.trim().split('.').next().unwrap_or("");
    let mut n: String = first
        .chars()
        .flat_map(char::to_lowercase)
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-')
        .take(63)
        .collect();
    n = n.trim_matches('-').to_owned();
    if n.is_empty() {
        return "cli-host".to_owned();
    }
    if n.len() < 3 {
        n.push_str("-cli");
    }
    n
}

fn stop(ui: &mut dyn Ui, what: &str, detail: &str) -> term::Result<Outcome> {
    ui.fail(what);
    if !detail.is_empty() {
        ui.note(detail);
    }
    ui.flush()?;
    Ok(Outcome::Failed)
}

/// The device code sign-in, up to a session that Wave has confirmed. Nothing is stored here.
fn sign_in(ctx: &Ctx<'_>, ui: &mut dyn Ui, o: &Opts) -> term::Result<Result<Session, Outcome>> {
    let lang = ctx.lang;
    let http = (ctx.http_for)(&o.account);
    let started = match connect::start_cli(&*http, &o.account, &device_name(ctx.host), ctx.os) {
        Ok(s) => s,
        Err(e) => {
            return Ok(Err(stop(ui, &account_sentence(&e, lang), "")?));
        }
    };
    let mark = ui.mark();
    let (link, prefilled) = started.link(&o.account);
    ui.heading(lang.pick("Im Browser anmelden", "Sign in in the browser"));
    ui.kv(
        lang.pick("Seite", "Page"),
        link.trim_start_matches("https://"),
    );
    ui.kv("Code", &started.user_code);
    ui.kv(lang.pick("Wörter", "Words"), &started.words.join(" · "));
    let opened = open_link(ctx, o.no_browser, o.env, &link);
    ui.note(match (opened, prefilled) {
        (true, true) => lang.pick(
            "Dein Browser ist offen, der Code ist schon eingetragen. Bestätige dort.",
            "Your browser is open, the code is already filled in. Confirm there.",
        ),
        (true, false) => lang.pick(
            "Dein Browser ist offen. Gib dort den Code ein.",
            "Your browser is open. Enter the code there.",
        ),
        (false, _) => lang.pick(
            "Öffne den Link auf einem beliebigen Gerät mit Browser und gib den Code ein.",
            "Open the link on any device with a browser and enter the code.",
        ),
    });
    ui.note(lang.pick(
        "Die Seite zeigt dieselben vier Wörter. Bestätige nur, wenn sie gleich sind und du das selbst gestartet hast.",
        "The page shows the same four words. Only confirm if they match and you started this yourself.",
    ));
    ui.blank();
    ui.flush()?;
    let waited = {
        let mut pace = ui.pace();
        connect::wait_for_approval_as(&*http, &o.account, &started, &mut *pace, Purpose::Cli)
    };
    ui.finish_wait(mark);
    let waited = match waited? {
        Ok(w) => w,
        Err(e) => {
            return Ok(Err(stop(ui, &account_sentence(&e, lang), "")?));
        }
    };
    match waited.end {
        Wait::Denied => {
            ui.fail(lang.pick(
                "Nicht angemeldet: du hast abgelehnt",
                "Not signed in: you declined",
            ));
            ui.flush()?;
            return Ok(Err(Outcome::Declined));
        }
        Wait::Expired => {
            return Ok(Err(stop(
                ui,
                lang.pick("Der Code ist abgelaufen", "The code has expired"),
                lang.pick(
                    "Starte das Anmelden noch einmal, dann gibt es einen neuen Code.",
                    "Start signing in again to get a new code.",
                ),
            )?));
        }
        Wait::Approved => {}
    }
    let approved = waited.approved.expect("approved comes with the answer");
    let grant = approved.cli.expect("a CLI sign-in comes with its grant");
    if approved.token.len() > MAX_CLI_TOKEN
        || grant
            .refresh_token
            .as_ref()
            .is_some_and(|r| r.len() > MAX_CLI_TOKEN)
    {
        return Ok(Err(stop(
            ui,
            lang.pick(
                "Die Anmeldung ist zu lang für den Schlüsselbund dieses Computers.",
                "The sign-in is too long for this computer's keychain.",
            ),
            lang.pick(
                "Das Konto hat ein Token geschickt, das hier nicht gespeichert werden kann. Es wurde nichts gespeichert.",
                "The account sent a token that cannot be stored here. Nothing was stored.",
            ),
        )?));
    }
    let wave = match wave_address(o, grant.wave_url.as_deref(), lang) {
        Ok(w) => w,
        Err(e) => {
            return Ok(Err(stop(
                ui,
                lang.pick(
                    "Die Anmeldung kann nicht weitergehen",
                    "Signing in cannot go on",
                ),
                &e,
            )?));
        }
    };
    let mut session = Session {
        token: approved.token,
        refresh: grant.refresh_token,
        info: Info {
            account: o.account.base().to_owned(),
            wave: wave.base().to_owned(),
            person: String::new(),
            company: approved.company_name,
            expires_at: grant
                .expires_in
                .map(|s| timefmt::format_iso(timefmt::now_secs() + i64::try_from(s).unwrap_or(0)))
                .unwrap_or_default(),
            renewable: false,
        },
    };
    session.info.renewable = session.refresh.is_some();
    // Wave says who this is: that is what is shown and kept, not what the account sent along
    let wave_http = (ctx.http_for)(&wave);
    let me = read_json(&*wave_http, &wave, "/v1/cli/me", &session.token).and_then(|v| parse_me(&v));
    match me {
        Ok(me) => apply_me(&mut session.info, &me),
        Err(f) => {
            return Ok(Err(stop(
                ui,
                lang.pick(
                    "Wave nimmt die Anmeldung nicht an",
                    "Wave does not accept the sign-in",
                ),
                &f.sentence(lang),
            )?));
        }
    }
    Ok(Ok(session))
}

fn apply_me(info: &mut Info, me: &Me) {
    info.person = me.person.clone();
    info.company = me.company.clone();
    if !me.expires_at.is_empty() {
        info.expires_at = me.expires_at.clone();
    }
}

/// `stonewave login`.
pub fn login(ctx: &Ctx<'_>, ui: &mut dyn Ui, vault: &dyn Vault, o: &Opts) -> term::Result<Outcome> {
    let lang = ctx.lang;
    ui.banner()?;
    ui.kv(lang.pick("an", "to"), &o.account.host_text());
    ui.blank();
    let session = match sign_in(ctx, ui, o)? {
        Ok(s) => s,
        Err(outcome) => return Ok(outcome),
    };
    ui.ok(
        lang.pick("Angemeldet", "Signed in"),
        &format!("{} · {}", session.info.person, session.info.company),
    );
    match save(vault, &session) {
        Ok(()) => {
            ui.note(lang.pick(
                "Gemerkt im Schlüsselbund dieses Computers; beim nächsten Mal musst du dich nicht wieder anmelden.",
                "Kept in this computer's keychain; next time you do not have to sign in again.",
            ));
            ui.note(lang.pick(
                "Abmelden: `stonewave logout`.",
                "Sign out: `stonewave logout`.",
            ));
            ui.flush()?;
            Ok(Outcome::Done)
        }
        Err(e) => {
            // a half-written entry must not look like a sign-in
            let _ = forget(vault);
            ui.warn(&lang.pick(
                format!(
                    "Aber nicht gemerkt: {}. Auf diesem Computer meldest du dich bei jedem Aufruf neu an.",
                    e.text(lang)
                ),
                format!(
                    "But not kept: {}. On this computer you sign in again with every call.",
                    e.text(lang)
                ),
            ));
            ui.flush()?;
            Ok(Outcome::Failed)
        }
    }
}

/// `stonewave logout`: the local entries are deleted and the account is asked to end the sign-in.
pub fn logout(
    ctx: &Ctx<'_>,
    ui: &mut dyn Ui,
    vault: &dyn Vault,
    o: &Opts,
) -> term::Result<Outcome> {
    let lang = ctx.lang;
    let signed_out = lang.pick("Abgemeldet", "Signed out");
    let session = match load(vault) {
        Ok(Some(s)) => s,
        Ok(None) => {
            // nothing complete is there; leftovers of a broken state are removed all the same
            let _ = forget(vault);
            ui.ok(
                signed_out,
                lang.pick("Du warst nicht angemeldet.", "You were not signed in."),
            );
            ui.flush()?;
            return Ok(Outcome::Done);
        }
        Err(e) => {
            return stop(
                ui,
                lang.pick("Abmelden nicht möglich", "Cannot sign out"),
                &lang.pick(
                    format!(
                        "{}. Es ist auch nichts gespeichert, das jemand lesen könnte.",
                        e.text(lang)
                    ),
                    format!(
                        "{}. Also nothing is stored that anyone could read.",
                        e.text(lang)
                    ),
                ),
            );
        }
    };
    if let Some(why) = other_account(o, &session.info.account, lang) {
        return stop(ui, lang.pick("Noch angemeldet", "Still signed in"), &why);
    }
    if let Err(e) = forget(vault) {
        return stop(
            ui,
            lang.pick(
                "Das Abmelden ging nicht durch",
                "Signing out did not go through",
            ),
            &lang.pick(
                format!(
                    "Der Schlüsselbund sagt: {}. Versuche es noch einmal.",
                    e.text(lang)
                ),
                format!("The keychain says: {}. Try again.", e.text(lang)),
            ),
        );
    }
    // the account ends the session only for the renewal token (the access token alone ends nothing but itself), and an access token
    // is good for minutes: so an old one is renewed first. Only a 200 or 204 counts as "ended"; a 401 never does.
    let mut session = session;
    let ended = match Account::parse(&session.info.account) {
        Ok(acct) => {
            let http = (ctx.http_for)(&acct);
            let call = |s: &Session| {
                let body = match &s.refresh {
                    Some(r) => json!({ "refresh_token": r.secret() }),
                    None => json!({}),
                }
                .to_string();
                http.send(
                    "POST",
                    &acct.url("/v1/auth/logout"),
                    Some(s.token.secret()),
                    Some(&body),
                )
            };
            let old = timefmt::parse_iso(&session.info.expires_at)
                .is_some_and(|t| t <= timefmt::now_secs());
            if old {
                // nothing is kept again: the vault was emptied above
                let _ = renew(ctx, &mut session, None);
            }
            let mut r = call(&session);
            if matches!(&r, Ok(x) if x.status == 401)
                && !old
                && renew(ctx, &mut session, None).is_some()
            {
                r = call(&session);
            }
            matches!(r, Ok(x) if (x.status == 200 || x.status == 204) && session.refresh.is_some())
        }
        Err(_) => false,
    };
    if ended {
        ui.ok(
            signed_out,
            lang.pick(
                "Hier gelöscht und im Konto beendet.",
                "Deleted here and ended in the account.",
            ),
        );
        ui.flush()?;
        Ok(Outcome::Done)
    } else {
        ui.ok(signed_out, lang.pick("Hier gelöscht.", "Deleted here."));
        ui.warn(lang.pick(
            "Im Konto ließ sich die Anmeldung nicht beenden; sie läuft von selbst ab (das Zugriffs-Token nach Minuten, die Erneuerung nach 30 Tagen ohne Nutzung, Standard des Kontos).",
            "The sign-in could not be ended in the account; it runs out by itself (the access token after minutes, the renewal after 30 days without use, the account's default).",
        ));
        ui.flush()?;
        Ok(Outcome::Failed)
    }
}

// ------------------------------------------------------------------ reading with the session

/// Renews the access token with the renewal token (`POST /v1/auth/refresh`, the account's own route). None when that does not work.
fn renew(ctx: &Ctx<'_>, s: &mut Session, vault: Option<&dyn Vault>) -> Option<()> {
    let refresh = s.refresh.clone()?;
    let acct = Account::parse(&s.info.account).ok()?;
    let http = (ctx.http_for)(&acct);
    let body =
        json!({ "refresh_token": refresh.secret(), "device": device_name(ctx.host) }).to_string();
    let r = http
        .send("POST", &acct.url("/v1/auth/refresh"), None, Some(&body))
        .ok()?;
    if r.status != 200 {
        return None;
    }
    let v: Value = serde_json::from_str(&r.body).ok()?;
    let token = v
        .get("access_token")
        .and_then(Value::as_str)
        .and_then(Token::parse)?;
    // a renewal token that is there but unusable ends the renewal (the person is told to sign in again), nothing is changed
    let refresh = match v.get("refresh_token").filter(|r| !r.is_null()) {
        None => None,
        Some(r) => Some(r.as_str().and_then(Token::parse)?),
    };
    s.token = token;
    // a renewal token is used once: the new one replaces it
    s.refresh = refresh;
    s.info.renewable = s.refresh.is_some();
    if let Some(n) = v.get("expires_in").and_then(Value::as_u64) {
        s.info.expires_at =
            timefmt::format_iso(timefmt::now_secs() + i64::try_from(n).unwrap_or(0));
    }
    if let Some(v) = vault {
        let _ = save(v, s);
    }
    Some(())
}

/// One authenticated read. A 401 first tries the renewal, once.
fn get(
    ctx: &Ctx<'_>,
    s: &mut Session,
    vault: Option<&dyn Vault>,
    path: &str,
) -> Result<Value, Fail> {
    let wave = Account::parse_as("Wave", &s.info.wave).map_err(|_| Fail::Shape)?;
    let http = (ctx.http_for)(&wave);
    match read_json(&*http, &wave, path, &s.token) {
        Err(Fail::Unauthorized) if renew(ctx, s, vault).is_some() => {
            read_json(&*http, &wave, path, &s.token)
        }
        other => other,
    }
}

/// What the typed read commands need: the kept sign-in, or (without a keychain, with a person present) a sign-in for this run.
pub struct Reader<'a> {
    pub ctx: &'a Ctx<'a>,
    pub vault: &'a dyn Vault,
    pub opts: &'a Opts,
}

impl Reader<'_> {
    /// The session to read with, and whether it is kept (`Some(vault)`) or lasts for this run only.
    fn session(&self, ui: Option<&mut dyn Ui>) -> Result<(Session, Option<&dyn Vault>), String> {
        let lang = self.ctx.lang;
        match load(self.vault) {
            Ok(Some(s)) => {
                if let Some(why) = other_account(self.opts, &s.info.account, lang) {
                    return Err(why);
                }
                // the kept sign-in goes to the address it was made for: a flag or STONEWAVE_WAVE_URL cannot name another one
                if let Some(w) = &self.opts.wave
                    && !Account::parse_as("Wave", &s.info.wave).is_ok_and(|kept| kept.same_as(w))
                {
                    let kept = tame(&s.info.wave, 120);
                    return Err(lang.pick(
                        format!("Nichts gesendet: Deine Anmeldung gehört zu {kept}. Lass --wave und STONEWAVE_WAVE_URL weg."),
                        format!("Nothing was sent: your sign-in belongs to {kept}. Leave --wave and STONEWAVE_WAVE_URL out."),
                    ));
                }
                if s.info.expired(timefmt::now_secs()) {
                    return Err(lang
                        .pick(
                            "Deine Anmeldung ist abgelaufen. Melde dich mit `stonewave login` neu an.",
                            "Your sign-in has expired. Sign in again with `stonewave login`.",
                        )
                        .into());
                }
                Ok((s, Some(self.vault)))
            }
            Ok(None) => Err(lang
                .pick(
                    "Du bist nicht angemeldet. `stonewave login` meldet dich an.",
                    "You are not signed in. `stonewave login` signs you in.",
                )
                .into()),
            Err(e) => match ui {
                None => Err(lang.pick(
                    format!(
                        "Dieser Computer hat keinen Schlüsselbund ({}), deshalb merkt sich die CLI keine Anmeldung. Starte den Befehl in einem Terminal, dann meldest du dich für diesen Aufruf an.",
                        e.text(lang)
                    ),
                    format!(
                        "This computer has no keychain ({}), so the CLI keeps no sign-in. Run the command in a terminal and you sign in for this call.",
                        e.text(lang)
                    ),
                )),
                Some(ui) => {
                    ui.note(&lang.pick(
                        format!(
                            "Dieser Computer hat keinen Schlüsselbund ({}). Du meldest dich nur für diesen Aufruf an; gemerkt wird nichts.",
                            e.text(lang)
                        ),
                        format!(
                            "This computer has no keychain ({}). You sign in for this call only; nothing is kept.",
                            e.text(lang)
                        ),
                    ));
                    match sign_in(self.ctx, ui, self.opts) {
                        Ok(Ok(s)) => Ok((s, None)),
                        Ok(Err(_)) => Err(lang
                            .pick("Du bist nicht angemeldet.", "You are not signed in.")
                            .into()),
                        Err(_) => Err(lang
                            .pick(
                                "Das Anmelden wurde abgebrochen.",
                                "Signing in was cancelled.",
                            )
                            .into()),
                    }
                }
            },
        }
    }

    pub fn whoami(&self, ui: Option<&mut dyn Ui>) -> Result<Me, String> {
        let (mut s, kept) = self.session(ui)?;
        let lang = self.ctx.lang;
        let v = get(self.ctx, &mut s, kept, "/v1/cli/me").map_err(|f| f.sentence(lang))?;
        let me = parse_me(&v).map_err(|f| f.sentence(lang))?;
        if let Some(vault) = kept {
            // the facts on the start page follow what Wave says now
            apply_me(&mut s.info, &me);
            let _ = vault.set(INFO, &s.info.to_json());
        }
        Ok(me)
    }

    pub fn company(&self, ui: Option<&mut dyn Ui>) -> Result<CompanyView, String> {
        let (mut s, kept) = self.session(ui)?;
        let lang = self.ctx.lang;
        let v = get(self.ctx, &mut s, kept, "/v1/cli/company").map_err(|f| f.sentence(lang))?;
        parse_company(&v).map_err(|f| f.sentence(lang))
    }
}

// ------------------------------------------------------------------ what is shown

pub fn whoami_json(me: &Me) -> String {
    json!({
        "schema": "stonewave.whoami/1",
        "person": { "id": me.person_id, "name": me.person, "role": me.role },
        "company": { "id": me.company_id, "name": me.company, "slug": me.slug },
        "expires_at": if me.expires_at.is_empty() { Value::Null } else { json!(me.expires_at) },
    })
    .to_string()
}

pub fn whoami_text(me: &Me, lang: Lang) -> String {
    let until = if me.expires_at.is_empty() {
        String::new()
    } else {
        lang.pick(
            format!(", gültig bis {}", timefmt::date_of(&me.expires_at)),
            format!(", valid until {}", timefmt::date_of(&me.expires_at)),
        )
    };
    lang.pick(
        format!(
            "Angemeldet als {} ({}) in {}{until}.\n",
            me.person, me.role, me.company
        ),
        format!(
            "Signed in as {} ({}) in {}{until}.\n",
            me.person, me.role, me.company
        ),
    )
}

pub fn company_json(c: &CompanyView) -> String {
    json!({
        "schema": "stonewave.company/1",
        "id": c.id, "name": c.name, "slug": c.slug, "member_count": c.member_count,
        "modules": c.modules,
        "units": c.units.iter().map(|u| json!({"id": u.id, "name": u.name, "parent_id": u.parent_id})).collect::<Vec<_>>(),
    })
    .to_string()
}

pub fn company_text(c: &CompanyView, lang: Lang) -> String {
    let mut o = format!("{}: {}\n", lang.pick("Firma", "Company"), c.name);
    o.push_str(&format!(
        "{}: {}\n",
        lang.pick("Mitglieder", "Members"),
        c.member_count
    ));
    if c.modules.is_empty() {
        o.push_str(lang.pick("Module: keine\n", "Modules: none\n"));
    } else {
        o.push_str(&format!(
            "{}: {}\n",
            lang.pick("Module", "Modules"),
            c.modules.join(", ")
        ));
    }
    if c.units.is_empty() {
        o.push_str(lang.pick("Einheiten: keine\n", "Units: none\n"));
    } else {
        o.push_str(&format!(
            "{} ({}):\n",
            lang.pick("Einheiten", "Units"),
            c.units.len()
        ));
        // children under their parent; a unit whose parent is not in the list stands at the top, and a loop cannot go on for ever
        let known = |id: &str| c.units.iter().any(|u| u.id == id);
        let mut seen: Vec<&str> = Vec::new();
        fn walk<'a>(
            c: &'a CompanyView,
            parent: Option<&str>,
            depth: usize,
            known: &dyn Fn(&str) -> bool,
            seen: &mut Vec<&'a str>,
            o: &mut String,
        ) {
            for u in &c.units {
                let top = match (&u.parent_id, parent) {
                    (None, None) => true,
                    (Some(p), None) => !known(p),
                    _ => false,
                };
                let child = parent.is_some() && u.parent_id.as_deref() == parent;
                if (top || child) && !seen.contains(&u.id.as_str()) && depth < 8 {
                    seen.push(&u.id);
                    o.push_str(&format!("{}{}\n", "  ".repeat(depth + 1), u.name));
                    walk(c, Some(&u.id), depth + 1, known, seen, o);
                }
            }
        }
        walk(c, None, 0, &known, &mut seen, &mut o);
    }
    o
}

// ------------------------------------------------------------------ the typed commands

/// The help in German, the language of the program unless `--lang en` is given. Same commands, options and exit codes as [`HELP_EN`].
const HELP_DE: &str = "\
Aufruf: stonewave login | logout | whoami [--json] | company show [--json] | fleet [--json] | account [--json]

  login             Einmal mit deinem Stonewave-Konto anmelden (der Browser öffnet sich, die vier Wörter bleiben auf dem Bildschirm)
  logout            Die Anmeldung von diesem Computer löschen und im Konto beenden
  whoami            Wer du bist und in welcher Firma: `--json` gibt {schema: \"stonewave.whoami/1\", person, company, expires_at} aus
  company show      Name, Mitglieder, Module und Einheiten deiner Firma: `--json` gibt `stonewave.company/1` aus
  fleet             Die Agenten, die du sehen darfst (Art, wie es ihnen geht, woran sie arbeiten), und die offenen Freigaben, nur lesen: `--json` gibt `stonewave.fleet/1` aus. Freigaben werden in Wave entschieden, nie hier
  account           Dein Konto: Name, Firma, Plan, gültig bis, und die Adresse des Konto-Portals (der Browser wird nie geöffnet): `--json` gibt `stonewave.account/1` aus

Die Anmeldung liegt nur im Schlüsselbund dieses Computers (nie in einer Datei oder der Umgebung). Ohne Schlüsselbund wird nichts gemerkt,
und du meldest dich bei jedem Aufruf neu an. Optionen: --account <url>, --wave <url>, --no-browser, --json (whoami, company show, fleet, account), --lang <de|en>.
Exit-Codes: 0 erledigt, 1 nicht angemeldet oder Wave hat nein gesagt (ein Satz auf stderr), 2 falscher Aufruf.

Agenten-Modus: Mit `--agent <Name>`, `--key-env <NAME>` oder WAVE_AGENT_KEY in der Umgebung (so startet `stonewave agent run` ein Programm) benutzt die CLI
nur den eigenen Schlüssel des Agenten, nie die Anmeldung einer Person. `whoami` und `fleet` fragen dann Wave über dessen MCP-Werkzeuge und sind enger als die Sicht
einer Person (`stonewave.whoami/2`, `stonewave.fleet/2`: nur Agenten aus gemeinsamen Räumen, Freigaben nur, wenn Wave sie Agenten zeigt); `company show` gibt `stonewave.company/2` aus, und was Wave
Agenten noch nicht sagt (etwa die Zahl der Mitglieder), steht als „noch nicht für Agenten verfügbar“ dort; persönliche Agenten sind vorerst ausgeschlossen. Alles, was nur ein Mensch darf, antwortet dort mit Exit-Code 4.
";

const HELP_EN: &str = "\
Usage: stonewave login | logout | whoami [--json] | company show [--json] | fleet [--json] | account [--json]

  login             Sign in once with your Stonewave account (the browser opens, the four words stay on the screen)
  logout            Delete the sign-in from this computer and end it in the account
  whoami            Who you are and which company: `--json` prints {schema: \"stonewave.whoami/1\", person, company, expires_at}
  company show      Name, members, modules and units of your company: `--json` prints `stonewave.company/1`
  fleet             The agents you may see (kind, how they are, what they work on) and the open approvals, read only: `--json` prints `stonewave.fleet/1`. Approvals are decided in Wave, never here
  account           Your account: name, company, plan, valid until, and the address of the account portal (the browser is never opened): `--json` prints `stonewave.account/1`

The sign-in lives only in the keychain of this computer (never in a file or the environment). Without a keychain nothing is kept and
you sign in for each call. Options: --account <url>, --wave <url>, --no-browser, --json (whoami, company show, fleet, account), --lang <de|en>.
Exit codes: 0 done, 1 not signed in or Wave said no (one sentence on stderr), 2 wrong command line.

Agent mode: with `--agent <name>`, `--key-env <NAME>` or WAVE_AGENT_KEY in the environment (which is how `stonewave agent run` starts a program) the CLI uses only
the agent's own key, never a person's sign-in. `whoami` and `fleet` then ask Wave through its MCP tools and are narrower than a person's view (`stonewave.whoami/2`,
`stonewave.fleet/2`: only agents from shared rooms, approvals only when Wave shows them to agents); `company show` prints `stonewave.company/2`, and what Wave does not
tell agents yet (the member count, for one) is said to be 'not available for agents yet'; personal agents are left out for now.
Everything only a person may do answers with exit code 4 there.
";

/// The help of `login`, `logout`, `whoami`, `company` and `fleet`, in the language of the text for people (German unless `--lang en`).
pub fn help(lang: Lang) -> &'static str {
    lang.pick(HELP_DE, HELP_EN)
}

#[derive(Debug)]
pub(crate) struct Args {
    pub(crate) cmd: Cmd,
    pub(crate) json: bool,
    pub(crate) account: Option<String>,
    pub(crate) wave: Option<String>,
    pub(crate) no_browser: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Cmd {
    Login,
    Logout,
    Whoami,
    CompanyShow,
    Fleet,
    Account,
    Help,
}

/// Whether these words are a command line of `login`, `logout`, `whoami`, `company show` or `fleet` (the list of actions is tested against it).
#[cfg(test)]
pub(crate) fn accepts(raw: &[String]) -> bool {
    parse(raw, Lang::En).is_ok()
}

#[cfg(test)]
fn parse(raw: &[String], lang: Lang) -> Result<Args, String> {
    let a = read(raw, lang)?;
    check(&a, lang)?;
    Ok(a)
}

/// The words and options of one of these commands.
pub(crate) fn read(raw: &[String], lang: Lang) -> Result<Args, String> {
    let mut a = Args {
        cmd: Cmd::Help,
        json: false,
        account: None,
        wave: None,
        no_browser: false,
    };
    let mut it = raw.iter();
    let mut words: Vec<&str> = Vec::new();
    while let Some(arg) = it.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f, Some(v.to_owned())),
            _ => (arg.as_str(), None),
        };
        let mut value = |name: &str| {
            inline
                .clone()
                .or_else(|| it.next().cloned())
                .ok_or_else(|| {
                    lang.pick(
                        format!("{name} braucht einen Wert"),
                        format!("{name} needs a value"),
                    )
                })
        };
        match flag {
            "-h" | "--help" | "help" => return Ok(a),
            "--json" => a.json = true,
            "--no-browser" => a.no_browser = true,
            "--account" => a.account = Some(value("--account")?),
            "--wave" => a.wave = Some(value("--wave")?),
            f if f.starts_with('-') => {
                return Err(lang.pick(
                    format!("unbekannte Option {f}"),
                    format!("unknown option {f}"),
                ));
            }
            w => words.push(w),
        }
    }
    a.cmd = match words.as_slice() {
        ["login"] => Cmd::Login,
        ["logout"] => Cmd::Logout,
        ["whoami"] => Cmd::Whoami,
        ["fleet"] => Cmd::Fleet,
        ["account"] => Cmd::Account,
        ["company", "show"] => Cmd::CompanyShow,
        ["company"] => {
            return Err(lang
                .pick("company braucht `show`", "company needs `show`")
                .into());
        }
        ["company", other, ..] => {
            return Err(lang.pick(
                format!("unbekannter Befehl company {other}"),
                format!("unknown command company {other}"),
            ));
        }
        _ => {
            return Err(lang
                .pick("unerwartete Argumente", "unexpected arguments")
                .into());
        }
    };
    Ok(a)
}

/// Whether the options fit the command.
pub(crate) fn check(a: &Args, lang: Lang) -> Result<(), String> {
    if a.cmd != Cmd::Help
        && a.json
        && !matches!(
            a.cmd,
            Cmd::Whoami | Cmd::CompanyShow | Cmd::Fleet | Cmd::Account
        )
    {
        return Err(lang
            .pick(
                "--json geht nur mit whoami, company show, fleet und account",
                "--json only works with whoami, company show, fleet and account",
            )
            .into());
    }
    Ok(())
}

fn env_url(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

/// Whether a person is looking at the screen (a terminal for both ends): only then a command may ask for a sign-in.
/// With `--no-input` nobody is ever asked, whatever the terminal is.
fn person_present() -> bool {
    use crossterm::tty::IsTty;
    !crate::no_input::on() && std::io::stdin().is_tty() && std::io::stdout().is_tty()
}

/// Whether `whoami`, `company show` and `fleet` may start a sign-in for this run: nobody asked for JSON, a person is there, and no `--no-input`.
fn may_sign_in_inline(json: bool, person_present: bool, no_input: bool) -> bool {
    !json && person_present && !no_input
}

pub(crate) fn run(args: Args, lang: Lang) -> ExitCode {
    if args.cmd == Cmd::Help {
        print!("{}", help(lang));
        return ExitCode::SUCCESS;
    }
    if super::running_as_root() {
        eprintln!(
            "stonewave: {}",
            lang.pick(
                "Starte das als dein normaler Benutzer, nicht als root (die Anmeldung gehört einem Menschen).",
                "run this as your normal user, not as root (the sign-in belongs to a person)."
            )
        );
        return ExitCode::from(2);
    }
    let named = args
        .account
        .clone()
        .or_else(|| env_url("STONEWAVE_ACCOUNT_URL"));
    let account_said = named.is_some();
    let account = {
        let raw = named.unwrap_or_else(|| connect::DEFAULT_ACCOUNT.to_owned());
        match Account::parse(&raw) {
            Ok(a) => a,
            Err(e) => {
                eprintln!("stonewave: {e}");
                return ExitCode::from(2);
            }
        }
    };
    let wave = match args.wave.clone().or_else(|| env_url("STONEWAVE_WAVE_URL")) {
        None => None,
        Some(w) => match Account::parse_as("Wave", &w) {
            Ok(a) => Some(a),
            Err(e) => {
                eprintln!("stonewave: {e}");
                return ExitCode::from(2);
            }
        },
    };
    let dirs = match Dirs::system() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("stonewave: {e}");
            return ExitCode::from(2);
        }
    };
    let host = Host::detect(None, None, None);
    let system = exec::System;
    let ctx = Ctx {
        dirs: &dirs,
        exec: &system,
        http_for: &real_http,
        host: &host.name,
        os: &host.os,
        timing: Timing::default(),
        lang,
    };
    let vault = Keychain::system();
    let opts = Opts {
        account,
        account_said,
        wave,
        no_browser: args.no_browser,
        env: super::connect_flow::real_env,
    };
    match args.cmd {
        Cmd::Login | Cmd::Logout => with_screen(lang, |ui| match args.cmd {
            Cmd::Login => login(&ctx, ui, &vault, &opts),
            _ => logout(&ctx, ui, &vault, &opts),
        }),
        Cmd::Whoami | Cmd::CompanyShow | Cmd::Fleet | Cmd::Account => {
            let reader = Reader {
                ctx: &ctx,
                vault: &vault,
                opts: &opts,
            };
            // a sign-in for this run only happens where there is no keychain, a person is there and nobody asked for JSON
            let inline = may_sign_in_inline(args.json, person_present(), crate::no_input::on());
            let show = |out: Result<String, String>| match out {
                Ok(t) => {
                    print!("{t}");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("stonewave: {e}");
                    ExitCode::from(1)
                }
            };
            let run = |ui: Option<&mut dyn Ui>| -> Result<String, String> {
                match args.cmd {
                    Cmd::Whoami => reader.whoami(ui).map(|me| {
                        if args.json {
                            format!("{}\n", whoami_json(&me))
                        } else {
                            whoami_text(&me, lang)
                        }
                    }),
                    Cmd::Fleet => reader
                        .fleet(ui)
                        .map(|f| {
                            if args.json {
                                format!("{}\n", fleet_json(&f))
                            } else {
                                fleet_text(&f, lang)
                            }
                        })
                        .map_err(|e| e.sentence_in(lang)),
                    Cmd::Account => account_result(reader.account(ui), args.json, lang),
                    _ => reader.company(ui).map(|c| {
                        if args.json {
                            format!("{}\n", company_json(&c))
                        } else {
                            company_text(&c, lang)
                        }
                    }),
                }
            };
            if inline && vault.get(INFO).is_err() {
                // no keychain: the sign-in screens, then the answer
                let mut term = match term::Term::open(&term::Options::default()) {
                    Ok(t) => t,
                    Err(e) => {
                        eprintln!(
                            "stonewave: {}: {e}",
                            lang.pick("kann nicht starten", "cannot start")
                        );
                        return ExitCode::FAILURE;
                    }
                };
                let mut ui = super::ui::TermUi::new(&mut term, lang);
                let out = run(Some(&mut ui));
                drop(term);
                show(out)
            } else {
                show(run(None))
            }
        }
        Cmd::Help => unreachable!("handled above"),
    }
}

/// The screens of `login` and `logout`: the terminal, in the language of the text for people, and the exit code from what happened.
fn with_screen(lang: Lang, f: impl FnOnce(&mut dyn Ui) -> term::Result<Outcome>) -> ExitCode {
    let mut term = match term::Term::open(&term::Options::default()) {
        Ok(t) => t,
        Err(e) => {
            eprintln!(
                "stonewave: {}: {e}",
                lang.pick("kann nicht starten", "cannot start")
            );
            return ExitCode::FAILURE;
        }
    };
    let result = {
        let mut ui = super::ui::TermUi::new(&mut term, lang);
        f(&mut ui)
    };
    drop(term);
    match result {
        Ok(Outcome::Done) => ExitCode::SUCCESS,
        Ok(Outcome::Declined | Outcome::Failed) => ExitCode::from(1),
        Err(term::Error::Interrupted) => {
            eprintln!(
                "\n  {}",
                lang.pick(
                    "abgebrochen. Es wurde nichts gespeichert.",
                    "cancelled. Nothing was stored."
                )
            );
            ExitCode::from(130)
        }
        Err(term::Error::Io(e)) if e.kind() == std::io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(term::Error::Io(e)) => {
            eprintln!("stonewave: {}", super::key::scrub(&e.to_string()));
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod inline_tests {
    use super::may_sign_in_inline;

    #[test]
    fn no_input_never_starts_a_sign_in() {
        assert!(may_sign_in_inline(false, true, false));
        assert!(!may_sign_in_inline(false, true, true), "--no-input");
        assert!(!may_sign_in_inline(true, true, false), "--json");
        assert!(!may_sign_in_inline(false, false, false), "no person");
    }
}

#[cfg(test)]
mod tests;
