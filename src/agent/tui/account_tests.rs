//! The Konto page: signed in with an account that answers, one that does not, the calm loading state, every refusal in both languages, the
//! two small sizes, `NO_COLOR`, and signed out. The account is the fake of `tests.rs`; nothing here reaches a network.

use super::home_tests::strip;
use super::*;
use crate::agent::signin::{AccountErr, AccountView, Subscription};
use crate::lang::Lang;
use crate::style::ColorMode;

fn sample() -> AccountView {
    AccountView {
        name: "Sam".into(),
        plan: "team".into(),
        company_id: "example-co".into(),
        company: "Example Co".into(),
        subscription: Some(Box::new(Subscription {
            plan_id: "team".into(),
            name_de: "Beispiel-Tarif".into(),
            name_en: "Example plan".into(),
            status: "active".into(),
            started_at: Some("2026-01-31T00:00:00.000Z".into()),
            renews_at: Some("2027-01-31T00:00:00.000Z".into()),
            cancel_at_period_end: true,
            grace_until: None,
            source: "stripe".into(),
        })),
        portal: "https://account.test/portal".into(),
    }
}

/// A signed-in menu with the cursor on the Konto page (the account answers `answer`).
fn on_page(answer: Result<AccountView, AccountErr>, lang: Lang) -> Rig {
    let mut r = Rig::start(signed_in_snap());
    r.app.lang = lang;
    r.world.account_answer = Some(answer);
    r.press(Key::Down).press(E);
    assert!(matches!(r.app.top(), Screen::Account { .. }));
    r
}

fn text(r: &Rig, w: usize, h: usize, m: ColorMode) -> String {
    view::render(&r.app, w, h, m, 0.0)
        .iter()
        .map(|l| strip(l))
        .collect::<Vec<_>>()
        .join("\n")
}

fn assert_fits(t: &str, w: usize, h: usize) {
    let lines: Vec<&str> = t.lines().collect();
    assert!(lines.len() <= h, "{} lines for {h}:\n{t}", lines.len());
    for l in lines {
        assert!(l.chars().count() <= w, "`{l}` is wider than {w}");
    }
}

/// What the page says in both German and English for each refusal: (error, German part, English part).
fn refusals() -> Vec<(AccountErr, &'static str, &'static str)> {
    vec![
        (
            AccountErr::NotMember,
            "Du gehörst nicht mehr zu dieser Firma",
            "You are no longer in this company",
        ),
        (
            AccountErr::WrongRole,
            "Diese Anmeldung passt hier nicht",
            "Please sign in again",
        ),
        (
            AccountErr::Unauthorized,
            "Deine Anmeldung gilt nicht mehr",
            "Your sign-in is no longer valid",
        ),
        (
            AccountErr::Network,
            "Das Konto ist gerade nicht erreichbar",
            "The account cannot be reached",
        ),
        (AccountErr::Shape, "Aktualisiere die CLI", "Update the CLI"),
        (
            AccountErr::Other(502),
            "Das Konto hat unerwartet geantwortet",
            "The account answered unexpectedly",
        ),
    ]
}

#[test]
fn the_page_at_80x24_signed_in_german() {
    let r = on_page(Ok(sample()), Lang::De);
    let t = text(&r, 80, 24, ColorMode::None);
    assert_fits(&t, 80, 24);
    let ver = format!("v{}", crate::VERSION);
    let header = format!("  ≈ stonewave  {} · Konto", ver);
    let want = [
        header.as_str(),
        "",
        "  ● Konto",
        "  ",
        "  Person      Sam",
        "  Firma       Example Co",
        "  Plan        Beispiel-Tarif",
        "  Gültig bis  2027-01-31",
        "  Anmeldung   bis 2099-01-01",
        "  ",
        "  › Im Browser öffnen",
        "    Neu anmelden",
        "    Abmelden …",
        "  ",
        "  https://account.test/portal",
    ];
    let got: Vec<&str> = t.lines().take(want.len()).collect();
    assert_eq!(got, want, "{t}");
    assert!(
        t.lines()
            .last()
            .unwrap()
            .contains("↑↓ wählen · Enter öffnen · Esc oder q zurück"),
        "{t}"
    );
}

#[test]
fn the_page_at_60x16_keeps_the_facts_the_three_entries_and_the_link() {
    let r = on_page(Ok(sample()), Lang::De);
    let t = text(&r, 60, 16, ColorMode::None);
    assert_fits(&t, 60, 16);
    let ver = format!("v{}", crate::VERSION);
    let header = format!("  ≈ stonewave  {} · Konto", ver);
    let want = [
        header.as_str(),
        "",
        "  ● Konto",
        "  ",
        "  Person      Sam",
        "  Firma       Example Co",
        "  Plan        Beispiel-Tarif",
        "  Gültig bis  2027-01-31",
        "  ",
        "  › Im Browser öffnen",
        "    Neu anmelden",
        "    Abmelden …",
        "  ",
        "  https://account.test/portal",
    ];
    let got: Vec<&str> = t.lines().take(want.len()).collect();
    assert_eq!(got, want, "{t}");
    assert!(t.lines().last().unwrap().contains("Esc"), "{t}");
}

#[test]
fn the_page_in_english_has_no_german_word() {
    let r = on_page(Ok(sample()), Lang::En);
    for (w, h) in [(80, 24), (60, 16)] {
        let t = text(&r, w, h, ColorMode::None);
        assert_fits(&t, w, h);
        for want in [
            "Account",
            "Company     Example Co",
            "Plan        Example plan",
            "Valid until 2027-01-31",
            "Open in the browser",
            "Sign in again",
            "Sign out …",
            "Esc or q back",
        ] {
            assert!(t.contains(want), "{want}: {t}");
        }
        for german in [
            "Firma",
            "Gültig",
            "Konto",
            "Neu anmelden",
            "Abmelden",
            "zurück",
        ] {
            assert!(!t.contains(german), "{german}: {t}");
        }
    }
}

#[test]
fn while_the_account_is_read_the_page_is_calm_and_already_shows_the_sign_in() {
    let mut r = Rig::start(signed_in_snap());
    r.world.account_answer = Some(Ok(sample()));
    r.press(Key::Down);
    // no waiting for the read: this is the state before the answer
    r.press_now(&[E]);
    let t = text(&r, 80, 24, ColorMode::None);
    for want in [
        "Person      Sam",
        "Example Co",
        "Dein Konto wird gelesen …",
        "Im Browser öffnen",
    ] {
        assert!(t.contains(want), "{want}: {t}");
    }
    assert!(
        !t.contains("Gültig bis") && !t.contains("Beispiel-Tarif"),
        "{t}"
    );
    // the answer arrives
    while r.reads.pending() {
        r.pump();
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let t = text(&r, 80, 24, ColorMode::None);
    assert!(
        t.contains("Beispiel-Tarif") && !t.contains("wird gelesen"),
        "{t}"
    );
}

#[test]
fn a_slow_account_says_so_and_still_takes_the_late_answer() {
    let mut r = Rig::start(signed_in_snap());
    r.world.account_answer = Some(Ok(sample()));
    r.press(Key::Down).press_now(&[E]);
    r.app.on_event(Event::AccountSlow);
    let t = text(&r, 80, 24, ColorMode::None);
    assert!(t.contains("Das Konto antwortet langsam"), "{t}");
    r.app.lang = Lang::En;
    let t = text(&r, 80, 24, ColorMode::None);
    assert!(t.contains("The account is slow to answer"), "{t}");
    while r.reads.pending() {
        r.pump();
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(text(&r, 80, 24, ColorMode::None).contains("Example plan"));
}

#[test]
fn every_refusal_is_one_calm_sentence_in_both_languages_and_the_page_still_works() {
    for (err, de, en) in refusals() {
        for (lang, want) in [(Lang::De, de), (Lang::En, en)] {
            let mut r = on_page(Err(err.clone()), lang);
            for (w, h) in [(80, 24), (60, 16)] {
                let t = text(&r, w, h, ColorMode::None);
                assert_fits(&t, w, h);
                // the sentence may wrap: compare without the line breaks
                let flat = t.split_whitespace().collect::<Vec<_>>().join(" ");
                assert!(flat.contains(want), "{err:?} {lang:?} {w}x{h}: {t}");
                // who it is stays on the page; no code, no trace
                assert!(t.contains("Sam") && t.contains("Example Co"), "{t}");
                for bad in [
                    "panicked",
                    "Traceback",
                    "stack",
                    "Error",
                    "not_member",
                    "wrong_role",
                    "401",
                    "403",
                ] {
                    assert!(!t.contains(bad), "{bad}: {t}");
                }
                assert!(
                    t.contains(lang.pick("Neu anmelden", "Sign in again")),
                    "the way out is there: {t}"
                );
            }
            // Esc is one step back
            r.press(Key::Esc);
            assert!(!matches!(r.app.top(), Screen::Account { .. }));
        }
    }
}

#[test]
fn r_reads_a_failed_account_again() {
    let mut r = on_page(Err(AccountErr::Network), Lang::De);
    assert!(text(&r, 80, 24, ColorMode::None).contains("r neu lesen"));
    r.world.account_answer = Some(Ok(sample()));
    r.press(Key::Char('r'));
    let t = text(&r, 80, 24, ColorMode::None);
    assert!(t.contains("Beispiel-Tarif"), "{t}");
    assert_eq!(
        r.world
            .log
            .iter()
            .filter(|l| l.starts_with("account"))
            .count(),
        2
    );
}

#[test]
fn the_language_of_the_menu_goes_to_the_read() {
    let r = on_page(Ok(sample()), Lang::En);
    assert!(r.world.log.iter().any(|l| l == "account en"));
}

#[test]
fn enter_on_the_first_entry_opens_the_portal_of_the_signed_in_account_and_only_that() {
    let mut r = on_page(Ok(sample()), Lang::De);
    r.press(E);
    assert_eq!(
        r.calls().iter().filter(|c| c.starts_with("open")).count(),
        1
    );
    assert!(
        r.calls()
            .contains(&"open https://account.test/portal".to_owned()),
        "{:?}",
        r.calls()
    );
    // the other two entries do not open anything
    let mut r = on_page(Ok(sample()), Lang::De);
    r.press(Key::Down).press(E);
    assert!(r.calls().iter().all(|c| !c.starts_with("open")));
    assert_eq!(r.calls().last().unwrap(), "interactive login");
}

#[test]
fn no_color_has_no_colour_codes_and_colour_has_them() {
    let r = on_page(Ok(sample()), Lang::De);
    let none = view::render(&r.app, 80, 24, ColorMode::None, 0.0).join("\n");
    assert!(
        !none.contains("\x1b[3") && !none.contains("\x1b[38"),
        "{none:?}"
    );
    // the selected row is marked by the symbol and reverse video or bold, never by colour alone
    assert!(none.contains("› Im Browser öffnen"));
    let colour = view::render(&r.app, 80, 24, ColorMode::TrueColor, 0.0).join("\n");
    assert!(colour.contains("\x1b[38;2;"), "{colour:?}");
}

#[test]
fn nothing_from_the_account_is_shown_raw() {
    let mut a = sample();
    // `tame()` has already cut control and escape characters when the answer was read; the page prints what it is given, clipped
    a.name = "Sam".into();
    a.company = "Example Co with a very long name that goes on and on and on and on".into();
    let r = on_page(Ok(a), Lang::De);
    let t = text(&r, 60, 16, ColorMode::None);
    assert_fits(&t, 60, 16);
    assert!(!t.contains('\x1b'));
}

#[test]
fn signed_out_the_page_is_todays_sign_in_prompt_at_both_sizes() {
    let mut r = Rig::start(signed_out_snap());
    for (w, h) in [(80, 24), (60, 16)] {
        let t = text(&r, w, h, ColorMode::None);
        assert_fits(&t, w, h);
        assert!(t.contains("Konto") && t.contains("nicht angemeldet"), "{t}");
    }
    // the cursor is on Konto; Enter signs in at once, no page in between and no read of the account
    r.press(E);
    assert_eq!(r.calls(), ["interactive login"]);
    assert!(r.world.log.iter().all(|l| !l.starts_with("account")));
    // the home page says what to do
    let r = Rig::start(signed_out_snap());
    let wide = text(&r, 100, 30, ColorMode::None);
    assert!(
        wide.contains("Anmelden: Enter öffnet den Browser"),
        "{wide}"
    );
    let en = {
        let mut r = Rig::start(signed_out_snap());
        r.app.lang = Lang::En;
        text(&r, 100, 30, ColorMode::None)
    };
    assert!(en.contains("Sign in: Enter opens the browser"), "{en}");
}

#[test]
fn konto_does_not_say_kommt_any_more_and_the_new_action_is_in_the_search() {
    let r = Rig::start(signed_in_snap());
    let list = text(&r, 100, 30, ColorMode::None);
    let konto = list
        .lines()
        .find(|l| l.contains("Konto"))
        .expect("a Konto row");
    assert!(!konto.contains("kommt"), "{konto}");
    let hits = super::super::home::search(&r.app.snap, "plan", Lang::De);
    assert!(hits.iter().any(|h| h.action.id == "account.show"));
}

#[test]
fn the_search_opens_the_page_and_reads_the_account() {
    let mut r = Rig::start(signed_in_snap());
    r.world.account_answer = Some(Ok(sample()));
    r.press(Key::Char('/'));
    r.text("Plan");
    r.press(E);
    assert!(
        matches!(r.app.top(), Screen::Account { .. }),
        "{:?}",
        r.app.top()
    );
    assert!(text(&r, 80, 24, ColorMode::None).contains("Beispiel-Tarif"));
}

#[test]
fn a_late_answer_without_a_sign_in_is_dropped() {
    let mut r = Rig::start(signed_in_snap());
    r.world.account_answer = Some(Ok(sample()));
    r.press(Key::Down).press_now(&[E]);
    // signed out before the answer comes
    r.app.snap.sign_in = crate::agent::signin::State::SignedOut;
    while r.reads.pending() {
        r.pump();
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(!matches!(
        r.app.account,
        super::super::model::AccountState::Loaded(_)
    ));
}

/// Writes the cast of the Konto page for the pictures: `STONEWAVE_MENU_CASTS=<folder>` and `--ignored`. The real renderer, made-up data ("Sam", "Example Co").
#[test]
#[ignore = "writes a cast for the pictures; run by hand with STONEWAVE_MENU_CASTS set"]
fn write_the_cast_of_the_konto_page() {
    let Some(dir) = std::env::var_os("STONEWAVE_MENU_CASTS") else {
        return;
    };
    let r = on_page(Ok(sample()), Lang::De);
    let lines = view::render(&r.app, 100, 30, ColorMode::TrueColor, 0.0);
    let mut frame = String::from("\x1b[H\x1b[J");
    for (i, l) in lines.iter().enumerate() {
        if i > 0 {
            frame.push_str("\r\n");
        }
        frame.push_str(l);
    }
    let header = r#"{"version": 2, "width": 100, "height": 30, "timestamp": 1}"#;
    let ev = serde_json::json!([0.1, "o", frame]);
    std::fs::write(
        std::path::PathBuf::from(dir).join("konto.cast"),
        format!("{header}\n{ev}\n"),
    )
    .unwrap();
}
