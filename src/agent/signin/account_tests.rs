//! `stonewave account`: the two reads of the account against the fake of `tests.rs` (and once against a real local HTTP server), the text and the
//! JSON, every refusal in both languages, and the renewal. Nothing here reaches a real network.

use super::*;

#[test]
fn account_shows_the_person_company_plan_and_the_end_in_both_languages() {
    let rig = Rig::signed_in(World::new());
    let a = rig.account().unwrap();
    assert_eq!(
        account_text(&a, Lang::De),
        "Person: Sam\nFirma: Example Co\nPlan: Beispiel-Tarif\nGültig bis: 2027-01-31\nIm Browser öffnen: https://account.test/portal\n"
    );
    assert_eq!(
        account_text(&a, Lang::En),
        "Person: Sam\nCompany: Example Co\nPlan: Example plan\nValid until: 2027-01-31\nOpen in the browser: https://account.test/portal\n"
    );
    let line = account_json(&a);
    assert!(!line.contains('\n'));
    let v: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(v["schema"], "stonewave.account/1");
    assert_eq!(v["person"], json!({"name": "Sam"}));
    assert_eq!(
        v["company"],
        json!({"id": "example-co", "name": "Example Co"})
    );
    assert_eq!(v["plan"], "team");
    assert_eq!(v["portal_url"], "https://account.test/portal");
    assert_eq!(
        v["subscription"],
        json!({
            "plan_id": "team", "name": {"de": "Beispiel-Tarif", "en": "Example plan"},
            "status": "active", "started_at": "2026-01-31T00:00:00.000Z",
            "renews_at": "2027-01-31T00:00:00.000Z", "cancel_at_period_end": true,
            "valid_until": "2027-01-31T00:00:00.000Z", "grace_until": null
        })
    );
    // the JSON does not depend on the language, and nothing secret is in either
    assert_eq!(
        account_result(Ok(a.clone()), true, Lang::De),
        account_result(Ok(a.clone()), true, Lang::En)
    );
    assert_no_secret("account", &format!("{}{line}", account_text(&a, Lang::De)));
    assert!(!line.contains('@'), "no email: {line}");
}

#[test]
fn account_asks_only_get_requests_of_the_account_with_the_kept_token_and_never_wave() {
    let rig = Rig::signed_in(World::new());
    rig.account().unwrap();
    assert_eq!(
        rig.world.requests(),
        [
            "GET https://account.test/v1/me",
            "GET https://account.test/v1/billing/subscription"
        ]
    );
    for (_, _, bearer, body) in rig.world.log.borrow().iter() {
        assert_eq!(bearer.as_deref(), Some(TOKEN));
        assert!(body.is_none());
    }
}

#[test]
fn a_renewing_plan_has_a_renewal_date_and_no_end_and_a_hand_granted_one_has_an_end() {
    let renewing = json!({"subscription": {
        "plan_id": "team", "name": {"en": "Example plan", "de": "Beispiel-Tarif"}, "status": "active",
        "started_at": "2026-01-31T00:00:00Z", "renews_at": "2027-02-28T00:00:00Z", "cancel_at_period_end": false,
        "grace_until": null, "source": "stripe"
    }});
    let mut w = World::new();
    w.sub_answer = Some((200, renewing.clone()));
    let a = Rig::signed_in(w).account().unwrap();
    let t = account_text(&a, Lang::De);
    assert!(
        t.contains("Verlängert am: 2027-02-28") && !t.contains("Gültig bis"),
        "{t}"
    );
    let v: Value = serde_json::from_str(&account_json(&a)).unwrap();
    assert_eq!(v["subscription"]["valid_until"], Value::Null);
    assert_eq!(v["subscription"]["renews_at"], "2027-02-28T00:00:00Z");
    // given by hand: the date is an end
    let mut by_hand = renewing;
    by_hand["subscription"]["source"] = json!("admin");
    let mut w = World::new();
    w.sub_answer = Some((200, by_hand));
    let t = account_text(&Rig::signed_in(w).account().unwrap(), Lang::En);
    assert!(t.contains("Valid until: 2027-02-28"), "{t}");
}

#[test]
fn a_failed_payment_says_so_and_valid_until_is_the_end_of_the_grace_time() {
    let mut w = World::new();
    w.sub_answer = Some((
        200,
        json!({"subscription": {
            "plan_id": "team", "name": {"en": "Example plan", "de": "Beispiel-Tarif"}, "status": "past_due",
            "started_at": "2026-01-31T00:00:00Z", "renews_at": "2027-02-28T00:00:00Z", "cancel_at_period_end": false,
            "grace_until": "2026-12-10T00:00:00Z", "source": "stripe"
        }}),
    ));
    let a = Rig::signed_in(w).account().unwrap();
    let t = account_text(&a, Lang::En);
    assert!(
        t.contains("Valid until: 2026-12-10") && t.contains("last payment is open"),
        "{t}"
    );
}

#[test]
fn no_subscription_is_said_calmly_and_the_plan_of_the_person_stays() {
    let mut w = World::new();
    w.sub_answer = Some((200, json!({"subscription": null})));
    let a = Rig::signed_in(w).account().unwrap();
    assert_eq!(
        account_text(&a, Lang::De),
        "Person: Sam\nFirma: Example Co\nPlan: team\nAbo: kein aktives Abo\nIm Browser öffnen: https://account.test/portal\n"
    );
    let v: Value = serde_json::from_str(&account_json(&a)).unwrap();
    assert_eq!(v["subscription"], Value::Null);
    assert_eq!(v["plan"], "team");
}

#[test]
fn text_from_the_account_is_tamed_before_it_is_shown() {
    let mut w = World::new();
    w.me_answer = Some((
        200,
        json!({"name": "Sam\u{1b}[31m\u{202e}", "plan": "team", "company": {"id": "x", "name": "Example\nCo"}}),
    ));
    let a = Rig::signed_in(w).account().unwrap();
    for t in [account_text(&a, Lang::De), account_json(&a)] {
        assert!(!t.contains('\u{1b}') && !t.contains('\u{202e}'), "{t:?}");
    }
    assert_eq!(a.name, "Sam?[31m?");
    assert_eq!(a.company, "Example?Co");
}

type Case = (
    &'static str,
    Result<AccountView, AccountErr>,
    AccountErr,
    &'static str,
    &'static str,
);

fn refused(me: Option<(u16, Value)>, sub: Option<(u16, Value)>) -> Result<AccountView, AccountErr> {
    let mut w = World::new();
    w.me_answer = me;
    w.sub_answer = sub;
    Rig::signed_in(w).account()
}

#[test]
fn every_refusal_of_the_account_is_one_calm_sentence_in_both_languages() {
    let update = ("Aktualisiere die CLI", "Update the CLI");
    let sub_with_date = json!({"subscription": {
        "plan_id": "t", "name": {"en": "T", "de": "T"}, "status": "active", "renews_at": 5
    }});
    let cases: Vec<Case> = vec![
        (
            "not_member",
            refused(Some((403, json!({"error": {"code": "not_member"}}))), None),
            AccountErr::NotMember,
            "nicht mehr zu dieser Firma",
            "no longer in this company",
        ),
        (
            "wrong_role",
            refused(Some((403, json!({"error": {"code": "wrong_role"}}))), None),
            AccountErr::WrongRole,
            "neu an",
            "sign in again",
        ),
        (
            "wrong_role at the subscription",
            refused(None, Some((403, json!({"error": {"code": "wrong_role"}})))),
            AccountErr::WrongRole,
            "neu an",
            "sign in again",
        ),
        (
            "unknown shape",
            refused(Some((200, json!({"name": 7}))), None),
            AccountErr::Shape,
            update.0,
            update.1,
        ),
        (
            "company missing",
            refused(Some((200, json!({"name": "Sam", "plan": "team"}))), None),
            AccountErr::Shape,
            update.0,
            update.1,
        ),
        (
            "subscription key missing",
            refused(None, Some((200, json!({"plan": "x"})))),
            AccountErr::Shape,
            update.0,
            update.1,
        ),
        (
            "subscription of a new kind",
            refused(None, Some((200, json!({"subscription": "yes"})))),
            AccountErr::Shape,
            update.0,
            update.1,
        ),
        (
            "a date that is a number",
            refused(None, Some((200, sub_with_date))),
            AccountErr::Shape,
            update.0,
            update.1,
        ),
        (
            "not an object",
            refused(Some((200, json!(["x"]))), None),
            AccountErr::Shape,
            update.0,
            update.1,
        ),
        (
            "503",
            refused(Some((503, json!({"error": "down"}))), None),
            AccountErr::Other(503),
            "unerwartet geantwortet",
            "answered unexpectedly",
        ),
    ];
    for (what, got, want, de, en) in cases {
        assert_eq!(got.clone().unwrap_err(), want, "{what}");
        for (lang, part) in [(Lang::De, de), (Lang::En, en)] {
            let sentence = account_result(got.clone(), false, lang).unwrap_err();
            assert!(
                sentence.to_lowercase().contains(&part.to_lowercase()),
                "{what}: {sentence}"
            );
            // the same refusal is the same sentence with --json (stderr; nothing on stdout)
            assert_eq!(
                account_result(got.clone(), true, lang).unwrap_err(),
                sentence
            );
            for bad in ["not_member", "wrong_role", "{", "panicked", "rror"] {
                assert!(!sentence.contains(bad), "{what}: `{bad}` in {sentence}");
            }
        }
        let e = account_result(got.clone(), false, Lang::En).unwrap_err();
        for german in ["Konto", "nicht", "Anmeldung", "Firma", "versuche"] {
            assert!(!e.contains(german), "{what}: {e}");
        }
    }
}

#[test]
fn a_401_renews_once_and_the_answer_is_read_with_the_new_token() {
    // a kept sign-in without a renewal token: the end is the sentence to sign in again
    let rig = Rig::signed_in(World::new());
    *rig.world.valid.borrow_mut() = TOKEN2.to_owned();
    assert_eq!(rig.account().unwrap_err(), AccountErr::Unauthorized);
    let e = AccountErr::Unauthorized.sentence(Lang::De);
    assert!(e.contains("stonewave login"), "{e}");
    // with a renewal token the page works on the second try, after exactly one renewal
    let ok = Rig::new(World::new());
    ok.login(&mut TestUi::new(&[]));
    expire_access(&ok);
    let a = ok.account().unwrap();
    assert_eq!(a.name, "Sam");
    let renewals = ok
        .world
        .requests()
        .iter()
        .filter(|r| r.ends_with("/v1/auth/refresh"))
        .count();
    assert_eq!(renewals, 1, "{:?}", ok.world.requests());
    assert!(
        ok.world
            .log
            .borrow()
            .iter()
            .any(|(_, u, b, _)| u.ends_with("/v1/me") && b.as_deref() == Some(TOKEN2))
    );
}

#[test]
fn a_renewal_the_account_refuses_ends_in_the_sign_in_sentence() {
    let mut w = World::new();
    w.refuse_refresh = true;
    let rig = Rig::new(w);
    rig.login(&mut TestUi::new(&[]));
    expire_access(&rig);
    assert_eq!(rig.account().unwrap_err(), AccountErr::Unauthorized);
}

#[test]
fn an_account_that_does_not_answer_is_the_network_sentence() {
    let ok = Rig::new(World::new());
    ok.login(&mut TestUi::new(&[]));
    let kept = ok.vault.get(INFO).unwrap().unwrap();
    let mut w = World::new();
    w.account_down = true;
    let rig = Rig::new(w);
    rig.vault.set(INFO, &kept).unwrap();
    rig.vault.set(ACCESS, TOKEN).unwrap();
    let e = rig.account().unwrap_err();
    assert_eq!(e, AccountErr::Network);
    assert!(e.sentence(Lang::De).contains("nicht erreichbar"));
    assert!(e.sentence(Lang::En).contains("cannot be reached"));
}

#[test]
fn without_a_sign_in_the_account_says_how_to_sign_in_and_asks_nothing() {
    let rig = Rig::new(World::new());
    let e = rig.account().unwrap_err();
    let AccountErr::Session(s) = &e else {
        panic!("{e:?}")
    };
    assert!(s.contains("stonewave login"), "{s}");
    assert!(rig.world.requests().is_empty());
}

#[test]
fn the_account_page_works_against_a_real_local_http_server() {
    use std::io::{BufRead, BufReader, Read, Write};
    let have_curl = std::process::Command::new("curl")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !have_curl {
        return;
    }
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let mut seen = vec![];
        for (want, body) in [
            (
                "GET /v1/me",
                r#"{"name":"Sam","plan":"team","company":{"id":"example-co","name":"Example Co"}}"#,
            ),
            ("GET /v1/billing/subscription", r#"{"subscription":null}"#),
        ] {
            let (mut s, _) = l.accept().unwrap();
            let mut rd = BufReader::new(s.try_clone().unwrap());
            let mut line = String::new();
            rd.read_line(&mut line).unwrap();
            let mut auth = String::new();
            loop {
                let mut h = String::new();
                rd.read_line(&mut h).unwrap();
                if h.trim().is_empty() {
                    break;
                }
                if h.to_ascii_lowercase().starts_with("authorization:") {
                    auth = h.split_once(':').unwrap().1.trim().to_owned();
                }
            }
            assert_eq!(line.trim(), format!("{want} HTTP/1.1"));
            write!(
                s,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            let _ = s.flush();
            let _ = rd.read(&mut [0u8; 1]);
            seen.push(auth);
        }
        seen
    });
    let t = TempDir::new("signin-real-http");
    let mut dirs = Dirs::under(t.path());
    dirs.os = Os::Linux;
    let vault = MemVault::new();
    let info = Info {
        account: base.clone(),
        wave: "https://wave.test".into(),
        person: "Sam".into(),
        company: "Example Co".into(),
        expires_at: "2099-01-01T00:00:00Z".into(),
        renewable: false,
    };
    vault.set(INFO, &info.to_json()).unwrap();
    vault.set(ACCESS, TOKEN).unwrap();
    let exec = Fake::new(&[]);
    let ctx = Ctx {
        dirs: &dirs,
        exec: &exec,
        http_for: &crate::agent::real_http,
        host: "box",
        os: "Linux",
        timing: Timing::default(),
        lang: Lang::En,
    };
    let opts = Opts {
        account: Account::parse(&base).unwrap(),
        account_said: false,
        wave: None,
        no_browser: true,
        env: |_| None,
    };
    let a = Reader {
        ctx: &ctx,
        vault: &vault,
        opts: &opts,
    }
    .account(None)
    .unwrap();
    let out = account_result(Ok(a), false, Lang::En).unwrap();
    assert_eq!(
        out,
        format!(
            "Person: Sam\nCompany: Example Co\nPlan: team\nSubscription: no active subscription\nOpen in the browser: {base}/portal\n"
        )
    );
    // the command only prints the link: no program (no browser) was started
    assert!(exec.lines().is_empty(), "{:?}", exec.lines());
    assert_eq!(
        server.join().unwrap(),
        [format!("Bearer {TOKEN}"), format!("Bearer {TOKEN}")]
    );
}

#[test]
fn the_command_prints_the_portal_link_and_never_starts_a_browser_not_even_with_a_display() {
    let rig = Rig::signed_in(World::new());
    let w = rig.world.clone();
    let make = move |_: &Account| -> Box<dyn Http> { Box::new(Via(w.clone())) };
    // a Linux desktop with a browser to open: everything is there to open a link, and the command still does not
    let exec = Fake::new(&["xdg-open", "open", "rundll32"]);
    let ctx = Ctx {
        dirs: &rig.dirs,
        exec: &exec,
        http_for: &make,
        host: "box",
        os: "Linux",
        timing: Timing::default(),
        lang: Lang::De,
    };
    let opts = Opts {
        env: |_| Some("1".into()),
        ..rig.opts()
    };
    let a = Reader {
        ctx: &ctx,
        vault: &rig.vault,
        opts: &opts,
    }
    .account(None)
    .unwrap();
    let t = account_text(&a, Lang::De);
    assert!(t.contains("https://account.test/portal"), "{t}");
    assert!(exec.lines().is_empty(), "{:?}", exec.lines());
}
