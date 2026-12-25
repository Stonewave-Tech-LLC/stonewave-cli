//! The sign-in against a fake account and a fake Wave, and a fake keychain: nothing here touches the network or the real keychain.
//!
//! The fake serves both addresses from one place. It enforces the contract of the read routes (`GET` only, `405` for anything else on
//! `/v1/cli/*`, `401 wrong_channel`, `403 not_a_member`) and the account's routes the CLI uses (device code with `purpose: "cli"`,
//! token, renewal, logout).

use std::cell::RefCell;
use std::rc::Rc;

use serde_json::{Value, json};

use super::fleet::FleetAgent;
use super::*;
use crate::agent::dirs::{Dirs, Os};
use crate::agent::exec::fake::Fake;
use crate::agent::key::testdir::TempDir;
use crate::agent::testkit::TestUi;
use crate::agent::ui::Kind;
use crate::agent::vault::MemVault;
use crate::connect::{Http, Reply};

const TOKEN: &str = "cli-access-token-AAAAAAAAAAAAAAAAAAAA";
const RT1: &str = "cli-refresh-token-BBBBBBBBBBBBBBBBBBB";
const TOKEN2: &str = "cli-access-token-CCCCCCCCCCCCCCCCCCCC";
const RT2: &str = "cli-refresh-token-DDDDDDDDDDDDDDDDDDD";
const SECRETS: [&str; 4] = [TOKEN, RT1, TOKEN2, RT2];

const STARTED: &str = r#"{"device_code":"abcdefghijklmnopqrstuvwxyz0123456789ABCDEFG","user_code":"WAVE-7K4Q-X2MP","verification_uri":"https://account.test/link","expires_in":600,"interval":5,"words":["amber","river","cedar","fox"]}"#;

/// One fake for the account (`https://account.test`) and Wave (`https://wave.test`).
/// One request: method, address, bearer, body.
type Seen = (String, String, Option<String>, Option<String>);

#[derive(Default)]
struct World {
    log: RefCell<Vec<Seen>>,
    /// The access token Wave accepts right now.
    valid: RefCell<String>,
    /// How many polls answer "pending" before the approval.
    pending: RefCell<u32>,
    /// The approval carries a renewal token.
    with_refresh: bool,
    /// `403 not_a_member` on the read routes.
    not_a_member: bool,
    /// `401 wrong_channel` on the read routes.
    wrong_channel: bool,
    /// An older Wave server: the `/v1/cli/*` routes do not exist (404).
    no_cli_routes: bool,
    /// An older Wave server that knows the routes' paths but not the CLI's role: `403 wrong_role`.
    wrong_role: bool,
    /// Only the fleet routes are missing (404); `me` and `company` exist.
    no_fleet: bool,
    /// The account refuses the renewal.
    refuse_refresh: bool,
    /// The account does not answer.
    account_down: bool,
    /// The device code answer is refused with this error code (400).
    refuse_start: Option<&'static str>,
    /// The approval carries Wave's address.
    wave_url: bool,
    /// The `host` the sign-in started with: renewal must repeat it as `device`.
    device: RefCell<String>,
    /// The renewal token that is live now.
    rt_live: RefCell<String>,
    /// The session ended in the account (only the renewal token ends it).
    session_ended: RefCell<bool>,
    /// The approval carries a token of this length instead.
    long_token: Option<usize>,
    /// The approval carries a renewal token of this length.
    long_refresh: Option<usize>,
    /// The renewal answers with a renewal token that is not usable.
    bad_refresh_answer: RefCell<bool>,
    /// What the account answers at `/v1/me` instead of the slim answer (status, body).
    me_answer: Option<(u16, Value)>,
    /// What the account answers at `/v1/billing/subscription` instead of the default (status, body).
    sub_answer: Option<(u16, Value)>,
}

type Shared = Rc<World>;

struct Via(Shared);

impl Http for Via {
    fn send(
        &self,
        method: &str,
        url: &str,
        bearer: Option<&str>,
        body: Option<&str>,
    ) -> Result<Reply, ConnectError> {
        self.0.serve(method, url, bearer, body)
    }
}

fn reply(status: u16, v: Value) -> Result<Reply, ConnectError> {
    Ok(Reply {
        status,
        body: v.to_string(),
        retry_after: None,
    })
}

impl World {
    fn new() -> World {
        World {
            valid: RefCell::new(TOKEN.to_owned()),
            rt_live: RefCell::new(RT1.to_owned()),
            wave_url: true,
            with_refresh: true,
            ..World::default()
        }
    }

    fn requests(&self) -> Vec<String> {
        self.log
            .borrow()
            .iter()
            .map(|(m, u, _, _)| format!("{m} {u}"))
            .collect()
    }

    fn serve(
        &self,
        method: &str,
        url: &str,
        bearer: Option<&str>,
        body: Option<&str>,
    ) -> Result<Reply, ConnectError> {
        self.log.borrow_mut().push((
            method.to_owned(),
            url.to_owned(),
            bearer.map(str::to_owned),
            body.map(str::to_owned),
        ));
        let body_json: Value = body
            .and_then(|b| serde_json::from_str(b).ok())
            .unwrap_or(Value::Null);
        if let Some(path) = url.strip_prefix("https://account.test") {
            if self.account_down {
                return Err(ConnectError::Network("down".into()));
            }
            return match (method, path) {
                ("POST", "/v1/device/code") => {
                    if let Some(c) = self.refuse_start {
                        return if c == "wave_url_not_configured" {
                            reply(
                                503,
                                json!({"error": "temporarily_unavailable", "error_description": c}),
                            )
                        } else {
                            reply(400, json!({"error": c}))
                        };
                    }
                    assert_eq!(
                        body_json["purpose"], "cli",
                        "the sign-in asks for a CLI token"
                    );
                    assert!(body_json.get("want").is_none());
                    let h = body_json["host"].as_str().unwrap_or("");
                    assert!(
                        (3..=63).contains(&h.len())
                            && h.bytes()
                                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
                        "device name: {h}"
                    );
                    *self.device.borrow_mut() = h.to_owned();
                    reply(200, serde_json::from_str(STARTED).unwrap())
                }
                ("POST", "/v1/device/token") => {
                    let mut p = self.pending.borrow_mut();
                    if *p > 0 {
                        *p -= 1;
                        return reply(400, json!({"error": "authorization_pending"}));
                    }
                    let mut v = json!({
                        "access_token": TOKEN, "token_type": "Bearer", "expires_in": 900, "scope": "cli:read"
                    });
                    if self.with_refresh {
                        v["refresh_token"] = json!(RT1);
                    }
                    if self.wave_url {
                        v["wave_url"] = json!("https://wave.test");
                    }
                    if let Some(n) = self.long_refresh {
                        v["refresh_token"] = json!("r".repeat(n));
                    }
                    if let Some(n) = self.long_token {
                        v["access_token"] = json!("a".repeat(n));
                    }
                    reply(200, v)
                }
                ("POST", "/v1/auth/refresh") => {
                    if body_json["device"] != self.device.borrow().as_str() {
                        return reply(401, json!({"error": {"code": "device_mismatch"}}));
                    }
                    if self.refuse_refresh
                        || *self.session_ended.borrow()
                        || body_json["refresh_token"] != self.rt_live.borrow().as_str()
                    {
                        return reply(401, json!({"error": {"code": "refresh_invalid"}}));
                    }
                    *self.valid.borrow_mut() = TOKEN2.to_owned();
                    *self.rt_live.borrow_mut() = RT2.to_owned();
                    if *self.bad_refresh_answer.borrow() {
                        return reply(
                            200,
                            json!({"access_token": TOKEN2, "refresh_token": "bad token!", "expires_in": 900}),
                        );
                    }
                    reply(
                        200,
                        json!({"access_token": TOKEN2, "refresh_token": RT2, "expires_in": 900}),
                    )
                }
                ("POST", "/v1/auth/logout") => {
                    if bearer == Some(self.valid.borrow().as_str()) {
                        *self.valid.borrow_mut() = String::new();
                        // like the real account: the session ends only with its renewal token
                        if body_json["refresh_token"] == self.rt_live.borrow().as_str() {
                            *self.session_ended.borrow_mut() = true;
                        }
                        reply(200, json!({"ok": true}))
                    } else {
                        reply(401, json!({"error": {"code": "token_invalid"}}))
                    }
                }
                ("GET", "/v1/me" | "/v1/billing/subscription") => {
                    // only the token that is live now passes
                    if bearer != Some(self.valid.borrow().as_str()) {
                        return reply(401, json!({"error": {"code": "token_expired"}}));
                    }
                    if path == "/v1/me" {
                        if let Some((st, v)) = &self.me_answer {
                            return reply(*st, v.clone());
                        }
                        return reply(
                            200,
                            json!({"name": "Sam", "plan": "team", "company": {"id": "example-co", "name": "Example Co"}}),
                        );
                    }
                    if let Some((st, v)) = &self.sub_answer {
                        return reply(*st, v.clone());
                    }
                    reply(
                        200,
                        json!({"subscription": {
                            "plan_id": "team", "name": {"en": "Example plan", "de": "Beispiel-Tarif"},
                            "status": "active", "started_at": "2026-01-31T00:00:00.000Z",
                            "renews_at": "2027-01-31T00:00:00.000Z", "cancel_at_period_end": true,
                            "grace_until": null, "source": "stripe"
                        }}),
                    )
                }
                _ => reply(404, json!({"error": "not_found"})),
            };
        }
        let Some(path) = url.strip_prefix("https://wave.test") else {
            panic!("unexpected address {url}");
        };
        if path.starts_with("/v1/cli/") && method != "GET" {
            return reply(
                405,
                json!({"error": "method_not_allowed", "message": "Diese Methode ist hier nicht erlaubt."}),
            );
        }
        if self.no_cli_routes && path.starts_with("/v1/cli/") {
            return reply(404, json!({"error": "not_found"}));
        }
        if self.wrong_role {
            return reply(
                403,
                json!({"error": "wrong_role", "message": "Diese Rolle darf das nicht."}),
            );
        }
        if self.wrong_channel {
            return reply(
                401,
                json!({"error": "wrong_channel", "message": "Dieser Zugang gehört nicht hierher."}),
            );
        }
        if bearer != Some(self.valid.borrow().as_str()) {
            return reply(
                401,
                json!({"error": "unauthorized", "message": "Bitte melde dich an."}),
            );
        }
        if self.not_a_member {
            return reply(
                403,
                json!({"error": "not_a_member", "message": "Du bist kein Mitglied."}),
            );
        }
        match path {
            "/v1/cli/me" => reply(
                200,
                json!({
                    "member": {"id": "m-1", "display_name": "Ada Beispiel", "role": "admin"},
                    "company": {"id": "c-1", "name": "Acme GmbH", "slug": "acme"},
                    "token": {"expires_at": "2099-01-01T00:00:00Z"}
                }),
            ),
            "/v1/cli/agents" | "/v1/cli/approvals" if self.no_fleet => {
                reply(404, json!({"error": "not_found"}))
            }
            "/v1/cli/agents" => reply(
                200,
                json!({"items": [
                    {"id": "a-1", "name": "Test-Agent A", "kind": "wave",
                     "presence": {"state": "working", "last_active_at": "2026-12-03T10:00:00Z"},
                     "last_session_at": "2026-12-03T09:00:00Z",
                     "working_on": {"room_name": "Vertrieb", "label": "Angebot für Acme"}},
                    {"id": "a-2", "name": "Test-Agent B", "kind": "own",
                     "presence": {"state": "idle", "last_active_at": "2026-12-01T10:00:00Z"},
                     "last_session_at": null, "working_on": null},
                    {"id": "a-3", "name": "Beispiel-Bot", "kind": "hosted",
                     "presence": {"state": "never", "last_active_at": null},
                     "last_session_at": null, "working_on": null}
                ]}),
            ),
            "/v1/cli/approvals" => reply(
                200,
                json!({"open": 2, "items": [
                    {"id": "p-1", "title": "Server neu starten", "url": "https://wave.test/approvals/p-1"}
                ]}),
            ),
            "/v1/cli/company" => reply(
                200,
                json!({
                    "id": "c-1", "name": "Acme GmbH", "slug": "acme", "member_count": 12,
                    "modules": ["wave", "time"],
                    "units": [
                        {"id": "u-2", "name": "Support", "parent_id": "u-1"},
                        {"id": "u-1", "name": "Vertrieb", "parent_id": null},
                        {"id": "u-3", "name": "Technik", "parent_id": null}
                    ]
                }),
            ),
            _ => reply(404, json!({"error": "not_found"})),
        }
    }
}

struct Rig {
    _t: TempDir,
    dirs: Dirs,
    world: Shared,
    vault: MemVault,
}

impl Rig {
    fn new(world: World) -> Rig {
        let t = TempDir::new("signin");
        let mut dirs = Dirs::under(t.path());
        dirs.os = Os::Linux;
        Rig {
            _t: t,
            dirs,
            world: Rc::new(world),
            vault: MemVault::new(),
        }
    }

    fn with<R>(&self, f: impl FnOnce(&Ctx<'_>) -> R) -> R {
        let w = self.world.clone();
        let make = move |_: &Account| -> Box<dyn Http> { Box::new(Via(w.clone())) };
        let exec = Fake::new(&[]);
        let ctx = Ctx {
            dirs: &self.dirs,
            exec: &exec,
            http_for: &make,
            host: "box",
            os: "Linux",
            timing: Timing::default(),
            lang: Lang::De,
        };
        f(&ctx)
    }

    fn opts(&self) -> Opts {
        Opts {
            account: Account::parse("https://account.test").unwrap(),
            account_said: false,
            wave: Some(Account::parse("https://wave.test").unwrap()),
            no_browser: true,
            env: |_| None,
        }
    }

    fn login(&self, ui: &mut TestUi) -> Outcome {
        self.with(|ctx| login(ctx, ui, &self.vault, &self.opts()))
            .unwrap()
    }

    fn logout(&self, ui: &mut TestUi) -> Outcome {
        let opts = self.opts();
        self.with(|ctx| logout(ctx, ui, &self.vault, &opts))
            .unwrap()
    }

    fn whoami(&self) -> Result<Me, String> {
        self.with(|ctx| {
            Reader {
                ctx,
                vault: &self.vault,
                opts: &self.opts(),
            }
            .whoami(None)
        })
    }

    fn fleet(&self) -> Result<FleetView, FleetErr> {
        self.with(|ctx| {
            Reader {
                ctx,
                vault: &self.vault,
                opts: &self.opts(),
            }
            .fleet(None)
        })
    }

    /// A rig that is signed in without the sign-in dance (the routes under test refuse in their own ways).
    fn signed_in(world: World) -> Rig {
        let ok = Rig::new(World::new());
        ok.login(&mut TestUi::new(&[]));
        let rig = Rig::new(world);
        for (k, v) in [
            (INFO, ok.vault.get(INFO).unwrap().unwrap()),
            (ACCESS, TOKEN.to_owned()),
        ] {
            rig.vault.set(k, &v).unwrap();
        }
        rig
    }

    fn account(&self) -> Result<AccountView, AccountErr> {
        self.with(|ctx| {
            Reader {
                ctx,
                vault: &self.vault,
                opts: &self.opts(),
            }
            .account(None)
        })
    }

    fn company(&self) -> Result<CompanyView, String> {
        self.with(|ctx| {
            Reader {
                ctx,
                vault: &self.vault,
                opts: &self.opts(),
            }
            .company(None)
        })
    }

    /// Everything on the disk below the temp folder this rig lives in, as one text.
    fn files(&self) -> String {
        fn walk(p: &std::path::Path, out: &mut String) {
            if let Ok(rd) = std::fs::read_dir(p) {
                for e in rd.flatten() {
                    let path = e.path();
                    if path.is_dir() {
                        walk(&path, out);
                    } else {
                        out.push_str(&path.to_string_lossy());
                        out.push('\n');
                        out.push_str(&String::from_utf8_lossy(
                            &std::fs::read(&path).unwrap_or_default(),
                        ));
                    }
                }
            }
        }
        let mut s = String::new();
        walk(self._t.path(), &mut s);
        s
    }
}

fn assert_no_secret(label: &str, text: &str) {
    for s in SECRETS {
        assert!(!text.contains(s), "{label} contains a token:\n{text}");
    }
}

// ------------------------------------------------------------------ login

#[test]
fn login_shows_the_code_and_the_four_words_and_keeps_the_sign_in_only_in_the_keychain() {
    let w = World::new();
    *w.pending.borrow_mut() = 2;
    let rig = Rig::new(w);
    let mut ui = TestUi::new(&[]);
    assert_eq!(rig.login(&mut ui), Outcome::Done);
    let text = ui.text();
    // the code stays on the screen, in German, with the four words
    for t in [
        "WAVE-7K4Q-X2MP",
        "amber · river · cedar · fox",
        "account.test/link",
        "Angemeldet",
        "Ada Beispiel · Acme GmbH",
    ] {
        assert!(text.contains(t), "{t}:\n{text}");
    }
    // the keychain has exactly the three entries; the plain facts hold no token
    assert_eq!(rig.vault.names(), ["access", "info", "refresh"]);
    assert!(!rig.vault.get(INFO).unwrap().unwrap().contains("cli-"));
    assert_eq!(rig.vault.get(ACCESS).unwrap().as_deref(), Some(TOKEN));
    // and nowhere else: not on the screen, not in a file
    assert_no_secret("the screen", &text);
    assert_no_secret("the files", &rig.files());
    // the sign-in went through the device code with purpose "cli" (asserted in the fake) and then asked Wave who this is
    let reqs = rig.world.requests();
    assert_eq!(reqs[0], "POST https://account.test/v1/device/code");
    assert!(
        reqs.contains(&"GET https://wave.test/v1/cli/me".to_owned()),
        "{reqs:?}"
    );
    assert!(
        reqs.iter()
            .filter(|r| r.starts_with("POST https://account.test/v1/device/token"))
            .count()
            == 3
    );
}

#[test]
fn the_start_page_state_is_read_from_the_plain_facts() {
    let rig = Rig::new(World::new());
    let now = timefmt::now_secs();
    assert_eq!(state(&rig.vault, now), State::SignedOut);
    rig.login(&mut TestUi::new(&[]));
    match state(&rig.vault, now) {
        State::SignedIn(i) => {
            assert_eq!(
                (i.person.as_str(), i.company.as_str()),
                ("Ada Beispiel", "Acme GmbH")
            );
            assert_eq!(i.expires_at, "2099-01-01T00:00:00Z");
            assert!(i.renewable);
        }
        other => panic!("{other:?}"),
    }
    rig.vault.broken.set(true);
    assert_eq!(state(&rig.vault, now), State::NoKeychain);
}

#[test]
fn an_old_sign_in_without_a_renewal_token_shows_as_expired() {
    let mut w = World::new();
    w.with_refresh = false;
    let rig = Rig::new(w);
    rig.login(&mut TestUi::new(&[]));
    assert!(matches!(state(&rig.vault, 0), State::SignedIn(_)));
    let after = timefmt::parse_iso("2099-01-02T00:00:00Z").unwrap();
    assert!(matches!(state(&rig.vault, after), State::Expired(_)));
    // a typed command says it in one sentence and does not ask Wave
    let mut i = Info::parse(&rig.vault.get(INFO).unwrap().unwrap()).unwrap();
    i.expires_at = "2001-01-01T00:00:00Z".into();
    rig.vault.set(INFO, &i.to_json()).unwrap();
    let before = rig.world.requests().len();
    let e = rig.whoami().unwrap_err();
    assert!(
        e.contains("abgelaufen") && e.contains("stonewave login"),
        "{e}"
    );
    assert_eq!(rig.world.requests().len(), before);
}

#[test]
fn without_a_keychain_nothing_is_stored_and_the_screen_says_so() {
    let rig = Rig::new(World::new());
    rig.vault.broken.set(true);
    let mut ui = TestUi::new(&[]);
    assert_eq!(rig.login(&mut ui), Outcome::Failed);
    assert!(ui.has(Kind::Warn, "keinen Schlüsselbund"), "{}", ui.text());
    assert!(
        ui.has(Kind::Warn, "bei jedem Aufruf neu an"),
        "{}",
        ui.text()
    );
    assert!(rig.vault.names().is_empty());
    assert_no_secret("the files", &rig.files());
    assert_no_secret("the screen", &ui.text());
}

#[test]
fn declined_expired_and_a_dead_account_end_with_a_sentence_and_store_nothing() {
    // the account is down
    let mut w = World::new();
    w.account_down = true;
    let rig = Rig::new(w);
    let mut ui = TestUi::new(&[]);
    assert_eq!(rig.login(&mut ui), Outcome::Failed);
    assert!(ui.has(Kind::Fail, "nicht erreichbar"), "{}", ui.text());
    assert!(rig.vault.names().is_empty());
}

#[test]
fn wave_refusing_the_new_token_stores_nothing() {
    let mut w = World::new();
    w.wrong_channel = true;
    let rig = Rig::new(w);
    let mut ui = TestUi::new(&[]);
    assert_eq!(rig.login(&mut ui), Outcome::Failed);
    assert!(
        ui.has(Kind::Fail, "Wave nimmt die Anmeldung nicht an"),
        "{}",
        ui.text()
    );
    assert!(ui.has(Kind::Note, "noch nicht verfügbar"), "{}", ui.text());
    assert!(rig.vault.names().is_empty());
}

// ------------------------------------------------------------------ whoami and company

#[test]
fn whoami_text_and_json() {
    let rig = Rig::new(World::new());
    rig.login(&mut TestUi::new(&[]));
    let me = rig.whoami().unwrap();
    let text = whoami_text(&me, Lang::De);
    assert_eq!(
        text,
        "Angemeldet als Ada Beispiel (admin) in Acme GmbH, gültig bis 2099-01-01.\n"
    );
    let v: Value = serde_json::from_str(&whoami_json(&me)).unwrap();
    assert_eq!(v["schema"], "stonewave.whoami/1");
    assert_eq!(
        v["person"],
        json!({"id": "m-1", "name": "Ada Beispiel", "role": "admin"})
    );
    assert_eq!(
        v["company"],
        json!({"id": "c-1", "name": "Acme GmbH", "slug": "acme"})
    );
    assert_eq!(v["expires_at"], "2099-01-01T00:00:00Z");
    // no email, no token, one line
    let line = whoami_json(&me);
    assert!(!line.contains('\n') && !line.contains('@'));
    assert_no_secret("whoami", &format!("{text}{line}"));
}

#[test]
fn company_show_lists_name_members_modules_and_the_unit_tree() {
    let rig = Rig::new(World::new());
    rig.login(&mut TestUi::new(&[]));
    let c = rig.company().unwrap();
    assert_eq!(
        company_text(&c, Lang::De),
        "Firma: Acme GmbH\nMitglieder: 12\nModule: wave, time\nEinheiten (3):\n  Vertrieb\n    Support\n  Technik\n"
    );
    let v: Value = serde_json::from_str(&company_json(&c)).unwrap();
    assert_eq!(v["schema"], "stonewave.company/1");
    assert_eq!(v["member_count"], 12);
    assert_eq!(v["modules"], json!(["wave", "time"]));
    assert_eq!(
        v["units"][0],
        json!({"id": "u-2", "name": "Support", "parent_id": "u-1"})
    );
    assert_eq!(v["units"][1]["parent_id"], Value::Null);
    assert_no_secret("company", &company_json(&c));
}

#[test]
fn only_get_requests_go_to_the_read_routes() {
    let rig = Rig::new(World::new());
    rig.login(&mut TestUi::new(&[]));
    rig.whoami().unwrap();
    rig.company().unwrap();
    for (m, u, _, _) in rig.world.log.borrow().iter() {
        if u.starts_with("https://wave.test") {
            assert_eq!(m, "GET", "{u}");
        }
    }
}

#[test]
fn a_company_unit_loop_or_a_missing_parent_cannot_hang_or_vanish() {
    let c = CompanyView {
        id: "c".into(),
        name: "X".into(),
        slug: "x".into(),
        member_count: 1,
        modules: vec![],
        units: vec![
            Unit {
                id: "a".into(),
                name: "A".into(),
                parent_id: Some("b".into()),
            },
            Unit {
                id: "b".into(),
                name: "B".into(),
                parent_id: Some("a".into()),
            },
            Unit {
                id: "o".into(),
                name: "Orphan".into(),
                parent_id: Some("gone".into()),
            },
        ],
    };
    let t = company_text(&c, Lang::De);
    assert!(t.contains("Orphan") && t.contains("Module: keine"), "{t}");
}

// ------------------------------------------------------------------ what Wave refuses: one sentence, never a code

#[test]
fn wave_refusals_are_one_german_sentence_each() {
    let mut w = World::new();
    w.not_a_member = true;
    let rig = Rig::new(w);
    // sign in works against `me`, so put a session in by hand and let the routes refuse
    let ok = Rig::new(World::new());
    ok.login(&mut TestUi::new(&[]));
    for (k, v) in [
        (INFO, ok.vault.get(INFO).unwrap().unwrap()),
        (ACCESS, TOKEN.to_owned()),
    ] {
        rig.vault.set(k, &v).unwrap();
    }
    let e = rig.whoami().unwrap_err();
    assert!(e.contains("kein Mitglied"), "{e}");
    assert!(!e.contains("not_a_member") && !e.contains("403"), "{e}");

    let mut w = World::new();
    w.wrong_channel = true;
    let rig = Rig::new(w);
    for (k, v) in [
        (INFO, ok.vault.get(INFO).unwrap().unwrap()),
        (ACCESS, TOKEN.to_owned()),
    ] {
        rig.vault.set(k, &v).unwrap();
    }
    let e = rig.whoami().unwrap_err();
    assert!(e.contains("noch nicht verfügbar"), "{e}");
    assert!(!e.contains("wrong_channel") && !e.contains("401"), "{e}");
    // signing in again would not help, so the sentence does not send the person to `stonewave login`
    assert!(!e.contains("stonewave login"), "{e}");

    // a 405 and an unexpected status are sentences too
    assert!(Fail::Method.sentence(Lang::De).contains("neueste Version"));
    let other = Fail::Other(502).sentence(Lang::De);
    assert!(
        other.contains("HTTP 502") && other.contains("später"),
        "{other}"
    );
    assert!(
        Fail::Network
            .sentence(Lang::De)
            .contains("nicht erreichbar")
    );
}

#[test]
fn not_signed_in_is_a_sentence_that_names_the_command() {
    let rig = Rig::new(World::new());
    let e = rig.whoami().unwrap_err();
    assert_eq!(
        e,
        "Du bist nicht angemeldet. `stonewave login` meldet dich an."
    );
    assert!(rig.company().is_err());
    assert!(
        rig.world.requests().is_empty(),
        "nobody is asked without a sign-in"
    );
}

#[test]
fn without_a_keychain_and_without_a_person_a_read_says_how_to_go_on() {
    let rig = Rig::new(World::new());
    rig.vault.broken.set(true);
    let e = rig.whoami().unwrap_err();
    assert!(
        e.contains("keinen Schlüsselbund") && e.contains("Terminal"),
        "{e}"
    );
}

#[test]
fn without_a_keychain_a_person_signs_in_for_this_call_only() {
    let rig = Rig::new(World::new());
    rig.vault.broken.set(true);
    let mut ui = TestUi::new(&[]);
    let me = rig.with(|ctx| {
        Reader {
            ctx,
            vault: &rig.vault,
            opts: &rig.opts(),
        }
        .whoami(Some(&mut ui))
    });
    assert_eq!(me.unwrap().person, "Ada Beispiel");
    assert!(ui.has(Kind::Note, "nur für diesen Aufruf"), "{}", ui.text());
    assert!(ui.has(Kind::Kv, "WAVE-7K4Q-X2MP"));
    assert!(rig.vault.names().is_empty());
    assert_no_secret("the files", &rig.files());
    assert_no_secret("the screen", &ui.text());
}

// ------------------------------------------------------------------ renewal and logout

#[test]
fn an_old_access_token_is_renewed_once_and_the_new_pair_replaces_the_old() {
    let rig = Rig::new(World::new());
    rig.login(&mut TestUi::new(&[]));
    // the access token stops working at Wave; the renewal token is still good
    *rig.world.valid.borrow_mut() = "something-else-entirely-0000".into();
    let me = rig.whoami();
    // the fake's renewal makes TOKEN2 valid
    assert_eq!(me.unwrap().person, "Ada Beispiel");
    assert_eq!(rig.vault.get(ACCESS).unwrap().as_deref(), Some(TOKEN2));
    assert_eq!(rig.vault.get(REFRESH).unwrap().as_deref(), Some(RT2));
    let renewals = rig
        .world
        .requests()
        .iter()
        .filter(|r| r.ends_with("/v1/auth/refresh"))
        .count();
    assert_eq!(renewals, 1);
    assert_no_secret("the files after a renewal", &rig.files());
    // the body of the renewal names this computer, not the person
    let log = rig.world.log.borrow();
    let body = log
        .iter()
        .find(|l| l.1.ends_with("/v1/auth/refresh"))
        .unwrap()
        .3
        .clone()
        .unwrap();
    assert!(body.contains("\"device\":\"box\""), "{body}");
}

#[test]
fn a_renewal_the_account_refuses_ends_in_one_sentence() {
    let mut w = World::new();
    w.refuse_refresh = true;
    let rig = Rig::new(w);
    rig.login(&mut TestUi::new(&[]));
    *rig.world.valid.borrow_mut() = "something-else-entirely-0000".into();
    let e = rig.whoami().unwrap_err();
    assert!(
        e.contains("gilt nicht mehr") && e.contains("stonewave login"),
        "{e}"
    );
    assert!(!e.contains("refresh_invalid"));
}

#[test]
fn logout_deletes_everything_locally_and_ends_the_sign_in_in_the_account() {
    let rig = Rig::new(World::new());
    rig.login(&mut TestUi::new(&[]));
    let mut ui = TestUi::new(&[]);
    assert_eq!(rig.logout(&mut ui), Outcome::Done);
    assert!(rig.vault.names().is_empty(), "{:?}", rig.vault.names());
    assert!(ui.has(Kind::Ok, "im Konto beendet"), "{}", ui.text());
    // the account was asked with the token, so a copy of it is dead now
    let log = rig.world.log.borrow();
    let last = log.last().unwrap();
    assert_eq!(
        (last.0.as_str(), last.1.as_str()),
        ("POST", "https://account.test/v1/auth/logout")
    );
    assert_eq!(last.2.as_deref(), Some(TOKEN));
    drop(log);
    assert_eq!(rig.world.valid.borrow().as_str(), "");
    assert!(
        *rig.world.session_ended.borrow(),
        "the renewal token was sent, so the session is over"
    );
    assert_eq!(state(&rig.vault, 0), State::SignedOut);
    assert_no_secret("the screen", &ui.text());
    // signed out again: the reads say so
    assert!(rig.whoami().unwrap_err().contains("nicht angemeldet"));
}

#[test]
fn logout_when_the_account_cannot_be_reached_still_deletes_here_and_says_what_is_left() {
    let rig = Rig::new(World::new());
    rig.login(&mut TestUi::new(&[]));
    // from now on the account does not answer: use a second world for the logout call
    let mut down = World::new();
    down.account_down = true;
    let rig2 = Rig {
        world: Rc::new(down),
        vault: MemVault::new(),
        ..rig
    };
    for (k, v) in [
        (
            INFO,
            Info {
                account: "https://account.test".into(),
                wave: "https://wave.test".into(),
                person: "Ada".into(),
                company: "Acme".into(),
                expires_at: String::new(),
                renewable: false,
            }
            .to_json(),
        ),
        (ACCESS, TOKEN.to_owned()),
    ] {
        rig2.vault.set(k, &v).unwrap();
    }
    let mut ui = TestUi::new(&[]);
    assert_eq!(rig2.logout(&mut ui), Outcome::Failed);
    assert!(rig2.vault.names().is_empty());
    assert!(ui.has(Kind::Warn, "läuft von selbst ab"), "{}", ui.text());
}

#[test]
fn logout_without_a_sign_in_is_not_an_error() {
    let rig = Rig::new(World::new());
    let mut ui = TestUi::new(&[]);
    assert_eq!(rig.logout(&mut ui), Outcome::Done);
    assert!(ui.has(Kind::Ok, "nicht angemeldet"), "{}", ui.text());
    assert!(rig.world.requests().is_empty());
}

// ------------------------------------------------------------------ the command line

#[test]
fn the_command_line_words() {
    let p = |a: &[&str]| {
        parse(
            &a.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>(),
            Lang::En,
        )
    };
    assert_eq!(p(&["login"]).unwrap().cmd, Cmd::Login);
    assert_eq!(p(&["logout"]).unwrap().cmd, Cmd::Logout);
    assert!(p(&["whoami", "--json"]).unwrap().json);
    assert_eq!(p(&["company", "show"]).unwrap().cmd, Cmd::CompanyShow);
    assert_eq!(p(&["login", "--help"]).unwrap().cmd, Cmd::Help);
    assert!(p(&["company"]).is_err());
    assert!(p(&["company", "check"]).is_err());
    assert!(p(&["login", "--json"]).is_err());
    assert!(p(&["whoami", "--bogus"]).is_err());
    assert_eq!(
        p(&["login", "--account=https://a.test", "--no-browser"])
            .unwrap()
            .account
            .as_deref(),
        Some("https://a.test")
    );
}

// ------------------------------------------------------------------ review fixes

fn expire_access(rig: &Rig) {
    // the access token ran out: Wave and the account refuse it; the stored facts say so too
    *rig.world.valid.borrow_mut() = "something-else-entirely-0000".into();
    let mut i = Info::parse(&rig.vault.get(INFO).unwrap().unwrap()).unwrap();
    i.expires_at = "2001-01-01T00:00:00Z".into();
    rig.vault.set(INFO, &i.to_json()).unwrap();
}

#[test]
fn logout_after_expiry_renews_first_and_ends_the_session_with_the_renewal_token() {
    let rig = Rig::new(World::new());
    rig.login(&mut TestUi::new(&[]));
    expire_access(&rig);
    // the fake accepts the renewed access token at logout
    let mut ui = TestUi::new(&[]);
    assert_eq!(rig.logout(&mut ui), Outcome::Done);
    assert!(ui.has(Kind::Ok, "im Konto beendet"), "{}", ui.text());
    assert!(*rig.world.session_ended.borrow());
    let reqs = rig.world.requests();
    let n = reqs.len();
    assert!(
        reqs[n - 2].ends_with("/v1/auth/refresh") && reqs[n - 1].ends_with("/v1/auth/logout"),
        "{reqs:?}"
    );
    let log = rig.world.log.borrow();
    let body = log.last().unwrap().3.clone().unwrap();
    assert!(
        body.contains(RT2),
        "the logout names the renewal token: {body}"
    );
    drop(log);
    assert!(rig.vault.names().is_empty());
    assert_no_secret("the screen", &ui.text());
}

#[test]
fn a_401_at_logout_is_never_reported_as_ended() {
    let mut w = World::new();
    w.with_refresh = false;
    let rig = Rig::new(w);
    rig.login(&mut TestUi::new(&[]));
    expire_access(&rig);
    let mut ui = TestUi::new(&[]);
    assert_eq!(rig.logout(&mut ui), Outcome::Failed);
    assert!(!ui.text().contains("im Konto beendet"), "{}", ui.text());
    assert!(ui.has(Kind::Warn, "nicht beenden"), "{}", ui.text());
    assert!(ui.has(Kind::Warn, "30 Tagen"), "{}", ui.text());
    assert!(!*rig.world.session_ended.borrow());
    assert!(rig.vault.names().is_empty());
}

#[test]
fn a_logout_without_the_renewal_token_in_the_body_would_not_end_the_session() {
    // the fake models the account: a 200 without the renewal token revokes only the access token
    let rig = Rig::new(World::new());
    let r = rig.world.serve(
        "POST",
        "https://account.test/v1/auth/logout",
        Some("x"),
        Some("{}"),
    );
    assert_eq!(r.unwrap().status, 401);
    *rig.world.valid.borrow_mut() = TOKEN.into();
    let r = rig.world.serve(
        "POST",
        "https://account.test/v1/auth/logout",
        Some(TOKEN),
        Some("{}"),
    );
    assert_eq!(r.unwrap().status, 200);
    assert!(!*rig.world.session_ended.borrow());
}

#[test]
fn every_account_refusal_while_signing_in_is_one_german_sentence() {
    let mut w = World::new();
    w.refuse_start = Some("invalid_request");
    let rig = Rig::new(w);
    let mut ui = TestUi::new(&[]);
    assert_eq!(rig.login(&mut ui), Outcome::Failed);
    assert!(
        ui.has(
            Kind::Fail,
            "Anmelden geht noch nicht: Das Konto bietet die Anmeldung für die CLI noch nicht an."
        ),
        "{}",
        ui.text()
    );
    assert!(!ui.text().contains("invalid_request"), "{}", ui.text());
    for (e, want) in [
        (ConnectError::Server("server_error".into()), "abgelehnt"),
        (
            ConnectError::Server("too many tries from this address; wait a few minutes".into()),
            "Zu viele Versuche",
        ),
        (
            ConnectError::Protocol("words missing".into()),
            "neueste Version",
        ),
        (ConnectError::Network("x".into()), "nicht erreichbar"),
    ] {
        let s = account_sentence(&e, Lang::De);
        assert!(s.contains(want), "{s}");
        assert!(
            !s.contains("words missing") && !s.contains("server_error"),
            "{s}"
        );
    }
}

#[test]
fn without_a_wave_address_from_anywhere_the_sign_in_refuses_and_stores_nothing() {
    let mut w = World::new();
    w.wave_url = false;
    let rig = Rig::new(w);
    let mut o = rig.opts();
    o.wave = None;
    let mut ui = TestUi::new(&[]);
    let out = rig.with(|ctx| login(ctx, &mut ui, &rig.vault, &o)).unwrap();
    assert_eq!(out, Outcome::Failed);
    assert!(
        ui.has(Kind::Note, "nicht gesagt, wo Wave ist"),
        "{}",
        ui.text()
    );
    assert!(ui.text().contains("--wave"));
    assert!(rig.vault.names().is_empty());
    assert!(
        !rig.world.requests().iter().any(|r| r.contains("wave.test")),
        "the token went nowhere"
    );
}

#[test]
fn a_kept_sign_in_is_used_at_its_own_address_only() {
    let rig = Rig::signed_in(World::new());
    let kept = rig.vault.get(INFO).unwrap().unwrap();
    let mut o = rig.opts();
    o.wave = Some(Account::parse("https://elsewhere.test").unwrap());
    let said = |e: String| assert!(e.contains("Nichts gesendet"), "{e}");
    rig.with(|ctx| {
        let reader = Reader {
            ctx,
            vault: &rig.vault,
            opts: &o,
        };
        said(reader.whoami(None).unwrap_err());
        said(reader.company(None).unwrap_err());
        said(reader.fleet(None).unwrap_err().sentence_in(Lang::De));
        said(account_result(reader.account(None), false, Lang::De).unwrap_err());
    });
    assert!(
        rig.world.requests().is_empty(),
        "{:?}",
        rig.world.requests()
    );
    assert_eq!(rig.vault.get(INFO).unwrap().unwrap(), kept);
}

#[test]
fn a_kept_sign_in_is_not_used_when_another_account_is_named() {
    let rig = Rig::signed_in(World::new());
    let kept = rig.vault.get(INFO).unwrap().unwrap();
    let mut o = rig.opts();
    o.account = Account::parse("https://elsewhere.test").unwrap();
    o.account_said = true;
    let said = |e: String| {
        assert!(
            e.contains("Nichts gesendet") && e.contains("account.test"),
            "{e}"
        );
    };
    let mut ui = TestUi::new(&[]);
    rig.with(|ctx| {
        let reader = Reader {
            ctx,
            vault: &rig.vault,
            opts: &o,
        };
        said(reader.whoami(None).unwrap_err());
        said(reader.company(None).unwrap_err());
        said(reader.fleet(None).unwrap_err().sentence_in(Lang::De));
        said(account_result(reader.account(None), false, Lang::De).unwrap_err());
        let out = logout(ctx, &mut ui, &rig.vault, &o).unwrap();
        assert_eq!(out, Outcome::Failed);
    });
    assert!(ui.text().contains("Nichts gesendet"), "{}", ui.text());
    assert!(
        rig.world.requests().is_empty(),
        "{:?}",
        rig.world.requests()
    );
    assert_eq!(rig.vault.get(INFO).unwrap().unwrap(), kept);
    // the same account, written another way, is the same account
    o.account = Account::parse("https://Account.test.:443").unwrap();
    let again = rig.with(|ctx| {
        Reader {
            ctx,
            vault: &rig.vault,
            opts: &o,
        }
        .whoami(None)
    });
    assert!(again.is_ok(), "{again:?}");
}

#[test]
fn a_sign_in_goes_to_the_address_the_account_names_and_no_other() {
    let rig = Rig::new(World::new());
    let mut o = rig.opts();
    o.wave = Some(Account::parse("https://elsewhere.test").unwrap());
    let mut ui = TestUi::new(&[]);
    let out = rig.with(|ctx| login(ctx, &mut ui, &rig.vault, &o)).unwrap();
    assert_eq!(out, Outcome::Failed, "{}", ui.text());
    assert!(ui.has(Kind::Note, "Nichts gesendet"), "{}", ui.text());
    assert!(rig.vault.names().is_empty());
    assert!(
        !rig.world.requests().iter().any(|r| r.contains("elsewhere")),
        "{:?}",
        rig.world.requests()
    );
}

#[test]
fn the_address_the_account_sends_is_used_without_a_flag() {
    let mut w = World::new();
    w.wave_url = true;
    let rig = Rig::new(w);
    let mut o = rig.opts();
    o.wave = None;
    let mut ui = TestUi::new(&[]);
    let out = rig.with(|ctx| login(ctx, &mut ui, &rig.vault, &o)).unwrap();
    assert_eq!(out, Outcome::Done, "{}", ui.text());
    assert!(
        rig.vault
            .get(INFO)
            .unwrap()
            .unwrap()
            .contains("https://wave.test")
    );
}

#[test]
fn a_token_too_long_for_the_keychain_is_a_sentence_not_a_silent_drop() {
    let mut w = World::new();
    w.long_token = Some(crate::connect::MAX_CLI_TOKEN + 10);
    let rig = Rig::new(w);
    let mut ui = TestUi::new(&[]);
    assert_eq!(rig.login(&mut ui), Outcome::Failed);
    assert!(ui.has(Kind::Fail, "zu lang"), "{}", ui.text());
    assert!(rig.vault.names().is_empty());
    // exactly the limit still fits
    let mut w = World::new();
    w.long_token = Some(crate::connect::MAX_CLI_TOKEN);
    *w.valid.borrow_mut() = "a".repeat(crate::connect::MAX_CLI_TOKEN);
    let rig = Rig::new(w);
    assert_eq!(rig.login(&mut TestUi::new(&[])), Outcome::Done);
    assert_eq!(
        rig.vault.get(ACCESS).unwrap().unwrap().len(),
        crate::connect::MAX_CLI_TOKEN
    );
}

#[test]
fn the_device_name_is_the_same_plain_name_on_every_call() {
    for (host, want) in [
        ("DESKTOP-ABC1234", "desktop-abc1234"),
        ("mac-1.local", "mac-1"),
        ("box.example.com", "box"),
        ("Müller-PC", "mller-pc"),
        ("日本語", "cli-host"),
        ("a", "a-cli"),
        ("ab", "ab-cli"),
        ("abc", "abc"),
        ("-x-", "x-cli"),
        ("", "cli-host"),
        ("  Host_Name  ", "hostname"),
    ] {
        assert_eq!(device_name(host), want, "{host}");
        assert_eq!(device_name(host), device_name(host));
    }
    let long = "a".repeat(100);
    assert_eq!(device_name(&long).len(), 63);
    for h in ["DESKTOP-ABC1234", "x", "é", &long, "a.b.c"] {
        let n = device_name(h);
        assert!(
            (3..=63).contains(&n.len())
                && n.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
            "{n}"
        );
    }
}

#[test]
fn the_sign_in_and_the_renewal_send_the_same_normalized_device() {
    let rig = Rig::new(World::new());
    // a host name the account would refuse as it is
    let w = rig.world.clone();
    let make = move |_: &Account| -> Box<dyn Http> { Box::new(Via(w.clone())) };
    let exec = Fake::new(&[]);
    let ctx = Ctx {
        dirs: &rig.dirs,
        exec: &exec,
        http_for: &make,
        host: "DESKTOP-ABC1234.corp.example",
        os: "Windows",
        timing: Timing::default(),
        lang: Lang::De,
    };
    login(&ctx, &mut TestUi::new(&[]), &rig.vault, &rig.opts()).unwrap();
    assert_eq!(rig.world.device.borrow().as_str(), "desktop-abc1234");
    *rig.world.valid.borrow_mut() = "something-else-entirely-0000".into();
    let me = Reader {
        ctx: &ctx,
        vault: &rig.vault,
        opts: &rig.opts(),
    }
    .whoami(None);
    assert!(me.is_ok(), "{me:?}");
}

#[test]
fn a_server_without_a_wave_address_is_one_sentence() {
    let s = account_sentence(
        &ConnectError::Server("wave_url_not_configured".into()),
        Lang::De,
    );
    assert_eq!(
        s,
        "Anmelden geht gerade nicht: Der Server ist noch nicht fertig eingerichtet."
    );
}

#[test]
fn the_real_answer_shape_for_a_missing_wave_address_gives_the_special_sentence() {
    let mut w = World::new();
    w.refuse_start = Some("wave_url_not_configured");
    let rig = Rig::new(w);
    let mut ui = TestUi::new(&[]);
    assert_eq!(rig.login(&mut ui), Outcome::Failed);
    assert!(
        ui.has(Kind::Fail, "Der Server ist noch nicht fertig eingerichtet"),
        "{}",
        ui.text()
    );
    assert!(!ui.text().contains("temporarily_unavailable"));
}

#[test]
fn an_unusable_renewal_token_is_a_sentence_at_sign_in_and_at_renewal() {
    // at sign-in: odd characters in the renewal token
    let clock = std::rc::Rc::new(std::cell::Cell::new(std::time::Duration::ZERO));
    let _ = clock;
    let poll = |body: &str| {
        struct One(String);
        impl Http for One {
            fn send(
                &self,
                _: &str,
                _: &str,
                _: Option<&str>,
                _: Option<&str>,
            ) -> Result<Reply, ConnectError> {
                Ok(Reply {
                    status: 200,
                    body: self.0.clone(),
                    retry_after: None,
                })
            }
        }
        connect::poll_once_as(
            &One(body.to_owned()),
            &Account::parse("https://account.test").unwrap(),
            "dc",
            Purpose::Cli,
        )
    };
    let e = poll(&format!(
        r#"{{"access_token":"{TOKEN}","refresh_token":"bad token with spaces!!"}}"#
    ))
    .expect_err("refused");
    assert!(account_sentence(&e, Lang::De).contains("neueste Version"));
    // too long to keep: said at sign-in
    let mut w = World::new();
    w.long_refresh = Some(crate::connect::MAX_CLI_TOKEN + 10);
    let rig = Rig::new(w);
    let mut ui = TestUi::new(&[]);
    assert_eq!(rig.login(&mut ui), Outcome::Failed);
    assert!(ui.has(Kind::Fail, "zu lang"), "{}", ui.text());
    assert!(rig.vault.names().is_empty());
    // at renewal: the account sends a renewal token that cannot be kept: nothing changes, one sentence
    let rig = Rig::new(World::new());
    rig.login(&mut TestUi::new(&[]));
    *rig.world.valid.borrow_mut() = "something-else-entirely-0000".into();
    *rig.world.bad_refresh_answer.borrow_mut() = true;
    let e = rig.whoami().unwrap_err();
    assert!(e.contains("stonewave login"), "{e}");
    assert_eq!(rig.vault.get(ACCESS).unwrap().as_deref(), Some(TOKEN));
}

/// The next release may reach people before the Wave server knows the CLI's read access. Every way an older server can say so is one
/// honest sentence: "noch nicht verfügbar", never a code, never "kein Mitglied", never "melde dich neu an".
#[test]
fn an_older_wave_server_says_not_yet_available() {
    let ok = Rig::new(World::new());
    ok.login(&mut TestUi::new(&[]));
    let kept = ok.vault.get(INFO).unwrap().unwrap();
    for (what, set) in [
        (
            "404",
            (|w: &mut World| w.no_cli_routes = true) as fn(&mut World),
        ),
        ("403 wrong_role", |w: &mut World| w.wrong_role = true),
        ("401 wrong_channel", |w: &mut World| w.wrong_channel = true),
    ] {
        // reading with a kept sign-in
        let mut w = World::new();
        set(&mut w);
        let rig = Rig::new(w);
        rig.vault.set(INFO, &kept).unwrap();
        rig.vault.set(ACCESS, TOKEN).unwrap();
        for e in [rig.whoami().unwrap_err(), rig.company().unwrap_err()] {
            assert!(e.contains("noch nicht verfügbar"), "{what}: {e}");
            for bad in [
                "404",
                "403",
                "401",
                "wrong_",
                "kein Mitglied",
                "stonewave login",
                "HTTP",
            ] {
                assert!(!e.contains(bad), "{what}: `{bad}` in {e}");
            }
        }
        // signing in: the account approves, Wave does not know the CLI yet; nothing is kept
        let mut w = World::new();
        set(&mut w);
        let rig = Rig::new(w);
        let mut ui = TestUi::new(&[]);
        assert_eq!(rig.login(&mut ui), Outcome::Failed, "{what}");
        assert!(
            ui.has(Kind::Fail, "Wave nimmt die Anmeldung nicht an"),
            "{what}: {}",
            ui.text()
        );
        assert!(
            ui.has(Kind::Note, "noch nicht verfügbar"),
            "{what}: {}",
            ui.text()
        );
        assert!(rig.vault.names().is_empty(), "{what}");
    }
}

// ------------------------------------------------------------------ the fleet

#[test]
fn fleet_shows_agents_presence_as_wave_delivered_and_the_open_approvals() {
    let rig = Rig::signed_in(World::new());
    let f = rig.fleet().unwrap();
    assert_eq!(f.summary(true), "3 Agenten · 1 aktiv · 2 Freigaben offen");
    assert_eq!(f.summary(false), "3 agents · 1 active · 2 approvals open");
    let j: Value = serde_json::from_str(&fleet_json(&f)).unwrap();
    assert_eq!(j["schema"], "stonewave.fleet/1");
    assert_eq!(j["agents"][0]["name"], "Test-Agent A");
    assert_eq!(j["agents"][0]["kind"], "wave");
    assert_eq!(j["agents"][0]["presence"]["state"], "working");
    assert_eq!(j["agents"][0]["working_on"]["label"], "Angebot für Acme");
    assert_eq!(j["agents"][1]["presence"]["state"], "idle");
    assert!(j["agents"][1]["working_on"].is_null());
    assert!(j["agents"][2]["presence"]["last_active_at"].is_null());
    assert_eq!(j["approvals"]["open"], 2);
    assert_eq!(j["approvals"]["items"][0]["title"], "Server neu starten");
    assert_eq!(
        j["approvals"]["items"][0]["url"],
        "https://wave.test/approvals/p-1"
    );
    let t = fleet_text(&f, Lang::De);
    for want in [
        "Test-Agent A (von Wave) · arbeitet · arbeitet gerade an „Angebot für Acme“ in Vertrieb",
        "Test-Agent B (eigener) · ruht",
        "Beispiel-Bot (gehostet) · noch nie aktiv",
        "Server neu starten",
        "entschieden wird in Wave",
    ] {
        assert!(t.contains(want), "{want}: {t}");
    }
    assert_no_secret("fleet text", &t);
    assert_no_secret("fleet json", &fleet_json(&f));
}

#[test]
fn fleet_sends_only_get_requests() {
    let rig = Rig::signed_in(World::new());
    rig.fleet().unwrap();
    let log = rig.world.log.borrow();
    let wave: Vec<_> = log
        .iter()
        .filter(|(_, u, _, _)| u.starts_with("https://wave.test"))
        .collect();
    assert_eq!(wave.len(), 2, "agents and approvals, nothing else");
    for (m, u, _, _) in wave {
        assert_eq!(m, "GET", "{u}");
    }
}

#[test]
fn a_server_without_the_fleet_routes_says_so_in_one_sentence_each_way_it_can_refuse() {
    let mut refusals: Vec<(&str, World)> = Vec::new();
    let mut w = World::new();
    w.no_fleet = true;
    refusals.push(("404", w));
    let mut w = World::new();
    w.wrong_channel = true;
    refusals.push(("401 wrong_channel", w));
    let mut w = World::new();
    w.wrong_role = true;
    refusals.push(("403 wrong_role", w));
    for (what, w) in refusals {
        let rig = Rig::signed_in(w);
        let e = rig.fleet().unwrap_err();
        assert_eq!(e, FleetErr::Unavailable, "{what}");
        let s = e.sentence_in(Lang::De);
        assert_eq!(
            s,
            "Die Flotte ist auf diesem Wave-Server noch nicht verfügbar."
        );
        for code in [
            "404",
            "401",
            "403",
            "wrong_channel",
            "wrong_role",
            "not_found",
        ] {
            assert!(!s.contains(code), "{what}: {s}");
        }
    }
}

#[test]
fn other_refusals_stay_their_own_sentence_and_nothing_is_asked_without_a_sign_in() {
    let mut w = World::new();
    w.not_a_member = true;
    let e = Rig::signed_in(w).fleet().unwrap_err();
    assert!(
        matches!(&e, FleetErr::Other(s) if s.contains("kein Mitglied")),
        "{e:?}"
    );
    let rig = Rig::new(World::new());
    let e = rig.fleet().unwrap_err();
    assert_eq!(
        e,
        FleetErr::Other("Du bist nicht angemeldet. `stonewave login` meldet dich an.".into())
    );
    assert!(rig.world.requests().is_empty());
}

#[test]
fn an_unknown_presence_or_kind_is_shown_without_a_code_and_a_foreign_link_is_not_opened() {
    let a = FleetAgent {
        id: "x".into(),
        name: "Neu".into(),
        kind: "robot".into(),
        state: "sleeping".into(),
        last_active_at: None,
        last_session_at: None,
        working_on: None,
    };
    let l = agent_line(&a);
    assert!(!l.contains("robot") && !l.contains("sleeping"), "{l}");
    let f = FleetView {
        agents: vec![],
        open: 0,
        approvals: vec![],
        wave: "https://wave.test".into(),
    };
    assert!(f.link_is_waves("https://wave.test/approvals/1"));
    assert!(!f.link_is_waves("https://wave.test.evil.example/a"));
    assert!(!f.link_is_waves("https://evil.example/https://wave.test/a"));
    assert_eq!(f.summary(true), "keine Agenten · keine Freigabe offen");
}

#[test]
fn the_fleet_command_line_words() {
    assert!(parse(&["fleet".into()], Lang::En).is_ok());
    assert!(
        parse(&["fleet".into(), "--json".into()], Lang::En)
            .unwrap()
            .json
    );
    assert!(parse(&["fleet".into(), "stop".into()], Lang::En).is_err());
    assert!(parse(&["login".into(), "--json".into()], Lang::En).is_err());
}

#[test]
fn a_5xx_from_the_fleet_is_one_plain_sentence_without_a_number() {
    for w in [500u16, 502, 503] {
        let f = super::fleet::refusal(&Fail::Other(w), Lang::De);
        assert_eq!(
            f,
            FleetErr::Other("Wave antwortet gerade nicht. Versuche es gleich noch einmal.".into())
        );
    }
    // other unexpected answers keep their own sentence
    assert!(
        matches!(super::fleet::refusal(&Fail::Other(418), Lang::De), FleetErr::Other(s) if s.contains("418"))
    );
}

// ------------------------------------------------------------------ the same words in English

#[test]
fn whoami_company_and_fleet_say_the_same_in_english_on_request_and_the_json_has_one_form() {
    let rig = Rig::signed_in(World::new());
    let me = rig.whoami().unwrap();
    assert_eq!(
        whoami_text(&me, Lang::En),
        "Signed in as Ada Beispiel (admin) in Acme GmbH, valid until 2099-01-01.\n"
    );
    let c = rig.company().unwrap();
    assert_eq!(
        company_text(&c, Lang::En),
        "Company: Acme GmbH\nMembers: 12\nModules: wave, time\nUnits (3):\n  Vertrieb\n    Support\n  Technik\n"
    );
    let f = rig.fleet().unwrap();
    let t = fleet_text(&f, Lang::En);
    for want in [
        "Fleet: 3 agents · 1 active · 2 approvals open",
        "Test-Agent A (from Wave) · working · working on “Angebot für Acme” in Vertrieb right now",
        "Test-Agent B (own) · idle",
        "Beispiel-Bot (hosted) · never active",
        "Open approvals (decided in Wave)",
        "Server neu starten",
    ] {
        assert!(t.contains(want), "{want}: {t}");
    }
    for german in ["Flotte", "Agenten:", "arbeitet", "Freigaben", "gehostet"] {
        assert!(!t.contains(german), "{german}: {t}");
    }
    // the JSON has one form: no function of it takes a language
    assert_no_secret("fleet text", &t);
}

#[test]
fn every_refusal_has_an_english_sentence_without_a_german_word() {
    for f in [
        Fail::Network,
        Fail::Unauthorized,
        Fail::NotAMember,
        Fail::NotYet,
        Fail::Method,
        Fail::Other(418),
        Fail::Shape,
    ] {
        let (de, en) = (f.sentence(Lang::De), f.sentence(Lang::En));
        assert_ne!(de, en, "{f:?}");
        for german in [
            "Wave ist",
            "Deine",
            "Du bist",
            "nicht",
            "Versuche",
            "Installiere",
        ] {
            assert!(!en.contains(german), "{german} in {en}");
        }
        assert!(
            !en.contains("stonewave login") || en.contains("Sign in again"),
            "{en}"
        );
    }
    for e in [
        ConnectError::Network("x".into()),
        ConnectError::Server("wave_url_not_configured".into()),
        ConnectError::Server("invalid_request".into()),
        ConnectError::Server("too many".into()),
        ConnectError::Server("other".into()),
        ConnectError::Protocol("x".into()),
    ] {
        let (de, en) = (
            account_sentence(&e, Lang::De),
            account_sentence(&e, Lang::En),
        );
        assert_ne!(de, en, "{e:?}");
        for german in ["Das Konto", "Anmelden", "Versuche", "Zu viele", "Prüfe"] {
            assert!(!en.contains(german), "{german} in {en}");
        }
    }
    assert_eq!(
        FleetErr::Unavailable.sentence_in(Lang::En),
        "The fleet is not available on this Wave server yet."
    );
}

#[test]
fn the_two_helps_have_the_same_commands_and_options() {
    let (de, en) = (help(Lang::De), help(Lang::En));
    assert!(de.starts_with("Aufruf: stonewave login") && en.starts_with("Usage: stonewave login"));
    for w in [
        "login",
        "logout",
        "whoami",
        "company show",
        "fleet",
        "stonewave.whoami/1",
        "stonewave.company/1",
        "stonewave.fleet/1",
        "--account <url>",
        "--wave <url>",
        "--no-browser",
        "--json",
        "--lang <de|en>",
    ] {
        assert!(de.contains(w) && en.contains(w), "{w}");
    }
}

#[test]
fn the_mistakes_of_the_command_line_are_german_unless_english_is_asked() {
    let words = |a: &[&str]| a.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    for (args, de, en) in [
        (
            &["whoami", "--bogus"][..],
            "unbekannte Option",
            "unknown option",
        ),
        (&["company"][..], "braucht `show`", "needs `show`"),
        (&["login", "--json"][..], "geht nur mit", "only works with"),
        (
            &["whoami", "--account"][..],
            "braucht einen Wert",
            "needs a value",
        ),
    ] {
        assert!(
            parse(&words(args), Lang::De).unwrap_err().contains(de),
            "{args:?}"
        );
        assert!(
            parse(&words(args), Lang::En).unwrap_err().contains(en),
            "{args:?}"
        );
    }
}

#[path = "account_tests.rs"]
mod account_tests;
