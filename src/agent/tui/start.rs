//! The start page: the six areas and the short summary on the right of each. The full screen and `stonewave --plain` both read the
//! rows from here, so they show the same areas with the same words (German; English only for `--plain --lang en`).
//!
//! The summaries are cheap: they come from the [`Snapshot`] (files of this user, no network, no root), so the menu can read them again
//! every few seconds. Where a summary would need a sign-in it says "nicht angemeldet".

use super::model::Snapshot;
use crate::agent::dirs::Os;
use crate::agent::menu::Lang;
use crate::agent::signin::{FleetState, State};
use crate::agent::words as w;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Area {
    Agents,
    Server,
    Company,
    Fleet,
    SignIn,
    Tool,
}

/// The order of the start page.
pub const AREAS: [Area; 6] = [
    Area::Agents,
    Area::Server,
    Area::Company,
    Area::Fleet,
    Area::SignIn,
    Area::Tool,
];

/// What a root session sees: only the server area.
pub const ROOT_AREAS: [Area; 1] = [Area::Server];

/// The sentence for a computer that is not a Linux server (the one `doctor`, `status` and `server …` print there), or `None` on Linux and on a
/// Windows PC: a PC has a server area of its own (connect, check, state), so it has no calm sentence there. It comes from `platform`, so the
/// menu and the commands never say it differently.
pub fn not_a_server(os: Os) -> Option<&'static str> {
    match os {
        Os::Linux | Os::Windows => None,
        Os::Mac => crate::platform::Os::Mac.message(),
    }
}

/// When a command says "not here" without a sentence of its own.
pub fn not_a_server_fallback() -> &'static str {
    crate::platform::Os::Other(String::new())
        .message()
        .unwrap_or_default()
}

/// What the setup state of this machine says without asking for root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerState {
    NotSetUp,
    SetUp,
    /// The state folder is there but this user may not read it.
    Unreadable,
}

impl Area {
    pub fn label(self, lang: Lang) -> &'static str {
        match (self, lang) {
            (Area::Agents, Lang::De) => w::AREA_AGENTS,
            (Area::Agents, Lang::En) => "Agents",
            (Area::Server, _) => w::AREA_SERVER,
            (Area::Company, Lang::De) => w::AREA_COMPANY,
            (Area::Company, Lang::En) => "Company",
            (Area::Fleet, Lang::De) => w::AREA_FLEET,
            (Area::Fleet, Lang::En) => "Fleet",
            (Area::SignIn, Lang::De) => w::AREA_SIGN_IN,
            (Area::SignIn, Lang::En) => "Sign in",
            (Area::Tool, Lang::De) => w::AREA_TOOL,
            (Area::Tool, Lang::En) => "Tool",
        }
    }
}

/// The summary on the right of an area. `server_note` is what the last check in this menu found (for example "1 Warnung").
pub fn summary(area: Area, s: &Snapshot, server_note: Option<&str>, lang: Lang) -> String {
    let de = lang == Lang::De;
    match area {
        Area::Agents => {
            let n = s.agents.len();
            let running = s.agents.iter().any(|a| a.running);
            let base = match (n, de) {
                (0, true) => "noch keiner verbunden".to_owned(),
                (0, false) => "none connected yet".to_owned(),
                (n, true) => format!("{n} verbunden"),
                (n, false) => format!("{n} connected"),
            };
            if running {
                format!(
                    "{base} · {}",
                    if de {
                        "Station läuft"
                    } else {
                        "station running"
                    }
                )
            } else {
                base
            }
        }
        Area::Server => {
            let state = match (s.server, de) {
                (ServerState::NotSetUp, true) => "nicht eingerichtet",
                (ServerState::NotSetUp, false) => "not set up",
                (ServerState::SetUp, true) => "eingerichtet",
                (ServerState::SetUp, false) => "set up",
                (ServerState::Unreadable, true) => "Zustand braucht root",
                (ServerState::Unreadable, false) => "state needs root",
            };
            let host = if de {
                "dieser Rechner"
            } else {
                "this computer"
            };
            // A PC or a Mac is not a server: it says what it is instead of "not set up". A server that was set up anyway (or whose
            // state needs root) keeps the state, so nothing true is hidden.
            let state = desktop_kind(s, de).unwrap_or(state);
            // a PC says whether it is online in Wave (read from its files, no program is started)
            let state = match (s.os, s.server, s.pc) {
                (Os::Windows, ServerState::NotSetUp, Some(pc)) => {
                    format!("{state} · {}", pc.word(lang))
                }
                _ => state.to_owned(),
            };
            match server_note {
                Some(n) => format!("{host} · {state} · {n}"),
                None => format!("{host} · {state}"),
            }
        }
        Area::Company => match &s.sign_in {
            State::SignedIn(i) => i.company.clone(),
            _ => signed_out(s, de),
        },
        Area::Fleet => match &s.sign_in {
            State::SignedIn(_) => fleet_summary(&s.fleet, de),
            _ => signed_out(s, de),
        },
        Area::SignIn => match &s.sign_in {
            State::SignedIn(i) => i.person.clone(),
            _ => signed_out(s, de),
        },
        Area::Tool => format!("Version {}", crate::VERSION),
    }
}

/// What a computer without a server setup calls itself: only Windows and macOS, and only while the state says "not set up".
/// The platform comes from the snapshot (`Snapshot::os`), not from the build, so a test can ask for each of the three.
fn desktop_kind(s: &Snapshot, de: bool) -> Option<&'static str> {
    if s.server != ServerState::NotSetUp {
        return None;
    }
    match (s.os, de) {
        (Os::Windows, true) => Some("Windows-PC"),
        (Os::Windows, false) => Some("Windows PC"),
        (Os::Mac, _) => Some("Mac"),
        (Os::Linux, _) => None,
    }
}

/// The fleet's line: how many agents, how many active, how many approvals open; or why there is none.
fn fleet_summary(f: &FleetState, de: bool) -> String {
    match (f, de) {
        (FleetState::Loaded(v), _) => v.summary(de),
        // not read yet (the plain page never reads): the typed command is the way
        (FleetState::Unknown, _) => "stonewave fleet".to_owned(),
        (FleetState::Unavailable, true) => w::FLEET_NOT_YET_SHORT.to_owned(),
        (FleetState::Unavailable, false) => "not available yet".to_owned(),
        (FleetState::Failed(_), true) => "gerade nicht lesbar".to_owned(),
        (FleetState::Failed(_), false) => "cannot be read right now".to_owned(),
    }
}

/// What the sign-in areas say when nobody is signed in.
fn signed_out(s: &Snapshot, de: bool) -> String {
    match (&s.sign_in, de) {
        (State::NoKeychain, true) => "kein Schlüsselbund".to_owned(),
        (State::NoKeychain, false) => "no keychain".to_owned(),
        (State::Expired(_), true) => w::SIGN_IN_EXPIRED.to_owned(),
        (State::Expired(_), false) => "sign-in expired".to_owned(),
        (_, true) => w::NOT_SIGNED_IN.to_owned(),
        (_, false) => "not signed in".to_owned(),
    }
}

/// The line under the banner: whether somebody is signed in, and the words for it (German, or English for `--plain --lang en`).
pub fn status_line(s: &Snapshot, lang: Lang) -> (bool, String) {
    let de = lang == Lang::De;
    match &s.sign_in {
        State::SignedIn(i) => (
            true,
            format!(
                "{} · {}",
                if de { w::SIGNED_IN } else { "signed in" },
                i.company
            ),
        ),
        State::Expired(_) => (
            false,
            if de {
                format!("nicht angemeldet · {}", w::SIGN_IN_EXPIRED)
            } else {
                "not signed in · sign-in expired".to_owned()
            },
        ),
        State::NoKeychain => (
            false,
            if de {
                format!("{} · kein Schlüsselbund", w::NOT_SIGNED_IN)
            } else {
                "not signed in · no keychain".to_owned()
            },
        ),
        State::SignedOut => (
            false,
            if de {
                w::NOT_SIGNED_IN.to_owned()
            } else {
                "not signed in".to_owned()
            },
        ),
    }
}

/// How many warnings and failures the "Prüfen" report has, as a short note for the start page.
pub fn count_note(warn: usize, bad: usize) -> Option<String> {
    match (warn, bad) {
        (0, 0) => None,
        (w, 0) => Some(format!(
            "{w} {}",
            if w == 1 { "Warnung" } else { "Warnungen" }
        )),
        (0, b) => Some(format!(
            "{b} {}",
            if b == 1 { "Problem" } else { "Probleme" }
        )),
        (w, b) => Some(format!(
            "{b} {}, {w} {}",
            if b == 1 { "Problem" } else { "Probleme" },
            if w == 1 { "Warnung" } else { "Warnungen" }
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::count_note;

    #[test]
    fn the_note_counts_in_proper_german() {
        assert_eq!(count_note(0, 0), None);
        assert_eq!(count_note(1, 0).as_deref(), Some("1 Warnung"));
        assert_eq!(count_note(2, 0).as_deref(), Some("2 Warnungen"));
        assert_eq!(count_note(0, 1).as_deref(), Some("1 Problem"));
        assert_eq!(count_note(1, 2).as_deref(), Some("2 Probleme, 1 Warnung"));
        assert_eq!(count_note(3, 1).as_deref(), Some("1 Problem, 3 Warnungen"));
    }
}
