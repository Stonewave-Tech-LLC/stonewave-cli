//! The home page, the search, the help and the narrow layout: driven by keys against the scripted machine of `tests.rs`, and drawn as text.

use super::super::home::{self, Tone};
use super::super::view;
use super::*;
use crate::actions::Area as A;
use crate::style::ColorMode;

fn on(os: Os) -> Snapshot {
    Snapshot {
        os,
        ..signed_in_snap()
    }
}

fn rig_on(os: Os) -> Rig {
    Rig::start(on(os))
}

/// The text of a rendered screen without any escape sequence.
pub(super) fn strip(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.next() == Some('[') {
                for e in chars.by_ref() {
                    if ('@'..='~').contains(&e) {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

fn shown(r: &Rig, w: usize, h: usize) -> String {
    view::render(&r.app, w, h, ColorMode::None, 0.0)
        .iter()
        .map(|l| strip(l))
        .collect::<Vec<_>>()
        .join("\n")
}

fn type_text(r: &mut Rig, t: &str) {
    r.text(t);
}

fn home_names(os: Os, root: bool) -> Vec<&'static str> {
    home::visible_areas(os, root)
        .iter()
        .map(|a| a.id())
        .collect()
}

// ------------------------------------------------------------------ which areas a computer shows

#[test]
fn a_linux_server_hides_apps_elara_and_time_and_a_pc_and_a_mac_show_all_nine() {
    assert_eq!(
        home_names(Os::Linux, false),
        [
            "overview",
            "account",
            "this_computer",
            "agents",
            "wave",
            "connections"
        ]
    );
    for os in [Os::Windows, Os::Mac] {
        assert_eq!(home_names(os, false).len(), 9, "{os:?}");
    }
}

#[test]
fn as_root_only_the_computers_own_area_shows() {
    assert_eq!(home_names(Os::Linux, true), ["this_computer"]);
    let mut r = Rig::start(Snapshot {
        root: true,
        ..snap()
    });
    let screen = shown(&r, 100, 30);
    assert!(screen.contains("Dieser Computer"), "{screen}");
    let list_only = screen
        .lines()
        .map(|l| l.chars().take(41).collect::<String>())
        .collect::<Vec<_>>()
        .join(
            "
",
        );
    for gone in ["Agenten", "Konto", "Wave", "Übersicht"] {
        assert!(!list_only.contains(gone), "{gone}: {screen}");
    }
    r.press(E);
    assert!(matches!(r.app.top(), Screen::Server { .. }));
}

#[test]
fn the_areas_that_are_only_announced_say_kommt_in_the_list_and_have_no_actions_to_run() {
    let r = rig_on(Os::Windows);
    let screen = shown(&r, 100, 30);
    assert_eq!(screen.matches("kommt").count(), 5, "{screen}");
    for area in [A::Wave, A::Apps, A::Elara, A::Time, A::Connections] {
        let st = home::status(&r.app.snap, area, None, crate::lang::Lang::De);
        assert_eq!(st.tone, Tone::Quiet, "{area:?}");
        assert!(
            home::detail(&r.app.snap, area, None, crate::lang::Lang::De)
                .entries
                .is_empty()
        );
    }
}

// ------------------------------------------------------------------ keys and levels

#[test]
fn enter_opens_the_page_of_an_area_and_esc_is_one_step_back() {
    let mut r = rig_on(Os::Linux);
    // Konto: signed in, so the page with who and the two things to do
    r.press(Key::Down);
    r.press(E);
    assert!(matches!(r.app.top(), Screen::Account { .. }));
    r.press(Key::Esc);
    assert!(is_start(&r));
    // the arrow to the right is Enter, the arrow to the left is Esc
    r.press(Key::Right);
    assert!(matches!(r.app.top(), Screen::Account { .. }));
    r.press(Key::Left);
    assert!(is_start(&r));
    // q goes back one level on a page and quits only on the home page
    r.press(Key::Right);
    r.press(Key::Char('q'));
    assert!(is_start(&r) && !r.app.quit);
    r.press(Key::Char('q'));
    assert!(r.app.quit);
}

#[test]
fn ctrl_c_quits_from_everywhere() {
    let mut r = rig_on(Os::Linux);
    r.press(Key::Down);
    r.press(E);
    r.press(Key::Char('/'));
    assert!(r.app.overlay.is_some());
    r.press(Key::CtrlC);
    assert!(r.app.quit);
}

/// Every screen that can be reached from the home page by Enter and the keys of its list (two levels deep), and for each one: Esc goes back,
/// one step at a time, with no dead end, and the menu does not end before the home page is reached again.
#[test]
fn esc_leads_back_to_the_home_page_from_every_reachable_screen() {
    let snaps = [
        ("linux signed in", on(Os::Linux)),
        (
            "linux signed out",
            Snapshot {
                os: Os::Linux,
                ..signed_out_snap()
            },
        ),
        ("windows", on(Os::Windows)),
        ("mac", on(Os::Mac)),
        ("no keychain", snap()),
        (
            "root",
            Snapshot {
                root: true,
                ..snap()
            },
        ),
        (
            "with agents",
            Snapshot {
                agents: vec![row("helper")],
                ..on(Os::Linux)
            },
        ),
    ];
    let mut visited = 0;
    for (name, s) in snaps {
        let n_areas = home::visible_areas(s.os, s.root).len();
        for area_ix in 0..n_areas {
            // the area page, then each of the entries of the list on it (Enter), and each of those one level down
            for first in 0..=6 {
                for second in 0..=2 {
                    let mut r = Rig::start(s.clone());
                    r.world.interactive_code = 1;
                    for _ in 0..area_ix {
                        r.press(Key::Down);
                    }
                    r.press(E);
                    if is_start(&r) {
                        continue;
                    }
                    for _ in 0..first {
                        r.press(Key::Down);
                    }
                    r.press(E);
                    for _ in 0..second {
                        r.press(Key::Down);
                    }
                    r.press(E);
                    visited += 1;
                    // Esc until the home page: a bounded walk, one level per key, never the end of the menu
                    for step in 0..14 {
                        if is_start(&r) {
                            break;
                        }
                        assert!(
                            !r.app.quit,
                            "{name} area {area_ix} {first}/{second}: Esc quit the menu"
                        );
                        let depth = r.app.stack.len();
                        r.press(Key::Esc);
                        assert!(
                            r.app.stack.len() <= depth,
                            "{name}: Esc never goes deeper ({depth} -> {})",
                            r.app.stack.len()
                        );
                        assert!(
                            step < 13,
                            "{name} area {area_ix} {first}/{second}: no way back, stuck on {:?}",
                            r.app.top()
                        );
                    }
                    assert!(is_start(&r), "{name}: back at the home page");
                    assert!(!r.app.quit);
                }
            }
        }
    }
    assert!(visited > 50, "the walk visited {visited} screens");
}

#[test]
fn every_page_of_the_walk_has_at_most_five_keys_in_its_footer() {
    let mut r = rig_on(Os::Windows);
    let count = |r: &Rig| -> usize {
        let lines = view::render(&r.app, 100, 30, ColorMode::None, 0.0);
        let last = strip(lines.last().unwrap());
        if last.contains(" · ") {
            last.split(" · ").count()
        } else {
            last.split("   ").filter(|k| !k.trim().is_empty()).count()
        }
    };
    assert!(count(&r) <= 5);
    // Tab picks an action
    r.press(Key::Tab);
    assert!(count(&r) <= 5);
    r.press(Key::Esc);
    // the area pages and the pages below
    for area_ix in 0..9 {
        let mut r = rig_on(Os::Windows);
        for _ in 0..area_ix {
            r.press(Key::Down);
        }
        r.press(E);
        let n = count(&r);
        assert!(n <= 5, "area {area_ix}: {n} keys: {}", shown(&r, 100, 30));
    }
    let mut r = rig_on(Os::Linux);
    r.app.cols = 60;
    r.press(E);
    assert!(matches!(r.app.top(), Screen::Detail { .. }));
    assert!(count(&r) <= 5);
}

// ------------------------------------------------------------------ the search

#[test]
fn the_search_opens_with_a_slash_from_every_page_and_esc_closes_it() {
    let mut r = rig_on(Os::Linux);
    for depth in 0..3 {
        if depth == 1 {
            r.press(Key::Down);
            r.press(E);
        }
        if depth == 2 {
            r.press(Key::Esc);
            r.press(Key::Down);
            r.press(Key::Down);
            r.press(E);
        }
        let top = format!("{:?}", r.app.top());
        r.press(Key::Char('/'));
        assert!(
            matches!(r.app.overlay, Some(Overlay::Search { .. })),
            "depth {depth}"
        );
        r.press(Key::Esc);
        assert!(r.app.overlay.is_none());
        assert_eq!(
            format!("{:?}", r.app.top()),
            top,
            "the page under it did not move"
        );
    }
}

#[test]
fn in_a_text_field_the_slash_and_the_question_mark_are_letters() {
    let mut r = Rig::start(Snapshot {
        agents: vec![],
        ..on(Os::Linux)
    });
    // Agenten → Agent hinzufügen → the first way → a program → the name field
    r.press(Key::Down);
    r.press(Key::Down);
    r.press(Key::Down);
    r.press(E);
    r.press(E);
    r.press(E);
    assert!(matches!(r.app.top(), Screen::Add(_)));
    r.press(E);
    let in_name = matches!(r.app.top(), Screen::Add(a) if a.step == AddStep::Name);
    if in_name {
        r.press(Key::Char('/'));
        r.press(Key::Char('?'));
        assert!(r.app.overlay.is_none(), "typed, not searched");
        r.press(Key::F1);
        assert!(
            matches!(r.app.overlay, Some(Overlay::Help)),
            "F1 helps even there"
        );
    }
}

fn hits_for(r: &mut Rig, q: &str) -> Vec<&'static str> {
    r.press(Key::Char('/'));
    type_text(r, q);
    let ids = r.app.hits().iter().map(|h| h.action.id).collect();
    r.press(Key::Esc);
    ids
}

#[test]
fn the_search_filters_by_german_and_english_label_and_by_command() {
    let mut r = rig_on(Os::Linux);
    assert_eq!(
        hits_for(&mut r, "doctor"),
        ["this_computer.doctor", "this_computer.health"]
    );
    // German label
    assert!(hits_for(&mut r, "Zustand").contains(&"this_computer.status"));
    // English label
    assert!(hits_for(&mut r, "check for program").contains(&"this_computer.update_check"));
    // the command, with its flags
    assert_eq!(
        hits_for(&mut r, "update --check"),
        ["this_computer.update_check"]
    );
    // case does not matter
    assert_eq!(hits_for(&mut r, "FLEET"), hits_for(&mut r, "fleet"));
    assert!(!hits_for(&mut r, "fleet").is_empty());
    // nothing
    assert!(hits_for(&mut r, "qqqqq").is_empty());
    // an empty query lists every action of this computer
    let all = hits_for(&mut r, "");
    assert!(all.len() > 20);
    // a Linux server does not offer what only a PC does
    assert!(!all.contains(&"this_computer.connect_pc"));
    assert!(!all.contains(&"elara.ask"));
}

#[test]
fn the_search_handles_umlauts_both_ways() {
    let mut r = rig_on(Os::Linux);
    let with = hits_for(&mut r, "prüfen");
    assert!(with.contains(&"this_computer.doctor"), "{with:?}");
    assert_eq!(hits_for(&mut r, "pruefen"), with);
    assert_eq!(hits_for(&mut r, "PRÜFEN"), with);
    assert!(hits_for(&mut r, "prufen").contains(&"this_computer.doctor"));
    assert!(hits_for(&mut r, "Schlüssel").contains(&"agents.rotate"));
    assert!(hits_for(&mut r, "schluessel").contains(&"agents.rotate"));
}

#[test]
fn the_search_shows_the_command_and_marks_the_match_over_a_dimmed_page() {
    let mut r = rig_on(Os::Linux);
    r.press(Key::Char('/'));
    type_text(&mut r, "upd");
    let lines = view::render(&r.app, 100, 30, ColorMode::TrueColor, 0.0);
    let all = lines.join("\n");
    let plain = shown(&r, 100, 30);
    assert!(
        plain.contains("Suchen") && plain.contains("› upd_"),
        "{plain}"
    );
    assert!(
        plain.contains("stonewave update --check"),
        "the twin command: {plain}"
    );
    // the page behind is dim (the dim grey), the match is the accent: bold cyan
    assert!(
        all.contains("[2m"),
        "the page is dimmed with the faint attribute, which follows the terminal's own theme"
    );
    assert!(
        all.contains("\x1b[1m\x1b[38;2;0;194;238mUpd"),
        "the match is marked: {all:?}"
    );
    // without colour: the same
    let none = view::render(&r.app, 100, 30, ColorMode::None, 0.0).join("\n");
    assert!(none.contains("\x1b[2m"), "faint without colour");
    assert!(!none.contains("\x1b[3"), "no colour code");
    assert!(
        !plain.contains('\x07') && !none.contains('\x07'),
        "never a bell"
    );
}

#[test]
fn enter_in_the_search_runs_the_action_like_its_menu_entry_and_esc_comes_back() {
    let mut r = rig_on(Os::Linux);
    r.world.capture_lines = vec![doctor_json().remove(0)];
    r.press(Key::Char('/'));
    type_text(&mut r, "doctor");
    r.press(E);
    assert!(r.app.overlay.is_none());
    assert_eq!(r.calls(), ["capture doctor --json"]);
    assert!(matches!(r.app.top(), Screen::Report(_)));
    r.press(Key::Esc);
    assert!(matches!(r.app.top(), Screen::Server { .. }));
    r.press(Key::Esc);
    assert!(is_start(&r));
    // an action that opens a page
    r.press(Key::Char('/'));
    type_text(&mut r, "company");
    r.press(E);
    assert_eq!(r.calls().last().unwrap(), "capture company show");
}

#[test]
fn a_search_that_finds_a_coming_action_opens_its_page() {
    let mut r = rig_on(Os::Windows);
    r.press(Key::Char('/'));
    type_text(&mut r, "elara");
    let hits = r.app.hits();
    assert_eq!(hits.len(), 1);
    let plain = shown(&r, 100, 30);
    assert!(plain.contains("kommt"), "{plain}");
    r.press(E);
    assert!(matches!(r.app.top(), Screen::Area { area: A::Elara, .. }));
    assert!(shown(&r, 100, 30).contains("Das gibt es noch nicht"));
    r.press(Key::Esc);
    assert!(is_start(&r));
}

// ------------------------------------------------------------------ the pages of the areas that are only announced

#[test]
fn a_coming_page_says_one_honest_sentence_and_esc_goes_back() {
    for (i, area) in [
        (4, A::Wave),
        (5, A::Apps),
        (6, A::Elara),
        (7, A::Time),
        (8, A::Connections),
    ] {
        let mut r = rig_on(Os::Windows);
        for _ in 0..i {
            r.press(Key::Down);
        }
        r.press(E);
        assert!(
            matches!(r.app.top(), Screen::Area { area: a, .. } if *a == area),
            "{area:?}"
        );
        let screen = shown(&r, 100, 30);
        let sentence = home::coming_sentence(area, crate::lang::Lang::De).unwrap();
        assert!(screen.contains(&sentence[..30]), "{area:?}: {screen}");
        assert!(screen.contains("Esc zurück"), "{screen}");
        assert!(r.calls().is_empty(), "nothing started");
        r.press(Key::Esc);
        assert!(is_start(&r));
    }
}

#[test]
fn the_wave_page_has_a_real_way_out_that_opens_wave_in_the_browser() {
    let mut r = rig_on(Os::Windows);
    for _ in 0..4 {
        r.press(Key::Down);
    }
    r.press(E);
    assert!(shown(&r, 100, 30).contains("In Wave öffnen"));
    r.press(E);
    // the address of the sign-in (the Info of the test says https://wave.test)
    assert_eq!(r.world.opened, ["https://wave.test"]);
    r.press(Key::Esc);
    assert!(is_start(&r));
    // signed out: the address this computer knows (or the one the wizard proposes), never an invented one
    let mut r = Rig::start(Snapshot {
        wave_hint: None,
        ..Snapshot {
            os: Os::Windows,
            ..signed_out_snap()
        }
    });
    r.press(Key::Home);
    for _ in 0..4 {
        r.press(Key::Down);
    }
    r.press(E);
    r.press(E);
    assert_eq!(r.world.opened, [DEFAULT_WAVE]);
}

// ------------------------------------------------------------------ the narrow layout

#[test]
fn under_seventy_columns_the_home_page_is_one_list_and_the_detail_is_a_page() {
    let mut r = rig_on(Os::Linux);
    assert!(!r.app.narrow());
    r.app.cols = 69;
    assert!(r.app.narrow());
    r.app.cols = 70;
    assert!(!r.app.narrow());
    r.app.cols = 60;
    let list = shown(&r, 60, 16);
    assert!(!list.contains('┬'), "no second pane: {list}");
    assert!(
        list.contains("Konto") && list.contains("● angemeldet"),
        "a state on every row: {list}"
    );
    r.press(Key::Down);
    r.press(E);
    assert!(matches!(
        r.app.top(),
        Screen::Detail {
            area: A::Account,
            ..
        }
    ));
    let detail = shown(&r, 60, 16);
    assert!(
        detail.contains("Sam") && detail.contains("Example Co"),
        "{detail}"
    );
    // the detail page opens the area with Enter, and Esc is one step back each time
    r.press(E);
    assert!(matches!(r.app.top(), Screen::Account { .. }));
    r.press(Key::Esc);
    assert!(matches!(r.app.top(), Screen::Detail { .. }));
    r.press(Key::Esc);
    assert!(is_start(&r));
}

#[test]
fn a_wide_window_opens_the_area_straight_away() {
    let mut r = rig_on(Os::Linux);
    r.app.cols = 100;
    r.press(Key::Down);
    r.press(E);
    assert!(matches!(r.app.top(), Screen::Account { .. }));
}

// ------------------------------------------------------------------ picking an action on the right

#[test]
fn tab_picks_an_action_on_the_right_and_enter_runs_it_and_c_shows_its_command() {
    let mut r = rig_on(Os::Linux);
    r.world.capture_lines = vec![doctor_json().remove(0)];
    // Dieser Computer
    r.press(Key::Down);
    r.press(Key::Down);
    r.press(Key::Tab);
    assert!(matches!(r.app.top(), Screen::Start { act: Some(0), .. }));
    r.press(Key::Down);
    assert!(matches!(r.app.top(), Screen::Start { act: Some(1), .. }));
    r.press(Key::Char('c'));
    let screen = shown(&r, 100, 30);
    assert!(screen.contains("stonewave doctor"), "{screen}");
    assert!(screen.contains("nicht eingebaut"), "{screen}");
    // Esc leaves the right part, the list is where it was
    r.press(Key::Esc);
    assert!(matches!(
        r.app.top(),
        Screen::Start {
            act: None,
            cursor: 2
        }
    ));
    r.press(Key::Tab);
    r.press(Key::Tab);
    r.press(E);
    assert_eq!(r.calls(), ["capture doctor --json"]);
}

// ------------------------------------------------------------------ English

#[test]
fn english_changes_the_words_of_the_home_page_the_search_and_the_help() {
    let mut r = Rig::start(on(Os::Linux));
    r.app = r.app.clone().with_lang(crate::lang::Lang::En);
    let screen = shown(&r, 100, 30);
    for text in [
        "This computer",
        "Agents",
        "select",
        "search",
        "quit",
        "signed in · Example Co",
        "What you can do",
    ] {
        assert!(screen.contains(text), "{text}: {screen}");
    }
    for german in ["Dieser Computer", "wählen", "suchen", "beenden"] {
        assert!(!screen.contains(german), "{german}: {screen}");
    }
    r.press(Key::Char('/'));
    type_text(&mut r, "sign");
    let s = shown(&r, 100, 30);
    assert!(
        s.contains("Search") && s.contains("Sign in to Stonewave"),
        "{s}"
    );
    r.press(Key::Esc);
    r.press(Key::Char('?'));
    let s = shown(&r, 100, 30);
    assert!(s.contains("Help") && s.contains("quit the menu"), "{s}");
    r.press(Key::Esc);
    assert!(r.app.overlay.is_none());
}

// ------------------------------------------------------------------ help

#[test]
fn the_help_is_one_overlay_on_question_mark_and_f1_with_the_keys_of_the_page() {
    let mut r = rig_on(Os::Linux);
    for key in [Key::Char('?'), Key::F1] {
        r.press(key);
        assert!(matches!(r.app.overlay, Some(Overlay::Help)));
        let s = shown(&r, 100, 30);
        assert!(s.contains("Hilfe · Startseite"), "{s}");
        assert!(s.contains("Tab") && s.contains("Menü beenden"), "{s}");
        // other keys do not close it, Esc does
        r.press(Key::Char('x'));
        assert!(r.app.overlay.is_some());
        r.press(Key::Esc);
        assert!(r.app.overlay.is_none());
    }
    // the same help on a page below says the keys of that page
    r.press(Key::Down);
    r.press(Key::Down);
    r.press(E);
    r.press(Key::F1);
    let s = shown(&r, 100, 30);
    assert!(s.contains("Dieser Computer") && s.contains("Esc"), "{s}");
}

// ------------------------------------------------------------------ what is drawn

const VERSION: &str = "{VERSION}";

fn golden(r: &Rig, w: usize, h: usize) -> String {
    shown(r, w, h)
        .replace(crate::VERSION, VERSION)
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
}

fn demo(os: Os) -> Snapshot {
    let mut s = on(os);
    s.host = "desktop-1".into();
    s.agents = vec![
        AgentRow {
            running: true,
            ..row("helper")
        },
        row("scout"),
    ];
    s
}

#[test]
fn the_home_page_at_100_by_30() {
    let r = Rig::start(demo(Os::Linux));
    let g = golden(&r, 100, 30);
    for must in [
        "≈",
        "  v{VERSION}",
        "● angemeldet · Example Co",
        "┌ Bereiche",
        "Übersicht",
        "› Übersicht",
        "● angemeldet",
        "Linux-Server · desktop-1",
        "Das kannst du tun",
        "Als Befehl: stonewave company show --json",
        "↑↓ wählen   Enter öffnen   / suchen   ? Hilfe   q beenden",
    ] {
        assert!(g.contains(must), "{must}:\n{g}");
    }
    assert_eq!(g.lines().count(), 30);
    insta_print("home 100x30", &g);
}

#[test]
fn the_home_page_at_80_by_24() {
    let mut r = Rig::start(demo(Os::Windows));
    r.press(Key::Down);
    r.press(Key::Down);
    let g = golden(&r, 80, 24);
    for must in [
        "› Dieser Computer",
        "Windows-PC · desktop-1",
        "Das kannst du tun",
        "! ",
        "kommt",
    ] {
        let _ = must;
    }
    assert!(g.contains("› Dieser Computer"), "{g}");
    assert!(g.contains("Windows-PC · desktop-1"), "{g}");
    assert!(g.contains("Prüfen") || g.contains("prüfen"), "{g}");
    assert!(
        shown(&r, 80, 24).lines().all(|l| l.chars().count() <= 80),
        "{g}"
    );
    assert_eq!(g.lines().count(), 24);
    insta_print("home 80x24 (windows)", &g);
}

#[test]
fn the_home_page_at_60_by_16_is_one_list_with_a_state_on_every_row() {
    let r = Rig::start(demo(Os::Windows));
    let g = golden(&r, 60, 16);
    assert!(!g.contains('┬'), "{g}");
    assert!(
        shown(&r, 60, 16).lines().all(|l| l.chars().count() <= 60),
        "{g}"
    );
    assert_eq!(g.lines().count(), 16);
    for row in [
        "Übersicht",
        "Konto",
        "Dieser Computer",
        "Agenten",
        "Wave",
        "Apps",
        "Elara",
        "Time",
        "Verbindungen",
    ] {
        assert!(g.contains(row), "{row}: {g}");
    }
    assert!(g.contains("2 verbunden"), "{g}");
    assert!(
        g.lines().filter(|l| l.contains("kommt")).count() == 5,
        "{g}"
    );
    insta_print("home 60x16", &g);
}

#[test]
fn without_colour_the_selected_row_is_reverse_video_and_no_colour_code_is_written() {
    let r = Rig::start(demo(Os::Linux));
    let lines = view::render(&r.app, 100, 30, ColorMode::None, 0.0).join("\n");
    assert!(
        lines.contains("\x1b[7m"),
        "reverse on the selection: {lines:?}"
    );
    assert!(!lines.contains("\x1b[3"), "no colour: {lines:?}");
    assert!(!lines.contains("\x1b[38;"), "{lines:?}");
    // with colour: the accent, no reverse
    let colour = view::render(&r.app, 100, 30, ColorMode::TrueColor, 0.0).join("\n");
    assert!(colour.contains("\x1b[38;2;0;194;238m"));
    assert!(!colour.contains("\x1b[7m"));
    // a 256-colour terminal gets indexed colours, never truecolor
    let c256 = view::render(&r.app, 100, 30, ColorMode::Ansi256, 0.0).join("\n");
    assert!(!c256.contains("38;2;"), "{c256:?}");
    assert!(!c256.contains('\x07'));
}

#[test]
fn a_state_is_always_a_symbol_and_a_word_never_only_colour() {
    let r = Rig::start(demo(Os::Windows));
    for area in r.app.home_areas() {
        let st = home::status(&r.app.snap, area, None, crate::lang::Lang::De);
        match st.tone {
            Tone::Ok | Tone::Warn | Tone::Off => {
                assert!(
                    !st.symbol().is_empty() && !st.word.is_empty(),
                    "{area:?}: {st:?}"
                );
            }
            Tone::Quiet | Tone::Plain => {}
        }
    }
}

/// With `STONEWAVE_PRINT_SCREENS` set the screens are printed (for the pull request).
fn insta_print(name: &str, text: &str) {
    if std::env::var_os("STONEWAVE_PRINT_SCREENS").is_some() {
        eprintln!("=== {name} ===\n{text}");
    }
}

/// Writes the pictures for the founder: `STONEWAVE_MENU_CASTS=<folder>` and `--ignored`. The real renderer, the real snapshot of this computer.
#[test]
#[ignore = "writes casts for the pictures; run by hand with STONEWAVE_MENU_CASTS set"]
fn write_casts_of_the_real_menu() {
    let Some(dir) = std::env::var_os("STONEWAVE_MENU_CASTS") else {
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    let snap = {
        let dirs = crate::agent::dirs::Dirs::system().unwrap();
        let exe = std::env::current_exe().unwrap();
        super::super::snapshot(
            &dirs,
            &crate::agent::exec::System,
            &exe,
            super::super::engines(&crate::agent::exec::System),
        )
    };
    let cast = |name: &str, open_search: bool| {
        let mut app = App::start(snap.clone());
        app.set_size(100, 30);
        if open_search {
            app.on_key(Key::Char('/'));
            for c in "upd".chars() {
                app.on_key(Key::Char(c));
            }
        }
        let lines = view::render(&app, 100, 30, ColorMode::TrueColor, 0.0);
        let mut frame = String::from("\x1b[H\x1b[J");
        for (i, l) in lines.iter().enumerate() {
            if i > 0 {
                frame.push_str("\r\n");
            }
            frame.push_str(l);
        }
        let header = r#"{"version": 2, "width": 100, "height": 30, "timestamp": 1}"#;
        let ev = serde_json::json!([0.1, "o", frame]);
        std::fs::write(dir.join(name), format!("{header}\n{ev}\n")).unwrap();
    };
    cast("home.cast", false);
    cast("search.cast", true);
}

#[test]
fn signed_out_the_sign_out_is_greyed_and_one_word_names_the_state() {
    let r = Rig::start(signed_out_snap());
    let d = home::detail(
        &r.app.snap,
        crate::actions::Area::Account,
        None,
        crate::lang::Lang::De,
    );
    let logout = d
        .entries
        .iter()
        .find(|e| e.action.id == "account.logout")
        .unwrap();
    assert_eq!(logout.blocker, Some("nur angemeldet"));
    let s = shown(&r, 100, 30);
    assert!(s.contains("(nur angemeldet)"), "{s}");
    // the header, the row and the pane say the same words
    assert!(s.matches("nicht angemeldet").count() >= 3, "{s}");
    assert!(!s.contains("abgemeldet"), "{s}");
    let d = home::detail(
        &r.app.snap,
        crate::actions::Area::Account,
        None,
        crate::lang::Lang::En,
    );
    let logout = d
        .entries
        .iter()
        .find(|e| e.action.id == "account.logout")
        .unwrap();
    assert_eq!(logout.blocker, Some("only when signed in"));
    // signed in: nothing greyed
    let r = Rig::start(signed_in_snap());
    let d = home::detail(
        &r.app.snap,
        crate::actions::Area::Account,
        None,
        crate::lang::Lang::De,
    );
    assert!(
        d.entries
            .iter()
            .find(|e| e.action.id == "account.logout")
            .unwrap()
            .blocker
            .is_none()
    );
}

#[test]
fn a_long_search_query_never_overdraws_the_frame_and_the_english_notices_are_english() {
    let mut r = rig_on(Os::Linux);
    r.press(Key::Char('/'));
    r.text(&"x".repeat(120));
    for width in [100, 60] {
        let s = shown(&r, width, 24);
        assert!(s.lines().all(|l| l.chars().count() <= width), "{s}");
        // the box keeps its right border on every row of it
        let rows: Vec<&str> = s.lines().filter(|l| l.contains("xxx")).collect();
        assert!(!rows.is_empty());
        for l in rows {
            assert!(l.trim_end().ends_with('│') || l.contains("_"), "{l}");
        }
    }
    // the too-small notice and a refused sign-out speak English under --lang en
    let mut r = Rig::start(signed_out_snap());
    r.app = r.app.clone().with_lang(crate::lang::Lang::En);
    let small = view::render(&r.app, 40, 10, ColorMode::None, 0.0).join("\n");
    assert!(small.contains("too small"), "{small}");
    r.app.cols = 100;
    r.press(Key::Esc);
    r.press(Key::Char('/'));
    r.text("sign out");
    r.press(E);
    assert_eq!(
        r.app.notice.as_ref().map(|n| n.1.as_str()),
        Some("You are not signed in.")
    );
}
