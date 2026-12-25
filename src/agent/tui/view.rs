//! How each screen of the menu looks: the model in, lines out. Text is German (the people who use the menu read it), the palette is the
//! banner's. Every line is clipped to the width of the terminal before it is coloured, so nothing wraps by accident.

use crate::agent::dirs::Os;
use crate::agent::engine::Engine;
use crate::agent::key::is_invisible;
use crate::agent::words;
use crate::banner;
use crate::style::{ColorMode, pal};
use crate::ui::{MARGIN, wave_spinner};

use super::model::AccountState;
use super::model::{
    Add, AddStep, AgentRow, App, AreaItem, Confirm, Kind, Level, Mode, Screen, Snapshot, Step,
    WAYS, Wizard, agent_actions, connect_engines, engine_choosable, engine_note, engine_rows,
    install_hint, kinds, server_entries,
};
use super::report::{Mark, Report};
use super::service::{self, ServiceState};
use super::start::Area;
use crate::agent::menu::Lang;
use crate::agent::signin::{FleetState, State, agent_line};

/// Below this the menu does not draw (it says so instead).
pub const MIN_WIDTH: usize = 50;
pub const MIN_HEIGHT: usize = 16;

// ------------------------------------------------------------------ small helpers

/// Cuts a plain text to `n` columns, with an ellipsis.
pub fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(n.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Words of a text broken into lines of at most `n` columns.
pub fn wrap(text: &str, n: usize) -> Vec<String> {
    let n = n.max(8);
    let mut lines = Vec::new();
    for para in text.split('\n') {
        let mut cur = String::new();
        for word in para.split_whitespace() {
            let mut word = word.to_owned();
            while word.chars().count() > n {
                if !cur.is_empty() {
                    lines.push(std::mem::take(&mut cur));
                }
                let head: String = word.chars().take(n).collect();
                lines.push(head);
                word = word.chars().skip(n).collect();
            }
            if cur.is_empty() {
                cur = word;
            } else if cur.chars().count() + 1 + word.chars().count() <= n {
                cur.push(' ');
                cur.push_str(&word);
            } else {
                lines.push(std::mem::replace(&mut cur, word));
            }
        }
        lines.push(cur);
    }
    lines
}

struct P {
    m: ColorMode,
    /// Columns a line of content may use (after the margin).
    w: usize,
}

impl P {
    fn heading(&self, s: &str) -> String {
        format!(
            "{} {}",
            self.m.fg(pal::CYAN, "●"),
            self.m.bold(&clip(s, self.w - 2))
        )
    }

    fn grey(&self, s: &str) -> String {
        self.m.fg(pal::GREY, &clip(s, self.w))
    }

    fn dim(&self, s: &str) -> String {
        self.m.fg(pal::DIM, &clip(s, self.w))
    }

    fn plain(&self, s: &str) -> String {
        clip(s, self.w)
    }

    fn level(&self, l: Level, s: &str) -> String {
        let (mark, c) = match l {
            Level::Ok => ("✓", pal::GREEN),
            Level::Warn => ("◆", pal::AMBER),
            Level::Bad => ("✗", pal::RED),
        };
        format!("{} {}", self.m.fg_bold(c, mark), clip(s, self.w - 2))
    }

    /// A row of a list; `on` marks the cursor.
    fn row(&self, on: bool, text: &str) -> String {
        if on {
            format!(
                "{} {}",
                self.m.fg_bold(pal::CYAN, "›"),
                self.m.fg_bold(pal::CYAN, &clip(text, self.w - 2))
            )
        } else {
            format!("  {}", clip(text, self.w - 2))
        }
    }

    fn row_off(&self, text: &str) -> String {
        format!("  {}", self.m.fg(pal::DIM, &clip(text, self.w - 2)))
    }

    fn paragraph(&self, text: &str) -> Vec<String> {
        wrap(text, self.w).iter().map(|l| self.plain(l)).collect()
    }

    fn note(&self, text: &str) -> Vec<String> {
        wrap(text, self.w).iter().map(|l| self.grey(l)).collect()
    }

    /// A text field: the label, then the text with a block at the cursor when the field has the focus.
    fn field(&self, label: &str, input: &super::model::Input, focus: bool) -> String {
        let label_w = label.chars().count() + 2;
        let room = self.w.saturating_sub(label_w + 1).max(8);
        // show the end of a long text, where the cursor is
        let chars = input.chars();
        let start = (input.cursor + 1).saturating_sub(room);
        let shown: Vec<char> = chars.iter().skip(start).take(room).copied().collect();
        let cur = input.cursor - start;
        let mut text = String::new();
        for (i, c) in shown.iter().enumerate() {
            if focus && i == cur {
                text.push_str(&self.reverse(&c.to_string()));
            } else {
                text.push(*c);
            }
        }
        if focus && cur >= shown.len() {
            text.push_str(&self.reverse(" "));
        }
        let label = if focus {
            self.m.fg_bold(pal::CYAN, label)
        } else {
            self.m.fg(pal::GREY, label)
        };
        format!("{label}  {text}")
    }

    fn reverse(&self, s: &str) -> String {
        if self.m == ColorMode::None {
            format!("[{s}]")
        } else {
            format!("\x1b[7m{s}\x1b[27m")
        }
    }

    fn kv(&self, label: &str, value: &str) -> String {
        let pad = " ".repeat(12usize.saturating_sub(label.chars().count()));
        format!(
            "{}{pad}{}",
            self.m.fg(pal::GREY, label),
            clip(value, self.w.saturating_sub(12))
        )
    }
}

// ------------------------------------------------------------------ what is shown about an agent

fn key_text(a: &AgentRow) -> String {
    use super::model::KeyState;
    match &a.key {
        KeyState::File => words::KEY_FILE.into(),
        KeyState::FileMissing => words::KEY_FILE_MISSING.into(),
        KeyState::Env { name, set_here } => {
            format!(
                "Umgebung {name}{}",
                if *set_here {
                    ""
                } else {
                    " (hier nicht gesetzt)"
                }
            )
        }
    }
}

fn station_text(a: &AgentRow) -> &'static str {
    if a.running {
        if a.paused {
            "läuft, pausiert"
        } else {
            "läuft"
        }
    } else if a.paused {
        words::STATION_PAUSED
    } else if matches!(a.service, ServiceState::Installed { active: true }) {
        "Dienst aktiv"
    } else if a.profile.is_some() {
        "gestoppt"
    } else {
        words::NO_STATION
    }
}

fn engine_label(name: &str) -> String {
    Engine::parse(name).map_or_else(|| name.to_owned(), |e| e.label().to_owned())
}

/// The text of the Status screen.
pub fn status_lines(s: &Snapshot) -> Vec<String> {
    let mut o = vec![
        format!("Stonewave {} · {}", crate::VERSION, s.exe),
        format!("Rechner: {} ({})", s.host, os_name(s.os)),
        format!("Einstellungen: {}", s.config_dir),
        format!("Zustand: {}", s.state_dir),
        String::new(),
        "Coding-Agenten auf diesem Computer:".into(),
    ];
    for e in &s.engines {
        o.push(format!(
            "  {:<12} {}",
            e.engine.label(),
            if e.found {
                e.version.as_ref().map_or(words::FOUND.to_owned(), |v| {
                    format!("{} ({v})", words::FOUND)
                })
            } else {
                words::NOT_FOUND.into()
            }
        ));
    }
    o.push(String::new());
    if s.agents.is_empty() {
        o.push("Noch kein Agent mit Wave verbunden.".into());
    } else {
        o.push("Agenten:".into());
        for a in &s.agents {
            o.push(format!(
                "  {} ({}) · {} · Station: {}",
                a.name,
                engine_label(&a.engine),
                key_text(a),
                station_text(a)
            ));
            if let Some(p) = &a.profile {
                o.push(format!("      Räume: {}", p.rooms_text()));
                o.push(format!("      Ordner: {}", p.workdir));
            }
        }
    }
    o
}

fn os_name(os: Os) -> &'static str {
    match os {
        Os::Linux => "Linux",
        Os::Mac => "macOS",
        Os::Windows => "Windows",
    }
}

// ------------------------------------------------------------------ the screen

pub fn too_small(w: usize, h: usize) -> bool {
    w < MIN_WIDTH || h < MIN_HEIGHT
}

/// The whole screen as lines (at most `h`), margin included. The search or the help lies over the page, which is dimmed then.
pub fn render(app: &App, w: usize, h: usize, m: ColorMode, t: f32) -> Vec<String> {
    if too_small(w, h) {
        return vec![
            format!(
                "{MARGIN}{}",
                app.lang.pick(
                    "Das Terminal ist zu klein für das Menü.",
                    "The terminal is too small for the menu."
                )
            ),
            format!(
                "{MARGIN}{}",
                app.lang.pick(
                    &format!("Mindestens {MIN_WIDTH}×{MIN_HEIGHT} Zeichen; q beendet."),
                    &format!("At least {MIN_WIDTH}×{MIN_HEIGHT} characters; q quits.")
                )
            ),
        ];
    }
    // the first moments: the banner and its wave, then the start page (a terminal too narrow for the banner never gets a crest)
    if let Some(crest) = app.crest.filter(|_| banner::fits_width(w)) {
        return intro_page(crest, h, m);
    }
    let page = if app.busy.is_none() && super::home_view::draws(app) {
        super::home_view::page(app, w, h, m)
    } else {
        render_page(app, w, h, m, t)
    };
    match &app.overlay {
        Some(ov) => super::home_view::overlay(app, ov, &page, w, h, m),
        None => page,
    }
}

/// The banner with the wave at `crest`, a little above the middle of an otherwise empty screen of `h` rows.
fn intro_page(crest: f32, h: usize, m: ColorMode) -> Vec<String> {
    let banner_lines = banner::intro_lines(m, crest);
    let top = h.saturating_sub(banner_lines.len()) / 3;
    let mut lines = vec![String::new(); top];
    lines.extend(banner_lines);
    lines.resize(h, String::new());
    lines.truncate(h);
    lines
}

/// A page of the menu that is not the home page.
fn render_page(app: &App, w: usize, h: usize, m: ColorMode, t: f32) -> Vec<String> {
    let p = P {
        m,
        w: w.saturating_sub(MARGIN.len() * 2),
    };
    let mut lines: Vec<String> = Vec::new();

    // header
    // every page below the home page has one quiet line
    lines.push(banner::compact(m, &page_name(app.top(), app.lang)));
    lines.push(String::new());
    let header = lines.len();

    // body
    let footer_rows = 2;
    let body_rows = h.saturating_sub(header + footer_rows).max(4);
    let (mut body, keys) = if let Some(text) = &app.busy {
        (
            vec![format!(
                "{}  {}",
                wave_spinner(m, t, 5),
                m.fg(pal::GREY, text)
            )],
            if app.reading.is_some() {
                "Esc bricht das Warten ab · Strg-C beendet das Menü"
            } else {
                "Strg-C beendet das Menü"
            },
        )
    } else {
        screen_body(app, &p, body_rows)
    };
    if body.len() > body_rows {
        body.truncate(body_rows);
    }
    for l in body {
        lines.push(format!("{MARGIN}{l}"));
    }
    while lines.len() < h - footer_rows {
        lines.push(String::new());
    }

    // notice and keys
    let notice = app
        .notice
        .as_ref()
        .map_or_else(String::new, |(l, s)| format!("{MARGIN}{}", p.level(*l, s)));
    lines.push(notice);
    lines.push(format!("{MARGIN}{}", p.dim(keys)));
    lines.truncate(h);
    lines
}

/// The short name of a page for the one-line header ("stonewave · Agenten").
fn page_name(screen: &Screen, lang: Lang) -> String {
    match screen {
        Screen::Start { .. } | Screen::Detail { .. } => "Menü".to_owned(),
        Screen::Area { area, .. } => area.label(Lang::De).to_owned(),
        Screen::Server { .. } | Screen::Report(_) => words::AREA_SERVER.to_owned(),
        Screen::Info(area) => area.label(Lang::De).to_owned(),
        Screen::Account { .. } => lang.pick("Konto", "Account").to_owned(),
        Screen::Fleet { .. } => words::AREA_FLEET.to_owned(),
        Screen::Tool { .. } => words::AREA_TOOL.to_owned(),
        Screen::Main { .. } | Screen::Agent { .. } | Screen::Wizard(_) | Screen::Add(_) => {
            words::AREA_AGENTS.to_owned()
        }
        Screen::Output { title, .. } => clip(title, 30),
        Screen::Confirm(_) => "Rückfrage".to_owned(),
    }
}

fn screen_body(app: &App, p: &P, rows: usize) -> (Vec<String>, &'static str) {
    match app.top() {
        Screen::Start { .. } | Screen::Detail { .. } => (Vec::new(), ""),
        Screen::Area { area, cursor } => area_screen(app, p, *area, *cursor),
        Screen::Server { cursor } => server_screen(app, p, *cursor),
        Screen::Info(area) => info_screen(app, p, *area),
        Screen::Account { cursor } => account_screen(app, p, *cursor, rows),
        Screen::Fleet { cursor, link } => fleet_screen(app, p, *cursor, link.as_deref(), rows),
        Screen::Tool { cursor } => tool_screen(app, p, *cursor),
        Screen::Report(r) => report_screen(p, r, rows),
        Screen::Main { cursor } => main_screen(app, p, *cursor, rows),
        Screen::Agent { name, cursor } => agent_screen(app, p, name, *cursor, rows),
        Screen::Wizard(w) => wizard_screen(app, p, w, rows),
        Screen::Add(a) => add_screen(app, p, a),
        Screen::Output {
            title,
            lines,
            scroll,
        } => output_screen(p, title, lines, *scroll, rows),
        Screen::Confirm(c) => confirm_screen(p, c, rows),
    }
}

/// The part of a list that is visible: `rows` entries around the cursor.
fn window(len: usize, cursor: usize, rows: usize) -> std::ops::Range<usize> {
    if len <= rows {
        return 0..len;
    }
    let start = cursor.saturating_sub(rows / 2).min(len - rows);
    start..start + rows
}

fn main_screen(app: &App, p: &P, cursor: usize, rows: usize) -> (Vec<String>, &'static str) {
    let s = &app.snap;
    if s.root {
        let mut o = vec![p.heading(words::ROOT_HEADING)];
        o.extend(p.paragraph(words::ROOT_AGENTS));
        o.push(String::new());
        o.extend(p.paragraph(words::ROOT_SERVER));
        return (o, "q beenden");
    }
    let mut o = vec![p.heading(words::MAIN_HEADING)];
    let mut entries: Vec<(bool, String)> = Vec::new();
    for a in &s.agents {
        entries.push((
            true,
            format!(
                "{:<14} {:<12} {:<26} {}",
                clip(&a.name, 14),
                engine_label(&a.engine),
                clip(&key_text(a), 26),
                station_text(a)
            ),
        ));
    }
    if s.agents.is_empty() {
        o.push(p.grey(words::NO_AGENT));
    }
    // what the machine has, from the snapshot (read once when the menu started, never again per key)
    let found = if s.agents.is_empty() {
        engine_list(p, s)
    } else {
        Vec::new()
    };
    let found_rows = found.len();
    o.extend(found);
    entries.push((false, words::ADD_AGENT.into()));
    entries.push((false, words::CONNECT_AGENT.into()));
    entries.push((false, words::STATUS.into()));
    entries.push((false, words::QUIT.into()));
    let room = rows.saturating_sub(3 + found_rows).max(3);
    for i in window(entries.len(), cursor, room) {
        if i == s.agents.len() {
            o.push(String::new());
        }
        o.push(p.row(i == cursor, &entries[i].1));
    }
    (
        o,
        if app.stack.len() > 1 {
            words::HINT_PICK_BACK
        } else {
            words::HINT_START
        },
    )
}

/// The coding agents of this computer as lines: found (with the version) or not found. The same facts as `stonewave agents --plain`.
fn engine_list(p: &P, s: &Snapshot) -> Vec<String> {
    if s.engines.is_empty() {
        return Vec::new();
    }
    let mut o = vec![String::new(), p.grey(words::FOUND_HEADING)];
    for e in &s.engines {
        o.push(if e.found {
            let state = e.version.as_ref().map_or(words::FOUND.to_owned(), |v| {
                format!("{} ({v})", words::FOUND)
            });
            p.level(Level::Ok, &format!("{:<12} {state}", e.engine.label()))
        } else {
            format!(
                "{} {}",
                p.m.fg(pal::DIM, "○"),
                p.dim(&format!("{:<12} {}", e.engine.label(), words::NOT_FOUND))
            )
        });
    }
    o
}

/// "Agent hinzufügen": the kind, the name, and what is missing for a hosted agent.
fn add_screen(app: &App, p: &P, a: &Add) -> (Vec<String>, &'static str) {
    let mut o = vec![p.heading("Agent hinzufügen")];
    match a.step {
        AddStep::Way => {
            o.push(p.grey(words::WAY_QUESTION));
            o.push(String::new());
            let notes = [
                words::WAY_BRING_NOTE,
                words::WAY_HOSTED_NOTE,
                words::WAY_CREATE_NOTE,
            ];
            for (i, way) in WAYS.iter().enumerate() {
                let soon = if i == 0 { "" } else { " (kommt bald)" };
                o.push(p.row(i == a.cursor, &format!("{way}{soon}")));
                o.push(format!(
                    "    {}",
                    p.m.fg(pal::DIM, &clip(notes[i], p.w.saturating_sub(4)))
                ));
            }
            (o, "↑↓ wählen · Enter weiter · Esc zurück")
        }
        AddStep::Kind => {
            o.push(p.grey("Welches Programm?"));
            o.push(String::new());
            for (i, k) in kinds(&app.snap).iter().enumerate() {
                let state = match k {
                    Kind::Engine(e) => match app.snap.engine(*e) {
                        Some(r) if r.found => {
                            r.version.as_ref().map_or(words::FOUND.to_owned(), |v| {
                                format!("{} ({v})", words::FOUND)
                            })
                        }
                        _ => format!("nicht gefunden · {}", install_hint(*e)),
                    },
                };
                o.push(p.row(i == a.cursor, &format!("{:<18} {}", k.label(), state)));
            }
            o.extend(message_lines(p, &a.message));
            o.push(String::new());
            o.extend(p.note("Gefundene Programme stehen oben. Sie laufen auf diesem Computer."));
            (o, "↑↓ wählen · Enter weiter · Esc zurück")
        }
        AddStep::Name => {
            let label = a.kind.map_or("", Kind::label);
            o.push(p.grey(&format!(
                "{label}: Wie soll der Agent heißen? Enter übernimmt den Vorschlag."
            )));
            o.push(String::new());
            o.push(p.field("Name", &a.name, true));
            o.extend(message_lines(p, &a.message));
            o.push(String::new());
            o.extend(p.note("Der Name ist ein Vorschlag für Wave. Du bestätigst ihn dort im Browser; angelegt wird der Agent in Wave, nicht hier."));
            o.extend(p.note("Höchstens 30 Zeichen."));
            (
                o,
                "Enter weiter (der Name passt so) · tippen ändert ihn · Esc zurück",
            )
        }
        AddStep::Hosted => {
            o.push(p.grey(words::WAY_HOSTED));
            o.push(String::new());
            o.extend(p.paragraph(words::HOSTED_SOON));
            (o, "Esc zurück")
        }
        AddStep::Create => {
            o.push(p.grey(words::WAY_CREATE));
            o.push(String::new());
            o.extend(p.paragraph(words::CREATE_SOON));
            (o, "Esc zurück")
        }
    }
}

// ------------------------------------------------------------------ the start page and its areas

impl P {
    /// A row with a label and a short summary on the right (the start page, the server area).
    fn row2(&self, on: bool, label_w: usize, label: &str, note: &str) -> String {
        let pad = " ".repeat(label_w.saturating_sub(label.chars().count()));
        let room = self.w.saturating_sub(2 + label_w);
        if on {
            format!(
                "{} {}{pad}{}",
                self.m.fg_bold(pal::CYAN, "›"),
                self.m.fg_bold(pal::CYAN, label),
                self.m.fg_bold(pal::CYAN, &clip(note, room))
            )
        } else {
            format!("  {label}{pad}{}", self.m.fg(pal::GREY, &clip(note, room)))
        }
    }

    fn mark(&self, m: Mark) -> String {
        match m {
            Mark::Ok => self.m.fg_bold(pal::GREEN, "✓"),
            Mark::Info => self.m.fg(pal::CYAN, "●"),
            Mark::Warn => self.m.fg_bold(pal::AMBER, "◆"),
            Mark::Bad => self.m.fg_bold(pal::RED, "✗"),
            Mark::Open => self.m.fg(pal::DIM, "○"),
            Mark::Help => " ".to_owned(),
        }
    }
}

/// An area page: the overview (what it points at) or an area that is only announced (one honest sentence and the way out, if there is one).
fn area_screen(
    app: &App,
    p: &P,
    area: crate::actions::Area,
    cursor: usize,
) -> (Vec<String>, &'static str) {
    let lang = app.lang;
    let mut o = vec![p.heading(area.label(lang)), String::new()];
    match super::home::coming_sentence(area, lang) {
        Some(s) => o.extend(p.paragraph(s)),
        None => o.extend(p.paragraph(lang.pick(
            "Von hier aus erreichst du die Seiten der Firma, der Flotte und des Programms.",
            "From here you reach the pages of the company, the fleet and the program.",
        ))),
    }
    o.push(String::new());
    let items = app.area_items(area);
    for (i, item) in items.iter().enumerate() {
        let text = match item {
            AreaItem::Action(a) => a.label(lang).to_owned(),
            AreaItem::OpenWave => lang.pick("In Wave öffnen", "Open Wave").to_owned(),
        };
        o.push(p.row(i == cursor, &text));
        if let AreaItem::OpenWave = item {
            o.push(p.note(&super::home::wave_url(&app.snap)).remove(0));
        }
    }
    if items.is_empty() {
        o.push(p.grey(lang.pick("Esc zurück", "Esc back")));
    }
    (
        o,
        if items.is_empty() {
            lang.pick("Esc zurück", "Esc back")
        } else {
            lang.pick(
                "↑↓ wählen · Enter ausführen · Esc zurück",
                "↑↓ select · Enter do it · Esc back",
            )
        },
    )
}

fn server_screen(app: &App, p: &P, cursor: usize) -> (Vec<String>, &'static str) {
    let mut o = vec![p.heading(words::AREA_SERVER)];
    // a PC says what it is and whether it is online ("Dieser Rechner · Windows-PC · online"); a Linux server only says "Dieser Rechner"
    o.push(p.grey(&if app.snap.os == Os::Windows {
        // the summary starts with "dieser Rechner"; the line says it with a capital
        let s = super::start::summary(Area::Server, &app.snap, None, Lang::De);
        s.strip_prefix("dieser")
            .map_or(s.clone(), |rest| format!("Dieser{rest}"))
    } else {
        "Dieser Rechner".to_owned()
    }));
    o.push(String::new());
    let entries = server_entries(app.snap.os);
    for (i, e) in entries.iter().enumerate() {
        let note = if e.needs_root && !app.snap.root {
            words::NEEDS_ROOT
        } else {
            ""
        };
        o.push(p.row2(i == cursor, 22, e.label, note));
    }
    o.push(String::new());
    let e = &entries[cursor.min(entries.len() - 1)];
    o.extend(p.note(e.about));
    if e.needs_root && !app.snap.root {
        o.extend(p.note(&format!(
            "Dafür brauchst du root. Tippe: sudo stonewave server {}",
            e.typed
        )));
    } else {
        // `connect` is not under `server …`
        let typed = if e.typed == "connect" {
            "stonewave connect".to_owned()
        } else {
            format!("stonewave server {}", e.typed)
        };
        o.extend(p.note(&format!("Als Befehl: {typed}")));
    }
    (o, words::HINT_PICK_BACK)
}

fn info_screen(app: &App, p: &P, area: Area) -> (Vec<String>, &'static str) {
    let mut o = vec![p.heading(area.label(Lang::De)), String::new()];
    let keychain = app.snap.sign_in != State::NoKeychain;
    let mut hint = words::HINT_BACK;
    match area {
        Area::Company if keychain => {
            o.extend(p.paragraph(words::COMPANY_SIGN_IN));
            o.push(String::new());
            o.extend(p.paragraph(words::SIGN_IN_PROMPT));
            hint = words::HINT_SIGN_IN_BACK;
        }
        Area::Fleet if keychain => {
            o.extend(p.paragraph(words::FLEET_SIGN_IN));
            o.push(String::new());
            o.extend(p.paragraph(words::SIGN_IN_PROMPT));
            hint = words::HINT_SIGN_IN_BACK;
        }
        // a Windows PC or a Mac: the one sentence of `platform`, nothing to press but back
        Area::Server => o.extend(
            p.paragraph(
                super::start::not_a_server(app.snap.os)
                    .unwrap_or(super::start::not_a_server_fallback()),
            ),
        ),
        _ => o.extend(p.paragraph(words::NO_KEYCHAIN)),
    }
    (o, hint)
}

fn fleet_screen(
    app: &App,
    p: &P,
    cursor: usize,
    link: Option<&str>,
    rows: usize,
) -> (Vec<String>, &'static str) {
    let mut o = vec![p.heading(words::AREA_FLEET), String::new()];
    match &app.snap.fleet {
        FleetState::Unknown => o.extend(p.paragraph(words::FLEET_LOADING)),
        FleetState::Unavailable => o.extend(p.paragraph(words::FLEET_NOT_YET)),
        FleetState::Failed(s) => o.extend(p.paragraph(s)),
        FleetState::Loaded(f) => {
            o.push(p.grey(&f.summary(true)));
            o.push(String::new());
            // the agents first, as many as fit; the approvals below stay in view
            let approvals = f.approvals.len().min(6);
            let room = rows.saturating_sub(o.len() + approvals + 9).max(3);
            if f.agents.is_empty() {
                o.push(p.grey("Noch keine Agenten."));
            }
            for a in f.agents.iter().take(room) {
                o.push(p.plain(&clip(&agent_line(a), p.w)));
            }
            if f.agents.len() > room {
                o.push(p.grey(&format!("… und {} weitere", f.agents.len() - room)));
            }
            if f.open > 0 || !f.approvals.is_empty() {
                o.push(String::new());
                o.push(p.grey("Offene Freigaben"));
                for i in window(f.approvals.len(), cursor, approvals.max(1)) {
                    o.push(p.row(i == cursor, &f.approvals[i].title));
                }
                if f.open as usize > f.approvals.len() {
                    o.push(p.grey(&format!(
                        "… {} weitere stehen in Wave",
                        f.open as usize - f.approvals.len()
                    )));
                }
                o.push(String::new());
                if let Some(l) = link {
                    o.extend(p.note("Diesen Link öffnest du in Wave:"));
                    o.push(p.plain(&clip(l, p.w)));
                } else {
                    o.extend(p.note(words::FLEET_APPROVALS_IN_WAVE));
                }
            }
        }
    }
    let can_pick = matches!(&app.snap.fleet, FleetState::Loaded(f) if !f.approvals.is_empty());
    (
        o,
        if can_pick {
            words::HINT_LINK_BACK
        } else {
            words::HINT_BACK
        },
    )
}

fn account_screen(app: &App, p: &P, cursor: usize, rows: usize) -> (Vec<String>, &'static str) {
    let lang = app.lang;
    let mut o = vec![p.heading(lang.pick("Konto", "Account")), String::new()];
    let mut failed = false;
    match &app.account {
        AccountState::Loaded(a) => {
            for (k, v) in crate::agent::signin::account_rows(a, lang) {
                o.push(p.kv(k, &v));
            }
        }
        state => {
            // the facts of the sign-in are known at once; the plan and the end date come from the account
            if let State::SignedIn(i) = &app.snap.sign_in {
                o.push(p.kv("Person", &i.person));
                o.push(p.kv(lang.pick("Firma", "Company"), &i.company));
            }
            match state {
                AccountState::Failed(e) => {
                    failed = true;
                    o.extend(p.paragraph(&e.sentence(lang)));
                }
                AccountState::Slow => o.push(p.grey(lang.pick(
                    "Das Konto antwortet langsam. Es wird weiter gelesen …",
                    "The account is slow to answer. Still reading …",
                ))),
                _ => {
                    o.push(p.grey(lang.pick("Dein Konto wird gelesen …", "Reading your account …")))
                }
            }
        }
    }
    if let State::SignedIn(i) = &app.snap.sign_in
        && !i.expires_at.is_empty()
        && rows >= 14
    {
        o.push(p.kv(
            lang.pick("Anmeldung", "Sign-in"),
            &format!(
                "{} {}",
                lang.pick("bis", "until"),
                crate::agent::timefmt::date_of(&i.expires_at)
            ),
        ));
    }
    o.push(String::new());
    o.push(p.row(
        cursor == 0,
        lang.pick("Im Browser öffnen", "Open in the browser"),
    ));
    o.push(p.row(
        cursor == 1,
        lang.pick(words::SIGN_IN_AGAIN, "Sign in again"),
    ));
    o.push(p.row(cursor == 2, lang.pick(words::SIGN_OUT, "Sign out …")));
    if rows >= 12
        && let Some(url) = app.portal_url()
    {
        o.push(String::new());
        o.push(p.grey(&url));
    }
    let hint = if failed {
        lang.pick(
            "↑↓ wählen · Enter · r neu lesen · Esc zurück",
            "↑↓ select · Enter · r read again · Esc back",
        )
    } else {
        lang.pick(
            "↑↓ wählen · Enter öffnen · Esc oder q zurück",
            "↑↓ select · Enter open · Esc or q back",
        )
    };
    (o, hint)
}

fn tool_screen(app: &App, p: &P, cursor: usize) -> (Vec<String>, &'static str) {
    let s = &app.snap;
    let mut o = vec![p.heading(words::AREA_TOOL), String::new()];
    o.push(p.kv(
        "Version",
        &format!("{} ({})", crate::VERSION, crate::COMMIT),
    ));
    o.push(p.kv("Liegt in", &s.exe));
    o.push(String::new());
    o.push(p.row(cursor == 0, "Hilfe anzeigen"));
    o.push(p.row(cursor == 1, "Nach Updates suchen"));
    o.push(String::new());
    o.extend(p.note("Als Befehl: stonewave update --check"));
    (o, words::HINT_OPEN_BACK)
}

fn report_screen(p: &P, r: &Report, rows: usize) -> (Vec<String>, &'static str) {
    let mut o = vec![p.heading(&r.title), String::new()];
    let label_w = r
        .rows
        .iter()
        .map(|x| x.label.chars().count())
        .max()
        .unwrap_or(0)
        .min(26);
    let room_w = p.w.saturating_sub(label_w + 4);
    let mut lines: Vec<String> = Vec::new();
    for x in &r.rows {
        let pad = " ".repeat(label_w.saturating_sub(x.label.chars().count()) + 2);
        let color = |detail: &str| match x.mark {
            Mark::Bad => p.m.fg(pal::RED, detail),
            Mark::Warn => p.m.fg(pal::AMBER, detail),
            _ => p.m.fg(pal::GREY, detail),
        };
        // what is wrong and what helps are said in full, on more lines when they must; anything else is cut to one line
        let parts = match x.mark {
            Mark::Bad | Mark::Warn | Mark::Help => wrap(&x.detail, room_w),
            _ => vec![clip(&x.detail, room_w)],
        };
        for (n, part) in parts.iter().enumerate() {
            lines.push(if n == 0 {
                format!(
                    "{} {}{pad}{}",
                    p.mark(x.mark),
                    clip(&x.label, label_w),
                    color(part)
                )
            } else {
                format!("{}{}", " ".repeat(label_w + 4), color(part))
            });
        }
    }
    lines.push(String::new());
    lines.extend(p.paragraph(&r.verdict));
    let room = rows.saturating_sub(2).max(1);
    let scroll = r.scroll.min(lines.len().saturating_sub(room));
    o.extend(lines.into_iter().skip(scroll).take(room));
    (o, words::HINT_SCROLL_BACK)
}

fn agent_screen(
    app: &App,
    p: &P,
    name: &str,
    cursor: usize,
    rows: usize,
) -> (Vec<String>, &'static str) {
    let Some(a) = app.snap.agent(name) else {
        return (
            vec![p.grey("Diesen Agenten gibt es nicht mehr.")],
            words::HINT_BACK,
        );
    };
    let mut o = vec![p.heading(&format!("{} · {}", a.name, engine_label(&a.engine)))];
    o.push(p.kv("Schlüssel", &key_text(a)));
    if let Some(u) = a
        .profile
        .as_ref()
        .map(|x| x.wave_url.clone())
        .or_else(|| a.wave_url.clone())
    {
        o.push(p.kv("Wave", &u));
    }
    if let Some(pr) = &a.profile {
        o.push(p.kv("Räume", &pr.rooms_text()));
        o.push(p.kv("Ordner", &pr.workdir));
    }
    o.push(p.kv("Station", station_text(a)));
    o.push(p.kv(
        "Dienst",
        match a.service {
            ServiceState::None => {
                if service::supported(app.snap.os) {
                    "nicht eingerichtet"
                } else {
                    "unter diesem System noch nicht möglich"
                }
            }
            ServiceState::Installed { active: true } => "eingerichtet, läuft",
            ServiceState::Installed { active: false } => "eingerichtet, angehalten",
        },
    ));
    o.push(String::new());
    let actions = agent_actions(a, app.snap.os);
    let room = rows.saturating_sub(o.len());
    for i in window(actions.len(), cursor, room) {
        o.push(p.row(i == cursor, actions[i].label()));
    }
    (o, words::HINT_RUN_BACK)
}

fn output_screen(
    p: &P,
    title: &str,
    lines: &[String],
    scroll: usize,
    rows: usize,
) -> (Vec<String>, &'static str) {
    let mut o = vec![p.heading(title), String::new()];
    let room = rows.saturating_sub(2).max(1);
    let max_scroll = lines.len().saturating_sub(room);
    let scroll = scroll.min(max_scroll);
    for l in lines.iter().skip(scroll).take(room) {
        o.push(
            p.plain(
                &l.chars()
                    .filter(|c| !is_invisible(*c) || *c == '\t')
                    .collect::<String>(),
            ),
        );
    }
    (o, words::HINT_SCROLL_BACK)
}

/// A text, then a question with two answers (the first is the default). A text that is longer than `rows` scrolls above the answers, which
/// always stay on the screen. Returns the lines and whether the text scrolls.
fn ask_block(
    p: &P,
    lines: &[String],
    scroll: usize,
    cursor: usize,
    rows: usize,
    answers: [&str; 2],
) -> (Vec<String>, bool) {
    let mut text: Vec<String> = Vec::new();
    for l in lines {
        if l.is_empty() {
            text.push(String::new());
        } else {
            text.extend(p.paragraph(l));
        }
    }
    let room = rows.saturating_sub(3).max(1);
    let scroll = scroll.min(text.len().saturating_sub(room));
    let mut o: Vec<String> = text.iter().skip(scroll).take(room).cloned().collect();
    let more = text.len() > scroll + room;
    o.push(if more {
        p.grey("▼ mehr: Bild ↓")
    } else {
        String::new()
    });
    o.push(p.row(cursor == 0, answers[0]));
    o.push(p.row(cursor == 1, answers[1]));
    (o, text.len() > room)
}

fn confirm_screen(p: &P, c: &Confirm, rows: usize) -> (Vec<String>, &'static str) {
    let mut o = vec![p.heading(&c.title), String::new()];
    let (block, scrolls) = ask_block(
        p,
        &c.lines,
        c.scroll,
        c.cursor,
        rows.saturating_sub(2),
        ["Nein", "Ja"],
    );
    o.extend(block);
    (
        o,
        if scrolls {
            "Bild ↑↓ blättert · ↑↓ wählen · Enter bestätigt · j ja · n oder Esc nein"
        } else {
            "↑↓ wählen · Enter bestätigt · j ja · n oder Esc nein"
        },
    )
}

// ------------------------------------------------------------------ the wizard

/// The numbered steps of the way for a server with a secret store (the simple way has few enough screens not to be numbered).
fn steps_of(_w: &Wizard) -> Vec<Step> {
    vec![
        Step::Mode,
        Step::Engine,
        Step::Name,
        Step::WaveUrl,
        Step::KeySource,
        Step::Rooms,
        Step::Workdir,
        Step::Limits,
        Step::Preview,
        Step::Test,
        Step::Service,
        Step::Done,
    ]
}

fn step_title(s: Step) -> &'static str {
    match s {
        Step::Mode => "Wie kommt der Agent zu Wave?",
        Step::Engine => "Welches Programm soll der Agent sein?",
        Step::Name => "Wie heißt der Agent?",
        Step::WaveUrl => "Wo liegt Wave?",
        Step::KeySource => "Woher kommt der Schlüssel?",
        Step::Connect => "Agent mit Wave verbinden",
        Step::Defaults => "Die Station mit den üblichen Einstellungen",
        Step::StationAsk => "Station einrichten?",
        Step::Rooms => "In welchen Räumen soll der Agent geweckt werden?",
        Step::Workdir => "Der Arbeitsordner des Agenten",
        Step::Limits => "Die Grenzen jedes Weckrufs",
        Step::Preview => "Vorschau: was ein Weckruf starten würde",
        Step::Test => "Test: einmal in den Posteingang schauen",
        Step::Service => "Dauerhaft starten?",
        Step::Done => "Fertig",
    }
}

fn wizard_screen(app: &App, p: &P, w: &Wizard, rows: usize) -> (Vec<String>, &'static str) {
    let steps = steps_of(w);
    let at = steps.iter().position(|s| *s == w.step).map_or(1, |i| i + 1);
    let server_way = w.mode == Mode::Existing && w.step != Step::Mode;
    let mut o = vec![p.heading(&if server_way {
        format!(
            "Agent verbinden · Server mit Secret-Store · Schritt {at} von {}",
            steps.len()
        )
    } else if w.preset {
        "Agent hinzufügen".to_owned()
    } else {
        "Agent verbinden".to_owned()
    })];
    o.push(p.grey(step_title(w.step)));
    if server_way && w.step != Step::Done && w.step != Step::Service {
        // nobody should land here by mistake and not know
        o.extend(p.note("Dieser Weg ist für einen Server, dessen Agent schon in Wave besteht und dessen Schlüssel in einem Secret-Store liegt. Auf einem normalen Computer brauchst du ihn nicht: Esc bis zum Anfang, dann \"Neuen Agenten anmelden\"."));
    }
    o.push(String::new());
    let mut keys = "Enter weiter · Esc zurück";
    match w.step {
        Step::Mode => {
            let items: [(&str, &str); 2] = if w.more {
                [
                    (
                        "Auf einem Server mit Secret-Store",
                        "Für einen Agenten, der in Wave schon besteht und dessen Schlüssel in einem Secret-Store liegt (typisch ein Server). Der Schlüssel wird nie angezeigt oder gespeichert; du trägst nur den Namen der Umgebungsvariable ein. Auf einem normalen Computer brauchst du das nicht.",
                    ),
                    ("Zurück", ""),
                ]
            } else {
                [
                    (
                        "Neuen Agenten anmelden",
                        "Dein Browser öffnet sich, du gibst den Code ein und wählst in Wave den Agenten. Danach ist dieser Computer verbunden. Das ist der Weg für jeden normalen Computer.",
                    ),
                    (
                        "Mehr …",
                        "Weitere Wege, zum Beispiel für einen Server mit Secret-Store.",
                    ),
                ]
            };
            for (i, (t, _)) in items.iter().enumerate() {
                o.push(p.row(i == w.cursor, t));
            }
            o.push(String::new());
            o.extend(p.note(items[w.cursor.min(1)].1));
            keys = if w.more {
                "↑↓ wählen · Enter weiter · Esc zurück"
            } else {
                "↑↓ wählen · Enter weiter · Esc zurück zum Menü"
            };
        }
        Step::Connect => {
            let list = connect_engines(&app.snap);
            if let (true, Some(e)) = (w.preset, w.engine) {
                let found = app.snap.engine(e).and_then(|r| r.version.clone());
                o.push(p.kv(
                    "Programm",
                    &format!(
                        "{}{}",
                        e.label(),
                        found.map_or(String::new(), |v| format!(" ({v})"))
                    ),
                ));
            } else if list.is_empty() {
                o.extend(p.paragraph("Auf diesem Computer ist kein Coding-Agent installiert, den das Menü verbinden kann."));
                o.push(String::new());
                o.push(p.kv("Installieren", install_hint(Engine::ClaudeCode)));
            } else if list.len() == 1 {
                let found = app.snap.engine(list[0]).and_then(|r| r.version.clone());
                o.push(p.kv(
                    "Programm",
                    &format!(
                        "{}{}",
                        list[0].label(),
                        found.map_or(String::new(), |v| format!(" ({v})"))
                    ),
                ));
            } else {
                for (i, e) in list.iter().enumerate() {
                    o.push(p.row(i == w.cursor, e.label()));
                }
            }
            if w.preset {
                o.push(p.kv("Name", &w.agent()));
                o.push(String::new());
                o.extend(p.paragraph("Angelegt wird der Agent in Wave, nicht von diesem Menü. Lege ihn dort zuerst an, falls es ihn noch nicht gibt (Team, Agent hinzufügen, „Eigener Agent“) und drücke dort „Gerät verbinden“. Dann hier Enter:"));
                for l in [
                    "1. Dein Browser öffnet die Anmeldeseite von Wave (gibt es keinen, steht der Link hier).",
                    "2. Gib dort den Code ein, der hier erscheint. Prüfe, dass dieselben vier Wörter dort stehen. Der Name oben ist nur ein Vorschlag.",
                    "3. Wähle in Wave den Agenten. Danach ist dieser Computer verbunden.",
                ] {
                    o.extend(p.note(l));
                }
            } else {
                o.push(String::new());
                o.extend(p.paragraph("Wenn du Enter drückst:"));
                for l in [
                    "1. Dein Browser öffnet die Anmeldeseite von Wave (gibt es keinen, steht der Link hier).",
                    "2. Gib dort den Code ein, der hier erscheint. Prüfe, dass dieselben vier Wörter dort stehen, und wähle in Wave den Agenten.",
                    "3. Danach ist dieser Computer verbunden. Den Namen des Agenten musst du nicht tippen.",
                ] {
                    o.extend(p.note(l));
                }
            }
            if let Some((l, m)) = &w.message {
                o.push(String::new());
                for line in wrap(m, p.w.saturating_sub(2)) {
                    o.push(p.level(*l, &line));
                }
            }
            keys = "Enter anmelden · Esc zurück";
        }
        Step::Engine => {
            for (i, e) in engine_rows().into_iter().enumerate() {
                let found = app.snap.engine(e);
                let ok = engine_choosable(e, w.mode);
                let state = match found {
                    Some(r) if r.found => r.version.as_ref().map_or(words::FOUND.to_owned(), |v| {
                        format!("{} ({v})", words::FOUND)
                    }),
                    _ => format!("nicht gefunden · {}", install_hint(e)),
                };
                let text = format!(
                    "{:<12} {}",
                    e.label(),
                    if ok {
                        state
                    } else {
                        engine_note(e, w.mode).to_owned()
                    }
                );
                let usable = ok && found.is_some_and(|r| r.found);
                if usable || i == w.cursor {
                    o.push(if usable {
                        p.row(i == w.cursor, &text)
                    } else {
                        greyed(p, i == w.cursor, &text)
                    });
                } else {
                    o.push(p.row_off(&text));
                }
            }
            o.push(p.row_off(&format!("{:<12} noch nicht anbindbar", "Gemini CLI")));
            o.push(String::new());
            o.extend(p.note("Ausgegraut heißt: hier nicht installiert oder auf diesem Weg noch nicht möglich. Die Station (Wecken per Erwähnung in Wave) gibt es bisher für Claude Code."));
            keys = "↑↓ wählen · Enter weiter · Esc zurück";
        }
        Step::Name => {
            o.push(p.field("Name", &w.name, true));
            o.extend(message_lines(p, &w.message));
            o.push(String::new());
            o.extend(p.note("Kleinbuchstaben, Ziffern und Bindestriche. Unter diesem Namen führt das Menü den Agenten, seine Dateien und seinen Dienst."));
            keys = "tippen · Enter weiter · Esc zurück";
        }
        Step::WaveUrl => {
            o.push(p.field("Wave", &w.wave_url, true));
            o.extend(message_lines(p, &w.message));
            o.push(String::new());
            o.extend(p.note("Die Adresse von Wave (https). Das Menü fragt nach den Räumen des Agenten unter dieser Adresse."));
            keys = "tippen · Enter weiter · Esc zurück";
        }
        Step::KeySource => {
            o.push(p.field("Variable", &w.key_env, w.field == 0));
            let set = (app.env_probe)(w.key_env.value().trim());
            o.push(format!(
                "            {}",
                if set {
                    p.level(Level::Ok, "ist in dieser Shell gesetzt")
                } else {
                    p.level(Level::Warn, "ist in dieser Shell nicht gesetzt")
                }
            ));
            o.push(String::new());
            o.push(p.field("Start-Befehl", &w.launcher, w.field == 1));
            o.extend(message_lines(p, &w.message));
            o.push(String::new());
            o.extend(p.note("Variable: der NAME, unter dem der Schlüssel in der Umgebung liegt (nie der Schlüssel selbst)."));
            o.extend(p.note("Start-Befehl: der Befehl deines Secret-Stores, der ein Programm mit den Geheimnissen in der Umgebung startet, zum Beispiel `secrets-run run --env=prod --`. Der Dienst startet die Station dadurch. Ohne ihn geht nur der Start von Hand."));
            if !set {
                o.extend(p.note("Für Raumliste, Vorschau und Test muss die Variable jetzt gesetzt sein: beende das Menü und starte es durch deinen Secret-Store-Befehl."));
            }
            keys = "Tab wechselt das Feld · Enter weiter · Esc zurück";
        }
        Step::StationAsk => {
            o.push(p.level(Level::Ok, &format!("Verbunden: {}", w.agent())));
            o.push(String::new());
            o.extend(p.paragraph("Soll der Agent auch aufwachen, wenn ihn jemand in Wave erwähnt? Dafür läuft hier eine Station: eine lange Sitzung je Raum, ohne Befehls-Werkzeuge, mit festen Grenzen."));
            o.push(String::new());
            o.push(p.row(
                w.cursor == 0,
                "Später (geht jederzeit auf der Seite des Agenten)",
            ));
            o.push(p.row(w.cursor == 1, "Ja, jetzt mit den üblichen Einstellungen"));
            keys = "↑↓ wählen · Enter weiter";
        }
        Step::Defaults => {
            o.extend(p.paragraph(
                "Das nimmt das Menü, wenn du Enter drückst (die Buchstaben ändern es):",
            ));
            o.push(String::new());
            o.push(p.kv(
                "Wave",
                &format!("{}   · w ändert", w.wave_url.value().trim()),
            ));
            if w.rooms_loaded {
                let chosen = w.chosen_rooms();
                let names: Vec<&str> = chosen.iter().map(|r| r.name.as_str()).collect();
                let head = if chosen.len() == w.rooms.len() {
                    format!("alle {}", w.rooms.len())
                } else {
                    format!("{} von {}", chosen.len(), w.rooms.len())
                };
                o.push(p.kv(
                    "Räume",
                    &format!("{head}: {}   · r ändert", names.join(", ")),
                ));
                if chosen.len() == w.rooms.len() {
                    o.push(p.kv("", "auch Räume, in die er später aufgenommen wird"));
                }
            } else {
                o.push(p.kv("Räume", "werden von Wave geholt …"));
            }
            o.push(p.kv(
                "Ordner",
                &format!("{}   · o ändert", w.workdir.value().trim()),
            ));
            o.push(p.kv(
                "Grenzen",
                "20 Min · 40 Züge · 2 USD je Weckruf, 10 pro Stunde, 50 pro Tag",
            ));
            o.push(p.kv(
                "",
                "je Claude-Konto 20 pro Stunde; auf diesem Rechner einer zugleich",
            ));
            o.push(p.kv(
                "",
                "geweckt nur von Personen der Firma, ohne Befehls-Werkzeuge",
            ));
            o.push(String::new());
            o.extend(p.note("Danach prüft das Menü alles mit einer Vorschau (nichts wird gestartet), merkt sich die Einrichtung und fragt, ob die Station dauerhaft laufen soll."));
            if let Some((l, m)) = &w.message {
                o.push(String::new());
                for line in wrap(m, p.w.saturating_sub(2)) {
                    o.push(p.level(*l, &line));
                }
            }
            keys = if w.rooms_loaded {
                "Enter einrichten · r Räume · o Ordner · w Wave · Esc zurück"
            } else {
                "Enter versucht es noch einmal · w Wave · o Ordner · Esc zurück"
            };
        }
        Step::Rooms => {
            if w.rooms_loaded {
                o.extend(p.note("Der Agent wird in den gewählten Räumen geweckt (Leertaste wählt); sind alle gewählt, auch in neuen. Nur Personen der Firma wecken ihn, nie andere Agenten."));
                o.push(String::new());
                let room = rows.saturating_sub(o.len() + 3).max(3);
                for i in window(w.rooms.len(), w.cursor, room) {
                    let r = &w.rooms[i];
                    o.push(p.row(
                        i == w.cursor,
                        &format!("[{}] {}", if r.on { "x" } else { " " }, r.name),
                    ));
                }
                keys = "↑↓ · Leertaste wählt · Enter weiter · Esc zurück";
            } else {
                o.extend(
                    p.paragraph("Das Menü fragt Wave, in welchen Räumen der Agent schreiben darf."),
                );
                keys = "Enter versucht es noch einmal · Esc zurück";
            }
        }
        Step::Workdir => {
            o.push(p.field("Ordner", &w.workdir, true));
            o.extend(message_lines(p, &w.message));
            o.push(String::new());
            o.extend(p.note("Der Agent liest und schreibt nur hier (je Raum ein Unterordner). Die Station prüft vor jedem Weckruf, dass der Ordner kein Ort mit Schlüsseln oder Einstellungen ist, und lehnt sonst ab."));
            keys = "tippen · Enter weiter · Esc zurück";
        }
        Step::Limits => {
            for l in [
                "Weckruf dauert höchstens 20 Minuten und 40 Züge",
                "Kosten je Weckruf: höchstens 2 US-Dollar (Schätzung von Claude Code)",
                "höchstens 10 Weckrufe pro Stunde und 50 pro Tag, einer nach dem anderen",
                "je Claude-Konto 20 pro Stunde über alle Agenten dieses Rechners, auf ihm läuft einer zugleich",
                "eine Sitzung je Raum, nach 200 Weckrufen oder 30 Tagen Ruhe neu",
                "keine Befehls-Werkzeuge, kein Netz-Zugriff außer Wave",
            ] {
                o.push(format!("  {}", p.plain(l)));
            }
            o.push(String::new());
            o.extend(p.note("Das sind die Grenzen der Station; das Menü ändert sie nicht. Mit Optionen von `stonewave agent station run --help` lassen sie sich von Hand anpassen."));
        }
        Step::Preview => {
            let room = rows.saturating_sub(o.len() + 2).max(3);
            let max_scroll = w.output.len().saturating_sub(room);
            for l in w.output.iter().skip(w.scroll.min(max_scroll)).take(room) {
                o.push(p.plain(l));
            }
            if let Some((l, m)) = &w.message {
                o.push(p.level(*l, m));
            }
            keys = if w.preview_ok {
                "↑↓ blättern · Enter weiter · r wiederholt · Esc zurück"
            } else {
                "↑↓ blättern · r wiederholt · Esc zurück"
            };
        }
        Step::Test => {
            o.extend(p.paragraph("Die Station schaut einmal in den Posteingang von Wave und hört wieder auf. Beim allerersten Start merkt sie sich nur den Stand und weckt niemanden. Gibt es schon einen Stand, kann ein offener Aufruf jetzt den Agenten wecken."));
            o.push(String::new());
            o.push(p.kv(
                "Befehl",
                &format!(
                    "stonewave {}",
                    super::model::station_command(&w.profile(), None, &["--once"]).join(" ")
                ),
            ));
            if let Some((l, m)) = &w.message {
                o.push(String::new());
                o.push(p.level(*l, m));
            }
            keys = "Enter testen · s überspringen · Esc zurück";
        }
        Step::Service => {
            let prof = w.profile();
            if !service::supported(app.snap.os) {
                o.extend(p.paragraph("Einen Dienst kann das Menü unter diesem System noch nicht einrichten. Du startest die Station von Hand: Seite des Agenten, \"Station jetzt hier starten\"."));
                keys = "Enter weiter · Esc zurück";
            } else if !app.service_possible(&prof) {
                o.extend(p.paragraph("Für einen Dienst fehlt der Start-Befehl deines Secret-Stores (Schritt \"Woher kommt der Schlüssel?\"): ohne ihn hätte der Dienst keinen Schlüssel. Du kannst zurückgehen und ihn eintragen oder die Station von Hand starten."));
                keys = "Enter weiter · Esc zurück";
            } else if let Ok((_, lines)) = app.install_confirm(&prof) {
                // the same question as on the agent's page: the whole file, "Nein" is where the cursor starts
                let mut intro = vec![
                    "Ein Benutzer-Dienst (ohne Root) startet die Station jetzt und bei jedem Anmelden und startet sie neu, wenn sie abstürzt.".to_owned(),
                    String::new(),
                ];
                intro.extend(lines);
                let (block, scrolls) = ask_block(
                    p,
                    &intro,
                    w.scroll,
                    w.cursor,
                    rows.saturating_sub(o.len()),
                    [
                        "Nein, ich starte die Station selbst",
                        "Ja, einrichten und starten",
                    ],
                );
                o.extend(block);
                keys = if scrolls {
                    "Bild ↑↓ blättert · ↑↓ wählen · Enter bestätigt · Esc zurück"
                } else {
                    "↑↓ wählen · Enter bestätigt · Esc zurück"
                };
            }
            if let Some((l, m)) = &w.message {
                o.push(p.level(*l, m));
            }
        }
        Step::Done => {
            o.push(p.level(
                Level::Ok,
                &format!(
                    "{} ist {}.",
                    w.agent(),
                    if w.mode == Mode::New && w.chosen_rooms().is_empty() {
                        "verbunden"
                    } else {
                        "eingerichtet"
                    }
                ),
            ));
            for n in &w.notes {
                o.extend(p.note(n));
            }
            if !w.chosen_rooms().is_empty() {
                o.push(String::new());
                let profile = w.profile();
                o.push(p.kv("Räume", &profile.rooms_text()));
                o.push(p.kv("Ordner", w.workdir.value().trim()));
            }
            if w.mode == Mode::New {
                o.push(String::new());
                o.extend(p.note("Weiteres (Testlauf, Dienst, Räume ändern, Trennen) steht auf der Seite des Agenten."));
            }
            keys = "Enter zurück zum Menü";
        }
    }
    if matches!(w.step, Step::Mode | Step::Engine | Step::Rooms)
        && let Some((l, m)) = &w.message
    {
        o.push(String::new());
        for line in wrap(m, p.w.saturating_sub(2)) {
            o.push(p.level(*l, &line));
        }
    }
    (o, keys)
}

/// The message of a step (a refusal, an error), wrapped, right under the field it is about.
fn message_lines(p: &P, m: &Option<(Level, String)>) -> Vec<String> {
    m.as_ref()
        .map(|(l, t)| {
            wrap(t, p.w.saturating_sub(2))
                .iter()
                .map(|x| p.level(*l, x))
                .collect()
        })
        .unwrap_or_default()
}

fn greyed(p: &P, on: bool, text: &str) -> String {
    if on {
        format!(
            "{} {}",
            p.m.fg(pal::AMBER, "›"),
            p.m.fg(pal::GREY, &clip(text, p.w - 2))
        )
    } else {
        p.row_off(text)
    }
}
