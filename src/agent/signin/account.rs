//! `stonewave account [--json]`: who you are, which company, which plan and until when, and the way into the account portal. Read only.
//!
//! Two reads of the **account** (not Wave), both `GET`, both with the person's kept sign-in (role `cli_read`): `/v1/me` answers
//! `{name, plan, company: {id, name}}`, `/v1/billing/subscription` answers `{subscription: null | {...}}`. Buying, changing and cancelling stay in
//! the browser: the answer carries the link to the portal and nothing here ever opens it (the menu does, on Enter, when a person asks).
//!
//! Every refusal is one calm sentence in both languages, never a code. Everything that comes from the network goes through `tame()`.

use serde_json::{Value, json};

use super::{
    Account, Ctx, Keychain, Opts, Reader, Session, Timing, Token, Ui, Vault, error_code, exec,
    real_http, renew, tame, timefmt,
};
use crate::connect::Http;
use crate::lang::Lang;

/// Why the account could not be read. [`AccountErr::sentence`] is what the person sees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountErr {
    /// The account does not answer.
    Network,
    /// 401: the sign-in is no longer valid (a renewal was tried once).
    Unauthorized,
    /// 403 `not_member`: the person has left the company of the sign-in.
    NotMember,
    /// 403 `wrong_role`: this sign-in is not the read-only one of a person.
    WrongRole,
    /// A 200 that does not have the shape this version of the CLI knows.
    Shape,
    /// Any other status.
    Other(u16),
    /// There is no usable sign-in on this computer: the sentence is already in the language asked for.
    Session(String),
}

impl AccountErr {
    pub fn sentence(&self, lang: Lang) -> String {
        match self {
            AccountErr::Network => lang.pick("Das Konto ist gerade nicht erreichbar. Prüfe deine Verbindung und versuche es noch einmal.", "The account cannot be reached right now. Check your connection and try again.").into(),
            AccountErr::Unauthorized => lang.pick("Deine Anmeldung gilt nicht mehr. Melde dich mit `stonewave login` neu an.", "Your sign-in is no longer valid. Sign in again with `stonewave login`.").into(),
            AccountErr::NotMember => lang.pick("Du gehörst nicht mehr zu dieser Firma. Melde dich mit `stonewave login` in einer Firma an, zu der du gehörst.", "You are no longer in this company. Sign in with `stonewave login` to a company you belong to.").into(),
            AccountErr::WrongRole => lang.pick("Diese Anmeldung passt hier nicht. Melde dich mit `stonewave login` neu an.", "This sign-in does not fit here. Please sign in again with `stonewave login`.").into(),
            AccountErr::Shape => lang.pick("Das Konto hat anders geantwortet, als diese Version der CLI es erwartet. Aktualisiere die CLI mit `stonewave update` und versuche es noch einmal.", "The account answered differently than this version of the CLI expects. Update the CLI with `stonewave update` and try again.").into(),
            AccountErr::Other(s) => lang.pick(
                format!("Das Konto hat unerwartet geantwortet (HTTP {s}). Versuche es später noch einmal."),
                format!("The account answered unexpectedly (HTTP {s}). Try again later."),
            ),
            AccountErr::Session(s) => s.clone(),
        }
    }
}

/// The subscription of the person, as the account says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subscription {
    pub plan_id: String,
    pub name_de: String,
    pub name_en: String,
    pub status: String,
    pub started_at: Option<String>,
    pub renews_at: Option<String>,
    pub cancel_at_period_end: bool,
    pub grace_until: Option<String>,
    pub source: String,
}

impl Subscription {
    /// The end of what the person has paid for or been given: after a failed payment the end of the grace time, otherwise the date the plan
    /// runs out (cancelled to the end of the period, or granted by hand). A plan that renews has no end, only a renewal date.
    pub fn valid_until(&self) -> Option<&str> {
        if self.status == "past_due" && self.grace_until.is_some() {
            return self.grace_until.as_deref();
        }
        if self.cancel_at_period_end || self.source == "admin" {
            return self.renews_at.as_deref();
        }
        None
    }

    fn name(&self, lang: Lang) -> &str {
        lang.pick(&self.name_de, &self.name_en)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountView {
    pub name: String,
    /// The plan id of `/v1/me`.
    pub plan: String,
    pub company_id: String,
    pub company: String,
    /// Boxed: the menu keeps a view in its events and its state, and most of the size is the subscription.
    pub subscription: Option<Box<Subscription>>,
    /// The portal of the account that issued the sign-in; this program only prints or opens it.
    pub portal: String,
}

impl AccountView {
    /// The plan as a person reads it: the name of the subscription, else the plan id.
    pub fn plan_name(&self, lang: Lang) -> String {
        match &self.subscription {
            Some(s) => s.name(lang).to_owned(),
            None => self.plan.clone(),
        }
    }
}

// ------------------------------------------------------------------ reading

fn read(http: &dyn Http, base: &Account, path: &str, token: &Token) -> Result<Value, AccountErr> {
    let r = http
        .send("GET", &base.url(path), Some(token.secret()), None)
        .map_err(|_| AccountErr::Network)?;
    match r.status {
        200 => serde_json::from_str(&r.body).map_err(|_| AccountErr::Shape),
        401 => Err(AccountErr::Unauthorized),
        403 => {
            let code = serde_json::from_str::<Value>(&r.body)
                .map(|v| error_code(&v))
                .unwrap_or_default();
            Err(match code.as_str() {
                "not_member" => AccountErr::NotMember,
                "wrong_role" => AccountErr::WrongRole,
                _ => AccountErr::Other(403),
            })
        }
        s => Err(AccountErr::Other(s)),
    }
}

/// One authenticated read of the account. A 401 first tries the renewal, once.
fn get(
    ctx: &Ctx<'_>,
    s: &mut Session,
    vault: Option<&dyn Vault>,
    base: &Account,
    path: &str,
) -> Result<Value, AccountErr> {
    let http = (ctx.http_for)(base);
    match read(&*http, base, path, &s.token) {
        Err(AccountErr::Unauthorized) if renew(ctx, s, vault).is_some() => {
            read(&*http, base, path, &s.token)
        }
        other => other,
    }
}

fn str_of<'a>(v: &'a Value, k: &str) -> Result<&'a str, AccountErr> {
    v.get(k).and_then(Value::as_str).ok_or(AccountErr::Shape)
}

/// A text that may be missing or `null`; anything else is a shape this version does not know.
fn opt_str(v: &Value, k: &str, max: usize) -> Result<Option<String>, AccountErr> {
    match v.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(tame(s, max))),
        Some(_) => Err(AccountErr::Shape),
    }
}

/// `{name, plan, company: {id, name}}` and `{subscription: null | {...}}` into one view.
fn parse(me: &Value, sub: &Value, portal: String) -> Result<AccountView, AccountErr> {
    let company = me.get("company").ok_or(AccountErr::Shape)?;
    let subscription = match sub.get("subscription").ok_or(AccountErr::Shape)? {
        Value::Null => None,
        s @ Value::Object(_) => {
            let name = s.get("name").ok_or(AccountErr::Shape)?;
            Some(Box::new(Subscription {
                plan_id: tame(str_of(s, "plan_id")?, 80),
                name_de: tame(str_of(name, "de")?, 80),
                name_en: tame(str_of(name, "en")?, 80),
                status: tame(str_of(s, "status")?, 40),
                started_at: opt_str(s, "started_at", 40)?,
                renews_at: opt_str(s, "renews_at", 40)?,
                cancel_at_period_end: match s.get("cancel_at_period_end") {
                    None | Some(Value::Null) => false,
                    Some(Value::Bool(b)) => *b,
                    Some(_) => return Err(AccountErr::Shape),
                },
                grace_until: opt_str(s, "grace_until", 40)?,
                source: opt_str(s, "source", 40)?.unwrap_or_default(),
            }))
        }
        _ => return Err(AccountErr::Shape),
    };
    Ok(AccountView {
        name: tame(str_of(me, "name")?, 120),
        plan: tame(str_of(me, "plan")?, 40),
        company_id: tame(str_of(company, "id")?, 80),
        company: tame(str_of(company, "name")?, 120),
        subscription,
        portal,
    })
}

impl Reader<'_> {
    /// The person's account page: the kept sign-in (or, with a person present and no keychain, one for this run) and two reads of the account
    /// that issued it. No new way of signing in: this is the session `login` made, renewed the way every other read renews it.
    pub fn account(&self, ui: Option<&mut dyn Ui>) -> Result<AccountView, AccountErr> {
        let (mut s, kept) = self.session(ui).map_err(AccountErr::Session)?;
        let base = Account::parse(&s.info.account).map_err(|_| AccountErr::Shape)?;
        let me = get(self.ctx, &mut s, kept, &base, "/v1/me")?;
        let sub = get(self.ctx, &mut s, kept, &base, "/v1/billing/subscription")?;
        parse(&me, &sub, base.url("/portal"))
    }
}

// ------------------------------------------------------------------ what is shown

pub fn account_json(a: &AccountView) -> String {
    let sub = a.subscription.as_ref().map(|s| {
        json!({
            "plan_id": s.plan_id,
            "name": {"de": s.name_de, "en": s.name_en},
            "status": s.status,
            "started_at": s.started_at,
            "renews_at": s.renews_at,
            "cancel_at_period_end": s.cancel_at_period_end,
            "valid_until": s.valid_until(),
            "grace_until": s.grace_until,
        })
    });
    json!({
        "schema": "stonewave.account/1",
        "person": { "name": a.name },
        "company": { "id": a.company_id, "name": a.company },
        "plan": a.plan,
        "subscription": sub,
        "portal_url": a.portal,
    })
    .to_string()
}

/// The lines of the page, as (label, value) pairs: the text command and the menu show the same facts.
pub fn account_rows(a: &AccountView, lang: Lang) -> Vec<(&'static str, String)> {
    let mut rows = vec![
        (lang.pick("Person", "Person"), a.name.clone()),
        (lang.pick("Firma", "Company"), a.company.clone()),
        (lang.pick("Plan", "Plan"), a.plan_name(lang)),
    ];
    match &a.subscription {
        None => rows.push((
            lang.pick("Abo", "Subscription"),
            lang.pick("kein aktives Abo", "no active subscription")
                .to_owned(),
        )),
        Some(s) => {
            if let Some(end) = s.valid_until() {
                rows.push((
                    lang.pick("Gültig bis", "Valid until"),
                    timefmt::date_of(end),
                ));
            } else if let Some(r) = &s.renews_at {
                rows.push((lang.pick("Verlängert am", "Renews on"), timefmt::date_of(r)));
            }
            if s.status == "past_due" {
                rows.push((
                    lang.pick("Hinweis", "Note"),
                    lang.pick(
                        "Die letzte Zahlung ist offen. Im Konto kannst du das klären.",
                        "The last payment is open. You can sort that out in the account.",
                    )
                    .to_owned(),
                ));
            }
        }
    }
    rows
}

pub fn account_text(a: &AccountView, lang: Lang) -> String {
    let mut o = String::new();
    for (k, v) in account_rows(a, lang) {
        o.push_str(&format!("{k}: {v}\n"));
    }
    o.push_str(&format!(
        "{}: {}\n",
        lang.pick("Im Browser öffnen", "Open in the browser"),
        a.portal
    ));
    o
}

/// What the command prints: the text or the JSON line, or the one sentence of the refusal (which `main` writes to stderr and ends with exit code 1).
pub fn account_result(
    r: Result<AccountView, AccountErr>,
    json: bool,
    lang: Lang,
) -> Result<String, String> {
    match r {
        Ok(a) if json => Ok(format!("{}\n", account_json(&a))),
        Ok(a) => Ok(account_text(&a, lang)),
        Err(e) => Err(e.sentence(lang)),
    }
}

// ------------------------------------------------------------------ for the menu: the real machine

/// The account page for the menu: the kept sign-in of this computer, the same two reads as `stonewave account`, in the language of the menu.
/// It never asks for a sign-in (the menu only reads where somebody is signed in), so there is nothing to type here.
pub fn read_account(
    dirs: &crate::agent::dirs::Dirs,
    lang: Lang,
) -> Result<AccountView, AccountErr> {
    let named = std::env::var("STONEWAVE_ACCOUNT_URL")
        .ok()
        .filter(|v| !v.is_empty());
    let account_said = named.is_some();
    let account =
        Account::parse(&named.unwrap_or_else(|| crate::connect::DEFAULT_ACCOUNT.to_owned()))
            .map_err(|e| AccountErr::Session(format!("Die Konto-Adresse geht nicht: {e}")))?;
    let opts = Opts {
        account,
        account_said,
        wave: None,
        no_browser: true,
        env: crate::agent::connect_flow::real_env,
    };
    let vault = Keychain::system();
    let host = crate::flow::Host::detect(None, None, None);
    let system = exec::System;
    let ctx = Ctx {
        dirs,
        exec: &system,
        http_for: &real_http,
        host: &host.name,
        os: &host.os,
        timing: Timing::default(),
        lang,
    };
    Reader {
        ctx: &ctx,
        vault: &vault,
        opts: &opts,
    }
    .account(None)
}
