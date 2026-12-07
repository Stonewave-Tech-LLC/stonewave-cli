//! The home page, as data: which areas a computer shows, what each says about itself, what can be done there, and the search over every action.
//!
//! Nothing here draws and nothing here starts a command. The model decides what a key does, [`super::home_view`] draws these facts. Every fact comes
//! from the [`Snapshot`] the menu already reads (files of this user, the plain facts of the sign-in, the last read of the fleet): nothing is made up,
//! and where a fact is not known the page says so instead of guessing.
//!
//! The areas and the actions are the ones of [`crate::actions`]: one list for the menu, the search and `stonewave actions`.

use super::model::{DEFAULT_WAVE, Snapshot};
use super::start::{self, ServerState};
use crate::actions::{ACTIONS, AREAS, Action, Area, Needs, State as ActionState};
use crate::agent::dirs::Os;
use crate::agent::signin::State as SignIn;
use crate::lang::Lang;

/// Under this many columns the home page is one list and the detail opens as a page of its own.
pub const NARROW: usize = 70;

// ------------------------------------------------------------------ which areas a computer shows

fn os_name(os: Os) -> &'static str {
    match os {
        Os::Linux => "linux",
        Os::Mac => "macos",
        Os::Windows => "windows",
    }
}

/// Whether an action exists on this system at all (it may still be "coming").
pub fn on_this_system(a: &Action, os: Os) -> bool {
    a.platforms.iter().any(|p| p.name() == os_name(os))
}

/// The areas this computer shows, in the order of [`AREAS`]. An area with nothing for this system is left out (Apps, Elara and Time on a Linux
/// server); as root only the computer's own area is shown (the agent commands refuse root anyway).
pub fn visible_areas(os: Os, root: bool) -> Vec<Area> {
    if root {
        return vec![Area::ThisComputer];
    }
    AREAS
        .iter()
        .copied()
        .filter(|a| {
            ACTIONS
                .iter()
                .any(|x| x.area == *a && on_this_system(x, os))
        })
        .collect()
}

/// The actions of an area that exist here and work today (an announced "coming" placeholder is not one).
pub fn area_actions(area: Area, os: Os) -> Vec<&'static Action> {
    ACTIONS
        .iter()
        .filter(|a| {
            a.area == area
                && a.state == ActionState::Available
                && a.in_menu
                && on_this_system(a, os)
        })
        .collect()
}

/// The three things the overview points at, from the areas that own them: the company, the fleet, and the program's own update.
const OVERVIEW_IDS: [&str; 3] = [
    "account.company",
    "agents.fleet",
    "this_computer.update_check",
];

pub fn action(id: &str) -> Option<&'static Action> {
    ACTIONS.iter().find(|a| a.id == id)
}

// ------------------------------------------------------------------ a state is a symbol plus a word

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Ok,
    Warn,
    /// Not there, not set up, not signed in: a calm "no".
    Off,
    /// Announced, not built yet.
    Quiet,
    /// Only a word, no symbol.
    Plain,
}

/// A state: a symbol (never colour alone) and a word.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub tone: Tone,
    pub word: String,
}

impl Status {
    fn new(tone: Tone, word: impl Into<String>) -> Status {
        Status {
            tone,
            word: word.into(),
        }
    }

    pub fn symbol(&self) -> &'static str {
        match self.tone {
            Tone::Ok => "●",
            Tone::Warn => "!",
            Tone::Off => "○",
            Tone::Quiet | Tone::Plain => "",
        }
    }

    /// "● angemeldet", "! Update da", "kommt".
    pub fn text(&self) -> String {
        match self.symbol() {
            "" => self.word.clone(),
            s if self.word.is_empty() => s.to_owned(),
            s => format!("{s} {}", self.word),
        }
    }
}

fn pc_status(snap: &Snapshot, lang: Lang) -> Status {
    use crate::pc_status::Brief;
    match snap.pc {
        Some(b) => {
            let tone = match b {
                Brief::Online => Tone::Ok,
                Brief::NotConnected | Brief::StoppedByYou | Brief::NoReport => Tone::Off,
                _ => Tone::Warn,
            };
            Status::new(tone, b.word(lang))
        }
        None => Status::new(Tone::Off, lang.pick("nicht verbunden", "not connected")),
    }
}

fn sign_in_status(snap: &Snapshot, lang: Lang) -> Status {
    match &snap.sign_in {
        SignIn::SignedIn(_) => Status::new(Tone::Ok, lang.pick("angemeldet", "signed in")),
        SignIn::SignedOut => Status::new(Tone::Off, lang.pick("nicht angemeldet", "not signed in")),
        SignIn::Expired(_) => Status::new(Tone::Warn, lang.pick("abgelaufen", "expired")),
        SignIn::NoKeychain => {
            Status::new(Tone::Off, lang.pick("kein Schlüsselbund", "no keychain"))
        }
    }
}

/// The state of an area as the list on the left says it, in a few words.
pub fn status(snap: &Snapshot, area: Area, note: Option<&str>, lang: Lang) -> Status {
    let de = lang == Lang::De;
    match area {
        Area::Overview => Status::new(Tone::Plain, ""),
        Area::Account => sign_in_status(snap, lang),
        Area::ThisComputer => {
            if let Some(n) = note {
                return Status::new(Tone::Warn, n);
            }
            match (snap.os, snap.server) {
                (Os::Windows, ServerState::NotSetUp) => pc_status(snap, lang),
                (Os::Mac, ServerState::NotSetUp) => Status::new(Tone::Plain, "Mac"),
                (_, ServerState::SetUp) => {
                    Status::new(Tone::Ok, lang.pick("eingerichtet", "set up"))
                }
                (_, ServerState::NotSetUp) => {
                    Status::new(Tone::Off, lang.pick("nicht eingerichtet", "not set up"))
                }
                (_, ServerState::Unreadable) => {
                    Status::new(Tone::Warn, lang.pick("braucht root", "needs root"))
                }
            }
        }
        Area::Agents => match snap.agents.len() {
            0 => Status::new(Tone::Off, lang.pick("keiner verbunden", "none connected")),
            n => Status::new(
                Tone::Ok,
                if de {
                    format!("{n} verbunden")
                } else {
                    format!("{n} connected")
                },
            ),
        },
        _ => Status::new(Tone::Quiet, lang.pick("kommt", "coming")),
    }
}

// ------------------------------------------------------------------ the detail of an area

/// One row of the detail: a label and a state or a text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fact {
    pub label: String,
    pub value: Status,
}

/// One thing the person can do here.
#[derive(Debug, Clone, Copy)]
pub struct Entry {
    pub action: &'static Action,
    /// Why it would not work right now (not signed in, not root, no agent), in words of the page; the entry stays visible.
    pub blocker: Option<&'static str>,
}

#[derive(Debug, Clone)]
pub struct Detail {
    /// The line under the title ("Windows-PC · desktop-1").
    pub lead: String,
    pub facts: Vec<Fact>,
    pub entries: Vec<Entry>,
    pub next: Option<String>,
    /// For an area that is only announced: one honest sentence.
    pub coming: Option<&'static str>,
}

fn blocker(a: &Action, snap: &Snapshot, lang: Lang) -> Option<&'static str> {
    // signing out only means something when somebody is signed in
    if a.id == "account.logout" && matches!(snap.sign_in, SignIn::SignedOut | SignIn::NoKeychain) {
        return Some(lang.pick("nur angemeldet", "only when signed in"));
    }
    match a.needs {
        Needs::SignIn if !matches!(snap.sign_in, SignIn::SignedIn(_)) => {
            Some(lang.pick("nach der Anmeldung", "after signing in"))
        }
        Needs::Root if !snap.root => Some(lang.pick("braucht root", "needs root")),
        Needs::AgentKey if snap.agents.is_empty() => {
            Some(lang.pick("braucht einen Agenten", "needs an agent"))
        }
        _ => None,
    }
}

fn entries(
    ids: impl IntoIterator<Item = &'static Action>,
    snap: &Snapshot,
    lang: Lang,
) -> Vec<Entry> {
    ids.into_iter()
        .map(|action| Entry {
            blocker: blocker(action, snap, lang),
            action,
        })
        .collect()
}

fn fact(label: &str, tone: Tone, word: impl Into<String>) -> Fact {
    Fact {
        label: label.to_owned(),
        value: Status::new(tone, word),
    }
}

/// What the computer calls itself ("Windows-PC · desktop-1").
pub fn computer_line(snap: &Snapshot, lang: Lang) -> String {
    let kind = match snap.os {
        Os::Windows => lang.pick("Windows-PC", "Windows PC"),
        Os::Mac => "Mac",
        Os::Linux => lang.pick("Linux-Server", "Linux server"),
    };
    if snap.host.is_empty() {
        kind.to_owned()
    } else {
        format!("{kind} · {}", snap.host)
    }
}

/// Why this area has nothing yet, in one honest sentence. `None` for an area that works.
pub fn coming_sentence(area: Area, lang: Lang) -> Option<&'static str> {
    Some(match area {
        Area::Wave => lang.pick(
            "Kurzaktionen für Wave kommen noch. Bis dahin öffnest du Wave im Browser.",
            "Quick actions for Wave are not here yet. Until then, open Wave in the browser.",
        ),
        Area::Apps => lang.pick(
            "Hier siehst du bald, welche Stonewave-Apps auf diesem Computer sind und ob es Updates gibt. Das gibt es noch nicht.",
            "Soon you will see which Stonewave apps are on this computer and whether there are updates. This does not exist yet.",
        ),
        Area::Elara => lang.pick(
            "Elara aus dem Terminal zu fragen kommt noch. Das gibt es noch nicht.",
            "Asking Elara from the terminal is coming. It does not exist yet.",
        ),
        Area::Time => lang.pick(
            "Die Termine von Time im Terminal zu zeigen kommt noch. Das gibt es noch nicht.",
            "Showing your schedule from Time in the terminal is coming. It does not exist yet.",
        ),
        Area::Connections => lang.pick(
            "Verbundene Dienste hier zu verwalten kommt noch. Das gibt es noch nicht.",
            "Managing connected services here is coming. It does not exist yet.",
        ),
        _ => return None,
    })
}

/// Where "In Wave öffnen" goes: the address of the sign-in, else the one this computer knows (`STONEWAVE_WAVE_URL` or an agent's), else the
/// default the wizard proposes too.
pub fn wave_url(snap: &Snapshot) -> String {
    match &snap.sign_in {
        SignIn::SignedIn(i) | SignIn::Expired(i) if !i.wave.is_empty() => i.wave.clone(),
        _ => snap
            .wave_hint
            .clone()
            .filter(|u| !u.is_empty())
            .unwrap_or_else(|| DEFAULT_WAVE.to_owned()),
    }
}

/// The next step, when one is clear; otherwise nothing (a quiet page stays quiet).
fn next_step(snap: &Snapshot, area: Area, lang: Lang) -> Option<String> {
    let signed_out = matches!(snap.sign_in, SignIn::SignedOut | SignIn::Expired(_));
    let engine_found = snap.engines.iter().any(|e| e.found);
    let s = match area {
        Area::Account if signed_out => lang.pick(
            "Anmelden: Enter öffnet den Browser",
            "Sign in: Enter opens the browser",
        ),
        Area::Agents if snap.agents.is_empty() && engine_found => lang.pick(
            "Einen Agenten mit Wave verbinden",
            "Connect an agent to Wave",
        ),
        Area::ThisComputer
            if snap.os == Os::Windows
                && snap
                    .pc
                    .is_none_or(|b| b == crate::pc_status::Brief::NotConnected) =>
        {
            lang.pick("Diesen PC mit Wave verbinden", "Connect this PC to Wave")
        }
        Area::Overview if signed_out && !snap.root => {
            lang.pick("Melde dich an (Bereich Konto)", "Sign in (area Account)")
        }
        Area::Overview if snap.agents.is_empty() && engine_found => lang.pick(
            "Einen Agenten verbinden (Bereich Agenten)",
            "Connect an agent (area Agents)",
        ),
        _ => return None,
    };
    Some(s.to_owned())
}

fn station_word(a: &super::model::AgentRow, lang: Lang) -> Status {
    if a.running && a.paused {
        Status::new(Tone::Warn, lang.pick("läuft, pausiert", "running, paused"))
    } else if a.running {
        Status::new(Tone::Ok, lang.pick("Station läuft", "station running"))
    } else if a.paused {
        Status::new(Tone::Warn, lang.pick("pausiert", "paused"))
    } else {
        Status::new(Tone::Off, lang.pick("Station aus", "station off"))
    }
}

/// Everything the right-hand side (or the detail page) says about an area.
pub fn detail(snap: &Snapshot, area: Area, note: Option<&str>, lang: Lang) -> Detail {
    let de = lang == Lang::De;
    let acts = area_actions(area, snap.os);
    let mut d = Detail {
        lead: String::new(),
        facts: Vec::new(),
        entries: entries(acts.iter().copied(), snap, lang),
        next: next_step(snap, area, lang),
        coming: coming_sentence(area, lang),
    };
    match area {
        Area::Overview => {
            d.lead = lang
                .pick("So steht es gerade.", "How things stand right now.")
                .to_owned();
            let acct = sign_in_status(snap, lang);
            let who = match &snap.sign_in {
                SignIn::SignedIn(i) => format!("{} · {}", acct.word, i.company),
                _ => acct.word.clone(),
            };
            d.facts
                .push(fact(area_label(Area::Account, lang), acct.tone, who));
            let comp = status(snap, Area::ThisComputer, note, lang);
            d.facts.push(fact(
                area_label(Area::ThisComputer, lang),
                comp.tone,
                if comp.tone == Tone::Plain {
                    computer_line(snap, lang)
                } else {
                    format!("{} · {}", computer_line(snap, lang), comp.word)
                },
            ));
            if !snap.root {
                let n = snap.agents.len();
                let running = snap.agents.iter().any(|a| a.running);
                let mut word = start::summary(start::Area::Agents, snap, None, lang);
                if n == 0 && !engine_names(snap).is_empty() {
                    word = format!("{word} · {}", engine_names(snap));
                }
                d.facts.push(fact(
                    area_label(Area::Agents, lang),
                    if running {
                        Tone::Ok
                    } else if n > 0 {
                        Tone::Plain
                    } else {
                        Tone::Off
                    },
                    word,
                ));
                if matches!(snap.sign_in, SignIn::SignedIn(_)) {
                    d.facts.push(fact(
                        lang.pick("Flotte", "Fleet"),
                        Tone::Plain,
                        start::summary(start::Area::Fleet, snap, None, lang),
                    ));
                }
            }
            d.facts.push(fact(
                lang.pick("Programm", "Program"),
                Tone::Plain,
                format!("Version {}", crate::VERSION),
            ));
            d.entries = entries(
                OVERVIEW_IDS
                    .iter()
                    .filter_map(|id| action(id))
                    .filter(|a| on_this_system(a, snap.os)),
                snap,
                lang,
            );
        }
        Area::Account => {
            d.facts.push(fact(
                lang.pick("Anmeldung", "Sign-in"),
                sign_in_status(snap, lang).tone,
                sign_in_status(snap, lang).word,
            ));
            match &snap.sign_in {
                SignIn::SignedIn(i) | SignIn::Expired(i) => {
                    d.lead = i.person.clone();
                    d.facts.push(fact(
                        lang.pick("Firma", "Company"),
                        Tone::Plain,
                        i.company.clone(),
                    ));
                }
                SignIn::NoKeychain => {
                    d.lead = lang
                        .pick(
                            "Dieser Computer hat keinen Schlüsselbund, darum bleibt eine Anmeldung hier nicht erhalten.",
                            "This computer has no keychain, so a sign-in cannot be kept here.",
                        )
                        .to_owned();
                }
                SignIn::SignedOut => {
                    d.lead = lang
                        .pick(
                            "Mit deinem Konto siehst du Firma und Flotte.",
                            "With your account you see the company and the fleet.",
                        )
                        .to_owned();
                }
            }
        }
        Area::ThisComputer => {
            d.lead = computer_line(snap, lang);
            match (snap.os, snap.server) {
                (Os::Windows, ServerState::NotSetUp) => {
                    let s = pc_status(snap, lang);
                    d.facts.push(fact("Wave", s.tone, s.word));
                }
                (Os::Mac, ServerState::NotSetUp) => {
                    d.facts.push(fact(
                        lang.pick("Rolle", "Role"),
                        Tone::Plain,
                        lang.pick("kein Server", "not a server"),
                    ));
                }
                _ => {
                    let s = status(snap, area, None, lang);
                    d.facts
                        .push(fact(lang.pick("Einrichtung", "Setup"), s.tone, s.word));
                }
            }
            if let Some(n) = note {
                d.facts.push(fact(
                    lang.pick("Letzte Prüfung", "Last check"),
                    Tone::Warn,
                    n,
                ));
            }
            d.facts.push(fact(
                lang.pick("Programm", "Program"),
                Tone::Plain,
                format!("Version {}", crate::VERSION),
            ));
        }
        Area::Agents => {
            let n = snap.agents.len();
            d.lead = match (n, de) {
                (0, true) => "Noch kein Agent auf diesem Computer verbunden.".to_owned(),
                (0, false) => "No agent is connected on this computer yet.".to_owned(),
                (n, true) => format!("{n} Agenten auf diesem Computer."),
                (n, false) => format!("{n} agents on this computer."),
            };
            for a in snap.agents.iter().take(4) {
                let s = station_word(a, lang);
                d.facts.push(fact(&a.name, s.tone, s.word));
            }
            if n > 4 {
                d.facts.push(fact(
                    "…",
                    Tone::Plain,
                    if de {
                        format!("und {} weitere", n - 4)
                    } else {
                        format!("and {} more", n - 4)
                    },
                ));
            }
            let found = engine_names(snap);
            d.facts.push(fact(
                lang.pick("Coding-Agenten", "Coding agents"),
                if found.is_empty() {
                    Tone::Off
                } else {
                    Tone::Plain
                },
                if found.is_empty() {
                    lang.pick("keiner gefunden", "none found").to_owned()
                } else {
                    found
                },
            ));
        }
        _ => {
            if let Some(s) = d.coming {
                d.lead = s.to_owned();
            }
            d.entries.clear();
        }
    }
    d
}

fn area_label(area: Area, lang: Lang) -> &'static str {
    area.label(lang)
}

/// The coding agents found on this computer, as "Claude Code, Codex".
fn engine_names(snap: &Snapshot) -> String {
    snap.engines
        .iter()
        .filter(|e| e.found)
        .map(|e| e.engine.label())
        .collect::<Vec<_>>()
        .join(", ")
}

// ------------------------------------------------------------------ the search

/// One action that matches what was typed, with the places that matched (per character of the label and of the command) for highlighting.
#[derive(Debug, Clone)]
pub struct Hit {
    pub action: &'static Action,
    pub label: Vec<bool>,
    pub command: Vec<bool>,
}

#[derive(Clone, Copy)]
enum Fold {
    /// ä → a: finds "prufen" for "prüfen".
    Strip,
    /// ä → ae: finds "pruefen" for "prüfen".
    Expand,
}

/// The characters of `s` folded to lower case without umlauts, and for each folded character the index of the character it came from.
fn fold(s: &str, how: Fold) -> (Vec<char>, Vec<usize>) {
    let mut out = Vec::new();
    let mut from = Vec::new();
    for (i, c) in s.chars().enumerate() {
        let lower: Vec<char> = c.to_lowercase().collect();
        for l in lower {
            let mapped: &[char] = match (l, how) {
                ('ä', Fold::Strip) => &['a'],
                ('ö', Fold::Strip) => &['o'],
                ('ü', Fold::Strip) => &['u'],
                ('ä', Fold::Expand) => &['a', 'e'],
                ('ö', Fold::Expand) => &['o', 'e'],
                ('ü', Fold::Expand) => &['u', 'e'],
                ('ß', _) => &['s', 's'],
                ('é' | 'è' | 'ê', _) => &['e'],
                ('á' | 'à' | 'â', _) => &['a'],
                _ => &[],
            };
            if mapped.is_empty() {
                out.push(l);
                from.push(i);
            } else {
                for m in mapped {
                    out.push(*m);
                    from.push(i);
                }
            }
        }
    }
    (out, from)
}

/// Which characters of `text` the query matches (a plain, case-insensitive substring; umlauts match with and without their spelled-out form).
/// All false when nothing matches; use [`matches`] to ask whether anything did.
pub fn mark(text: &str, query: &str) -> Vec<bool> {
    let n = text.chars().count();
    let mut marked = vec![false; n];
    if query.chars().all(char::is_whitespace) {
        return marked;
    }
    for how in [Fold::Strip, Fold::Expand] {
        let (t, from) = fold(text, how);
        let (q, _) = fold(query.trim(), how);
        if q.is_empty() || q.len() > t.len() {
            continue;
        }
        let mut i = 0;
        while i + q.len() <= t.len() {
            if t[i..i + q.len()] == q[..] {
                for f in &from[i..i + q.len()] {
                    marked[*f] = true;
                }
                i += q.len();
            } else {
                i += 1;
            }
        }
    }
    marked
}

pub fn matches(text: &str, query: &str) -> bool {
    mark(text, query).iter().any(|m| *m)
}

/// The actions the query finds: by the German or the English label, or by the command. The areas and systems of this computer only (an
/// announced "coming" action is found too, so that the page that says "kommt" can be opened). An empty query finds all of them.
pub fn search(snap: &Snapshot, query: &str, lang: Lang) -> Vec<Hit> {
    let areas = visible_areas(snap.os, snap.root);
    let all = query.trim().is_empty();
    ACTIONS
        .iter()
        .filter(|a| areas.contains(&a.area) && a.in_menu && on_this_system(a, snap.os))
        .filter_map(|a| {
            let command = if a.argv.is_empty() {
                String::new()
            } else {
                a.command_line()
            };
            let label = a.label(lang);
            let hit =
                all || matches(a.de, query) || matches(a.en, query) || matches(&command, query);
            hit.then(|| Hit {
                action: a,
                label: mark(label, query),
                command: mark(&command, query),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn umlauts_match_with_and_without_their_spelled_out_form() {
        assert!(matches("Diesen Computer prüfen", "prüfen"));
        assert!(matches("Diesen Computer prüfen", "PRÜF"));
        assert!(matches("Diesen Computer prüfen", "pruefen"));
        assert!(matches("Diesen Computer prüfen", "prufen"));
        assert!(matches("Weck-Station: Zustand zeigen", "zustand"));
        assert!(!matches("Diesen Computer prüfen", "update"));
        assert!(!matches("Agenten", ""));
    }

    #[test]
    fn the_marks_land_on_the_characters_of_the_original_text() {
        // "pruefen" matches "prüfen": the whole word is marked, not one character too many
        let m = mark("prüfen", "pruefen");
        assert_eq!(m, vec![true; 6]);
        let m = mark("Nach Updates suchen", "upd");
        let hit: String = "Nach Updates suchen"
            .chars()
            .zip(&m)
            .filter(|(_, b)| **b)
            .map(|(c, _)| c)
            .collect();
        assert_eq!(hit, "Upd");
    }
}
