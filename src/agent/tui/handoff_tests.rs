//! Elara behind the preview switch: the arrow fills, another program gets the terminal, and however it ends the menu is where it was left,
//! with Elara chosen.

use super::super::handoff::{self, Ended};
use super::super::view;
use super::home_tests::strip;
use super::*;
use crate::actions::Area as A;
use crate::style::ColorMode;

const E: Key = Key::Enter;

/// Stands in for the other program: this test binary itself, told how to end. In a normal run it does nothing.
#[test]
fn the_other_program() {
    let Some(mode) =
        std::env::args().find_map(|a| a.strip_prefix("child-ends:").map(str::to_owned))
    else {
        return;
    };
    match mode.as_str() {
        "fine" => {}
        // what a Rust program that panicked ends with
        "crash" => std::process::exit(101),
        "ctrl-c" => {
            #[cfg(windows)]
            std::process::exit(0xC000_013A_u32.cast_signed());
            #[cfg(unix)]
            // SAFETY: raising a signal in this process has no preconditions.
            unsafe {
                libc::raise(libc::SIGINT);
            }
        }
        other => panic!("unknown mode {other}"),
    }
}

/// How the stand-in ends when really started and waited for.
pub(super) fn really_ends(mode: &str) -> Ended {
    let args = [
        "--exact",
        "agent::tui::tests::handoff_tests::the_other_program",
        "--quiet",
        "--skip",
        &format!("child-ends:{mode}"),
    ]
    .map(str::to_owned);
    handoff::run(&std::env::current_exe().unwrap(), &args)
}

fn menu(os: Os, preview: bool) -> Rig {
    let mut r = Rig::start(Snapshot {
        os,
        ..signed_in_snap()
    });
    r.app.preview = preview;
    r.app.set_size(100, 30);
    r
}

fn elara_row(r: &Rig) -> usize {
    r.app
        .home_areas()
        .iter()
        .position(|a| *a == A::Elara)
        .unwrap()
}

fn go_to_elara(r: &mut Rig) {
    for _ in 0..elara_row(r) {
        r.press(Key::Down);
    }
}

fn shown(r: &Rig, w: usize, h: usize) -> String {
    view::render(&r.app, w, h, ColorMode::None, 0.0)
        .iter()
        .map(|l| strip(l))
        .collect::<Vec<_>>()
        .join("\n")
}

fn on_elara(r: &Rig) -> bool {
    matches!(r.app.top(), Screen::Start { cursor, .. } if *cursor == elara_row(r))
}

#[test]
fn a_program_that_ends_fine_crashes_or_gets_ctrl_c_is_told_apart() {
    assert_eq!(really_ends("fine"), Ended::Fine);
    assert_eq!(really_ends("crash"), Ended::Failed(Some(101)));
    assert_eq!(really_ends("ctrl-c"), Ended::Interrupted);
    let gone = std::env::current_exe().unwrap().with_extension("gone");
    assert_eq!(handoff::run(&gone, &[]), Ended::NotStarted);
}

#[test]
fn without_the_switch_elara_is_still_only_announced() {
    let mut r = menu(Os::Windows, false);
    go_to_elara(&mut r);
    assert!(shown(&r, 100, 30).contains("kommt"));
    r.press(E);
    assert!(matches!(r.app.top(), Screen::Area { area: A::Elara, .. }));
    assert_eq!(r.app.loading, None);
    assert!(shown(&r, 100, 30).contains("Das gibt es noch nicht"));
}

#[test]
fn with_the_switch_the_page_has_an_arrow_and_enter_starts_it_filling() {
    let mut r = menu(Os::Windows, true);
    go_to_elara(&mut r);
    let page = shown(&r, 100, 30);
    // the row in the list still says what is true for everyone
    for text in ["kommt", "Elara im Terminal", "Enter   Starten"] {
        assert!(page.contains(text), "{text}: {page}");
    }
    let coloured = view::render(&r.app, 100, 30, ColorMode::TrueColor, 0.0).join("\n");
    assert!(coloured.contains('▀'), "the arrow is drawn");
    assert!(!page.contains('▀'), "and not without colour");
    r.press(E);
    assert_eq!(r.app.loading, Some(0.0));
    assert!(shown(&r, 100, 30).contains("lädt"));
    // only Esc does something while it fills
    r.press(Key::Down);
    r.press(E);
    assert!(on_elara(&r) && r.app.loading.is_some());
    r.press(Key::Esc);
    assert_eq!(r.app.loading, None);
    assert!(on_elara(&r));
}

#[test]
fn a_narrow_window_and_the_search_lead_to_the_same_arrow() {
    let mut r = menu(Os::Windows, true);
    r.app.set_size(60, 30);
    go_to_elara(&mut r);
    r.press(E);
    assert!(matches!(r.app.top(), Screen::Detail { area: A::Elara, .. }));
    assert!(shown(&r, 60, 30).contains("Enter   Starten"));
    r.press(E);
    assert_eq!(r.app.loading, Some(0.0));

    let mut r = menu(Os::Windows, true);
    r.press(Key::Char('/'));
    r.text("elara");
    r.press(E);
    assert!(on_elara(&r), "{:?}", r.app.top());
    assert_eq!(r.app.loading, None);
}

/// Runs the menu's own loop: Down to Elara, `keys`, then Ctrl-C when everything has had its time (it ends the menu and leaves the page).
fn run_menu(r: &mut Rig, mode: ColorMode, keys: &[(u64, Key)]) -> TimedTerm {
    let mut all: Vec<(u64, Key)> = (0..elara_row(r)).map(|_| (0, Key::Down)).collect();
    all.extend_from_slice(keys);
    all.push((900, Key::CtrlC));
    let mut term = TimedTerm::new(&all);
    let timing = super::super::Timing {
        load: Duration::from_millis(200),
        ready: Duration::from_millis(100),
        ..long_clocks()
    };
    super::super::run_loop_timed(&mut r.app, &mut r.world, &mut term, mode, false, timing);
    term
}

#[test]
fn after_every_kind_of_ending_the_menu_is_back_with_elara_chosen() {
    for (mode, line) in [
        ("fine", None),
        ("ctrl-c", None),
        (
            "crash",
            Some("Elara ist unerwartet beendet worden (Code 101)."),
        ),
    ] {
        let mut r = menu(Os::Windows, true);
        r.world.hand_ends = Some(mode);
        let term = run_menu(&mut r, ColorMode::TrueColor, &[(20, E)]);
        assert_eq!(r.world.handed.len(), 1, "{mode}");
        let args = &r.world.handed[0];
        assert_eq!(
            args.first().map(String::as_str),
            Some("--from-menu"),
            "{args:?}"
        );
        assert_eq!(args.len(), 4);
        assert!(on_elara(&r), "{mode}: {:?}", r.app.top());
        assert_eq!(r.app.loading, None);
        assert_eq!(
            r.app.notice.as_ref().map(|(_, t)| t.as_str()),
            line,
            "{mode}"
        );
        // only what a failed program had to say waits for Enter
        assert_eq!(term.pauses, [mode == "crash"], "{mode}");
        assert!(
            term.said(0, END, "lädt") && term.said(0, END, "bereit"),
            "{mode}"
        );
    }
}

#[test]
fn without_colour_no_arrow_is_passed_on_and_esc_starts_nothing() {
    let mut r = menu(Os::Windows, true);
    r.world.hand_ends = Some("fine");
    run_menu(&mut r, ColorMode::None, &[(20, E)]);
    assert_eq!(r.world.handed, [Vec::<String>::new()]);

    let mut r = menu(Os::Windows, true);
    run_menu(&mut r, ColorMode::TrueColor, &[(20, E), (80, Key::Esc)]);
    assert!(r.world.handed.is_empty());
    assert!(on_elara(&r));
}
