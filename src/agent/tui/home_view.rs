//! How the home page, its detail page, the search and the help look. The model and [`super::home`] decide what is shown; this only draws.
//!
//! The pages are composed on a grid of cells (one `char` per column; every character used here is one column wide), then written line by line.
//! That makes the two panes, the frames and the overlay over a dimmed page simple: the page under an overlay is read back as plain text and
//! every cell of it is drawn dim, so the overlay is the only thing with colour.
//!
//! Colour is the menu's own palette (cyan accent, green, amber, grey). With `NO_COLOR` there is none: a state is still a symbol and a word, and
//! the selected row is reverse video. The dimmed page is the "faint" attribute then.

use crossterm::style::{Attribute, SetAttribute};

use super::handoff::{self, Place};
use super::home::{self, Detail, Hit, Tone};
use super::model::{AddStep, App, Overlay, Screen, Step};
use crate::actions::Area as HomeArea;
use crate::lang::Lang;
use crate::style::{ColorMode, Rgb, ansi, pal};

use super::view::{clip, wrap};

// ------------------------------------------------------------------ cells and styles

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum St {
    Plain,
    Bold,
    Accent,
    AccentBold,
    Grey,
    Dim,
    Green,
    Amber,
    /// The selected row: accent and bold, or reverse video without colour.
    Sel,
    /// A piece of a picture: the colour and the one behind it.
    Picture(Rgb, Option<Rgb>),
}

fn paint(m: ColorMode, st: St, s: &str) -> String {
    match st {
        St::Plain => s.to_owned(),
        St::Bold => m.bold(s),
        St::Accent => m.fg(pal::CYAN, s),
        St::AccentBold => m.fg_bold(pal::CYAN, s),
        St::Grey => m.fg(pal::GREY, s),
        // "faint" is half intensity of the terminal's own text colour, so it is lighter on a light theme and darker on a dark one; a fixed
        // grey would be right for only one of them
        St::Dim => faint(s),
        St::Green => m.fg(pal::GREEN, s),
        St::Amber => m.fg(pal::AMBER, s),
        St::Sel if m == ColorMode::None => format!(
            "{}{s}{}",
            ansi(SetAttribute(Attribute::Reverse)),
            ansi(SetAttribute(Attribute::NoReverse))
        ),
        St::Sel => m.fg_bold(pal::CYAN, s),
        // without colour there is no picture: the words and the bar say it all
        St::Picture(..) if m == ColorMode::None => " ".repeat(s.chars().count()),
        St::Picture(fg, bg) => {
            let mut out = String::new();
            for ch in s.chars() {
                m.cell(&mut out, ch, fg, bg);
            }
            out
        }
    }
}

fn faint(s: &str) -> String {
    format!(
        "{}{s}{}",
        ansi(SetAttribute(Attribute::Dim)),
        ansi(SetAttribute(Attribute::NormalIntensity))
    )
}

struct Canvas {
    w: usize,
    h: usize,
    cells: Vec<(char, St)>,
}

impl Canvas {
    fn new(w: usize, h: usize) -> Canvas {
        Canvas {
            w,
            h,
            cells: vec![(' ', St::Plain); w * h],
        }
    }

    /// Writes `text` from (x, y); what does not fit is cut off. Returns the column after it.
    fn put(&mut self, x: usize, y: usize, text: &str, st: St) -> usize {
        let mut cx = x;
        for ch in text.chars() {
            if cx < self.w && y < self.h {
                self.cells[y * self.w + cx] = (ch, st);
            }
            cx += 1;
        }
        cx
    }

    fn put_clip(&mut self, x: usize, y: usize, text: &str, st: St, max: usize) -> usize {
        self.put(x, y, &clip(text, max), st)
    }

    fn runs(&mut self, x: usize, y: usize, parts: &[(&str, St)]) -> usize {
        let mut cx = x;
        for (t, st) in parts {
            cx = self.put(cx, y, t, *st);
        }
        cx
    }

    fn clear_rect(&mut self, x: usize, y: usize, w: usize, h: usize) {
        for yy in y..(y + h).min(self.h) {
            for xx in x..(x + w).min(self.w) {
                self.cells[yy * self.w + xx] = (' ', St::Plain);
            }
        }
    }

    /// A frame with a title in the top border: `┌ Title ────┐`.
    fn frame(&mut self, x: usize, y: usize, w: usize, h: usize, title: &str) {
        if w < 2 || h < 2 {
            return;
        }
        let b = St::Grey;
        self.put(x, y, "┌", b);
        self.put(x + w - 1, y, "┐", b);
        self.put(x, y + h - 1, "└", b);
        self.put(x + w - 1, y + h - 1, "┘", b);
        for xx in x + 1..x + w - 1 {
            self.put(xx, y, "─", b);
            self.put(xx, y + h - 1, "─", b);
        }
        for yy in y + 1..y + h - 1 {
            self.put(x, yy, "│", b);
            self.put(x + w - 1, yy, "│", b);
        }
        if !title.is_empty() {
            self.put(x + 1, y, " ", b);
            let end = self.put(x + 2, y, &clip(title, w.saturating_sub(5)), St::Bold);
            self.put(end, y, " ", b);
        }
    }

    /// Every cell becomes dim (the page under an overlay).
    fn dim_all(&mut self) {
        for c in &mut self.cells {
            c.1 = St::Dim;
        }
    }

    /// One string per row, trailing plain spaces cut off.
    fn lines(&self, m: ColorMode) -> Vec<String> {
        let mut out = Vec::with_capacity(self.h);
        for y in 0..self.h {
            let row = &self.cells[y * self.w..(y + 1) * self.w];
            let used = row
                .iter()
                .rposition(|&(c, st)| !(c == ' ' && matches!(st, St::Plain | St::Dim)))
                .map_or(0, |i| i + 1);
            let mut line = String::new();
            let mut i = 0;
            while i < used {
                let st = row[i].1;
                let mut text = String::new();
                while i < used && row[i].1 == st {
                    text.push(row[i].0);
                    i += 1;
                }
                line.push_str(&paint(m, st, &text));
            }
            out.push(line);
        }
        out
    }

    /// The plain text of a rendered page, read back (colour codes are not part of it).
    fn from_lines(lines: &[String], w: usize, h: usize) -> Canvas {
        let mut c = Canvas::new(w, h);
        for (y, l) in lines.iter().take(h).enumerate() {
            let mut x = 0;
            let mut chars = l.chars();
            while let Some(ch) = chars.next() {
                if ch == '\x1b' {
                    if chars.next() == Some('[') {
                        for e in chars.by_ref() {
                            if ('@'..='~').contains(&e) {
                                break;
                            }
                        }
                    }
                    continue;
                }
                if x < w {
                    c.cells[y * w + x] = (ch, St::Plain);
                }
                x += 1;
            }
        }
        c
    }
}

/// Writes `text` with the characters the query matched in the accent.
#[allow(clippy::too_many_arguments)]
fn put_marked(
    c: &mut Canvas,
    x: usize,
    y: usize,
    text: &str,
    marks: &[bool],
    base: St,
    hit: St,
    max: usize,
) {
    let n = text.chars().count();
    let shown: Vec<char> = if n <= max {
        text.chars().collect()
    } else {
        let mut v: Vec<char> = text.chars().take(max.saturating_sub(1)).collect();
        v.push('…');
        v
    };
    for (i, ch) in shown.iter().enumerate() {
        let on = marks.get(i).copied().unwrap_or(false) && i + 1 < n.max(shown.len() + 1);
        c.put(x + i, y, &ch.to_string(), if on { hit } else { base });
    }
}

fn tone_style(t: Tone) -> St {
    match t {
        Tone::Ok => St::Green,
        Tone::Warn => St::Amber,
        Tone::Off => St::Grey,
        Tone::Quiet => St::Dim,
        Tone::Plain => St::Plain,
    }
}

// ------------------------------------------------------------------ the pages

/// The home page or its detail page, with the notice and the keys.
pub fn page(app: &App, w: usize, h: usize, m: ColorMode) -> Vec<String> {
    let mut c = Canvas::new(w, h);
    let lang = app.lang;
    match app.top() {
        Screen::Start { cursor, act } => {
            if w < home::NARROW {
                draw_list(&mut c, app, *cursor);
            } else {
                draw_home(&mut c, app, *cursor, *act);
            }
        }
        Screen::Detail { area, act } => draw_detail_page(&mut c, app, *area, *act),
        _ => {}
    }
    if let Some((level, text)) = &app.notice {
        let (mark, st) = match level {
            super::model::Level::Ok => ("✓", St::Green),
            super::model::Level::Warn => ("◆", St::Amber),
            super::model::Level::Bad => ("✗", St::AccentBold),
        };
        let st = if *level == super::model::Level::Bad {
            St::Amber
        } else {
            st
        };
        c.put(1, h - 2, mark, st);
        c.put_clip(3, h - 2, text, St::Plain, w.saturating_sub(4));
    }
    let keys = footer_keys(app, lang);
    footer(&mut c, h - 1, &keys);
    c.lines(m)
}

fn footer_keys(app: &App, lang: Lang) -> Vec<(&'static str, &'static str)> {
    match app.top() {
        Screen::Detail { .. } => lang.pick(
            vec![
                ("↑↓", "Aktion"),
                ("Enter", "öffnen"),
                ("c", "Befehl"),
                ("/", "suchen"),
                ("Esc", "zurück"),
            ],
            vec![
                ("↑↓", "action"),
                ("Enter", "open"),
                ("c", "command"),
                ("/", "search"),
                ("Esc", "back"),
            ],
        ),
        Screen::Start { act: Some(_), .. } => lang.pick(
            vec![
                ("↑↓", "Aktion"),
                ("Enter", "ausführen"),
                ("c", "Befehl"),
                ("Tab", "weiter"),
                ("Esc", "zurück"),
            ],
            vec![
                ("↑↓", "action"),
                ("Enter", "run"),
                ("c", "command"),
                ("Tab", "next"),
                ("Esc", "back"),
            ],
        ),
        _ => lang.pick(
            vec![
                ("↑↓", "wählen"),
                ("Enter", "öffnen"),
                ("/", "suchen"),
                ("?", "Hilfe"),
                ("q", "beenden"),
            ],
            vec![
                ("↑↓", "select"),
                ("Enter", "open"),
                ("/", "search"),
                ("?", "help"),
                ("q", "quit"),
            ],
        ),
    }
}

fn footer(c: &mut Canvas, y: usize, keys: &[(&str, &str)]) {
    let gap = if c.w >= 70 { "   " } else { "  " };
    let mut x = 1;
    for (i, (k, label)) in keys.iter().enumerate() {
        if i > 0 {
            x = c.put(x, y, gap, St::Plain);
        }
        x = c.put(x, y, k, St::Accent);
        x = c.put(x, y, " ", St::Plain);
        x = c.put(x, y, label, St::Grey);
    }
}

/// The line on top: the name and version, and on the right whether somebody is signed in.
fn header(c: &mut Canvas, app: &App, two_rows: bool) {
    let lang = app.lang;
    c.runs(
        1,
        0,
        &[
            ("≈", St::AccentBold),
            (" ", St::Plain),
            ("stonewave", St::Bold),
            ("  ", St::Plain),
            (&format!("v{}", crate::VERSION), St::Grey),
        ],
    );
    let (sym, st, text) = if app.snap.root {
        (
            "!",
            St::Amber,
            lang.pick("als root gestartet", "running as root")
                .to_owned(),
        )
    } else {
        let (ok, text) = super::start::status_line(&app.snap, lang);
        (
            if ok { "●" } else { "○" },
            if ok { St::Green } else { St::Grey },
            text,
        )
    };
    let len = text.chars().count() + 2;
    let (x, y) = if two_rows {
        (1, 1)
    } else {
        (c.w.saturating_sub(len + 1), 0)
    };
    let room = c.w.saturating_sub(x + 1);
    let text = clip(&text, room.saturating_sub(2));
    c.runs(x, y, &[(sym, st), (" ", St::Plain), (&text, St::Grey)]);
}

/// The width of the list of areas on the wide page.
fn list_width(w: usize) -> usize {
    if w >= 100 {
        42
    } else if w >= 84 {
        36
    } else {
        34
    }
}

/// One row of the list: the cursor, the name, and its state right-aligned.
fn list_row(c: &mut Canvas, app: &App, x: usize, y: usize, width: usize, area: HomeArea, on: bool) {
    let lang = app.lang;
    let st = home::status(&app.snap, area, app.server_note.as_deref(), lang);
    let coming = st.tone == Tone::Quiet;
    let name_st = if on {
        St::Sel
    } else if coming {
        St::Dim
    } else {
        St::Plain
    };
    c.put(
        x,
        y,
        if on { "›" } else { " " },
        if on { St::AccentBold } else { St::Plain },
    );
    let text = st.text();
    let tlen = text.chars().count();
    let label = area.label(lang);
    // the name first and whole; the state takes what is left and is clipped when the row is tight
    let label_len = label.chars().count();
    let name_room = width.saturating_sub(2).max(6);
    c.put_clip(x + 2, y, label, name_st, name_room);
    let room = width.saturating_sub(2 + label_len.min(name_room) + 1);
    let tshown = if tlen <= room {
        text
    } else if room >= 2 {
        clip(&text, room)
    } else {
        String::new()
    };
    let tx = x + width - tshown.chars().count();
    if !tshown.is_empty() {
        let (sym, rest) = match tshown.split_once(' ') {
            Some((a, b)) if matches!(a, "●" | "!" | "○") => (a, b),
            _ => ("", tshown.as_str()),
        };
        let ts = tone_style(st.tone);
        if sym.is_empty() {
            c.put(tx, y, rest, ts);
        } else {
            let e = c.put(tx, y, sym, ts);
            c.put(e, y, &format!(" {rest}"), ts);
        }
    }
}

/// The wide page: the areas on the left, the selected area on the right.
fn draw_home(c: &mut Canvas, app: &App, cursor: usize, act: Option<usize>) {
    let lang = app.lang;
    header(c, app, false);
    let areas = app.home_areas();
    let cursor = cursor.min(areas.len().saturating_sub(1));
    let top = 1;
    let box_h = c.h.saturating_sub(top + 2).max(4);
    let li = list_width(c.w);
    c.frame(0, top, c.w, box_h, lang.pick("Bereiche", "Areas"));
    let sx = li + 1;
    c.put(sx, top, "┬", St::Grey);
    c.put(sx, top + box_h - 1, "┴", St::Grey);
    for yy in top + 1..top + box_h - 1 {
        c.put(sx, yy, "│", St::Grey);
    }
    let Some(area) = areas.get(cursor).copied() else {
        return;
    };
    // the title of the right part replaces the top border from the split on
    let end = c.put(sx + 1, top, " ", St::Grey);
    let end = c.put(
        end,
        top,
        &clip(area.label(lang), c.w.saturating_sub(end + 4)),
        St::Bold,
    );
    c.put(end, top, " ", St::Grey);
    let room = box_h - 2;
    let first = if areas.len() <= room {
        0
    } else {
        cursor.saturating_sub(room / 2).min(areas.len() - room)
    };
    for (row, a) in areas.iter().enumerate().skip(first).take(room) {
        list_row(
            c,
            app,
            1,
            top + 1 + row - first,
            li - 1,
            *a,
            row == cursor && act.is_none() || row == cursor,
        );
    }
    if app.preview && area == HomeArea::Elara {
        draw_preview(c, app, wide_pane(c.w, c.h));
        return;
    }
    let d = home::detail(&app.snap, area, app.server_note.as_deref(), lang);
    let x = sx + 2;
    draw_detail(c, app, &d, x, top + 1, c.w.saturating_sub(x + 2), room, act);
}

/// The narrow page: one list, the state on every row.
fn draw_list(c: &mut Canvas, app: &App, cursor: usize) {
    let lang = app.lang;
    header(c, app, true);
    let areas = app.home_areas();
    let cursor = cursor.min(areas.len().saturating_sub(1));
    let top = 2;
    let box_h = c.h.saturating_sub(top + 2).max(4);
    c.frame(0, top, c.w, box_h, lang.pick("Bereiche", "Areas"));
    let room = box_h - 2;
    let first = if areas.len() <= room {
        0
    } else {
        cursor.saturating_sub(room / 2).min(areas.len() - room)
    };
    for (row, a) in areas.iter().enumerate().skip(first).take(room) {
        list_row(c, app, 1, top + 1 + row - first, c.w - 3, *a, row == cursor);
    }
}

/// The detail of an area as a page of its own (the narrow window).
fn draw_detail_page(c: &mut Canvas, app: &App, area: HomeArea, act: Option<usize>) {
    let lang = app.lang;
    header(c, app, true);
    let top = 2;
    let box_h = c.h.saturating_sub(top + 2).max(4);
    c.frame(0, top, c.w, box_h, area.label(lang));
    if app.preview && area == HomeArea::Elara {
        draw_preview(c, app, narrow_pane(c.w, c.h));
        return;
    }
    let d = home::detail(&app.snap, area, app.server_note.as_deref(), lang);
    draw_detail(
        c,
        app,
        &d,
        2,
        top + 1,
        c.w.saturating_sub(4),
        box_h - 2,
        act,
    );
}

type Run = (String, St);
type Block = Vec<Vec<Run>>;

/// What an area says: the line under the title, its states, what can be done, the command, the next step. When the room is small the blank
/// rows between the blocks go first, then the list of actions is cut (with a line that says how many are left).
#[allow(clippy::too_many_arguments)]
fn draw_detail(
    c: &mut Canvas,
    app: &App,
    d: &Detail,
    x: usize,
    y: usize,
    w: usize,
    rows: usize,
    act: Option<usize>,
) {
    let lang = app.lang;
    if w < 8 || rows == 0 {
        return;
    }
    let sel = act.unwrap_or(0);
    let mut top: Block = wrap(&d.lead, w)
        .into_iter()
        .filter(|l| !l.is_empty())
        .map(|l| vec![(l, St::Plain)])
        .collect();
    for f in &d.facts {
        let label = clip(&f.label, 14);
        let pad = " ".repeat(15usize.saturating_sub(label.chars().count()));
        let value = clip(&f.value.text(), w.saturating_sub(15));
        let mut row: Vec<Run> = vec![(format!("{label}{pad}"), St::Grey)];
        match value.split_once(' ') {
            Some((a, b)) if matches!(a, "●" | "!" | "○") => {
                row.push((format!("{a} "), tone_style(f.value.tone)));
                row.push((b.to_owned(), St::Plain));
            }
            _ => row.push((value, St::Plain)),
        }
        top.push(row);
    }
    let mut tail: Vec<Block> = Vec::new();
    if d.coming.is_some() {
        tail.push(vec![vec![(
            lang.pick("Enter öffnet die Seite dazu.", "Enter opens its page.")
                .to_owned(),
            St::Dim,
        )]]);
    }
    if let Some(e) = d.entries.get(sel).or(d.entries.first())
        && !e.action.argv.is_empty()
    {
        tail.push(vec![vec![
            (
                lang.pick("Als Befehl: ", "As a command: ").to_owned(),
                St::Grey,
            ),
            (
                clip(&e.action.command_line(), w.saturating_sub(14)),
                St::Plain,
            ),
        ]]);
    }
    if let Some(n) = &d.next {
        tail.push(vec![vec![
            (
                lang.pick("Nächster Schritt: ", "Next step: ").to_owned(),
                St::Grey,
            ),
            (clip(n, w.saturating_sub(18)), St::Bold),
        ]]);
    }
    let has_actions = !d.entries.is_empty();
    let fixed: usize = top.len() + tail.iter().map(Vec::len).sum::<usize>();
    let blocks = usize::from(!top.is_empty()) + usize::from(has_actions) + tail.len();
    // the blank rows between blocks, when there is room for at least three actions as well
    let seps = blocks.saturating_sub(1);
    let spaced = rows >= fixed + seps + usize::from(has_actions) * 4;
    let seps = if spaced { seps } else { 0 };
    let room = rows
        .saturating_sub(fixed + seps + 1)
        .clamp(1, d.entries.len().max(1));
    let mut out: Block = Vec::new();
    let block = |out: &mut Block, b: Block| {
        if b.is_empty() {
            return;
        }
        if spaced && !out.is_empty() {
            out.push(Vec::new());
        }
        out.extend(b);
    };
    block(&mut out, top);
    if has_actions {
        let mut b: Block = vec![vec![(
            lang.pick("Das kannst du tun", "What you can do").to_owned(),
            St::Bold,
        )]];
        let first = if d.entries.len() <= room {
            0
        } else {
            sel.saturating_sub(room / 2).min(d.entries.len() - room)
        };
        for (i, e) in d.entries.iter().enumerate().skip(first).take(room) {
            let on = act == Some(i);
            let label = e.action.label(lang);
            let mut row: Vec<Run> = vec![(if on { "› " } else { "  " }.to_owned(), St::AccentBold)];
            let base = match (on, e.blocker) {
                (true, _) => St::Sel,
                (false, Some(_)) => St::Grey,
                (false, None) => St::Plain,
            };
            row.push((clip(label, w.saturating_sub(2)), base));
            if let Some(why) = e.blocker {
                let used = 2 + label.chars().count().min(w.saturating_sub(2));
                if used + why.chars().count() + 4 <= w {
                    row.push((format!("  ({why})"), St::Dim));
                }
            }
            b.push(row);
        }
        if d.entries.len() > room {
            let more = d.entries.len() - room;
            b.push(vec![(
                if lang == Lang::De {
                    format!("  … und {more} weitere (Tab)")
                } else {
                    format!("  … and {more} more (Tab)")
                },
                St::Dim,
            )]);
        }
        block(&mut out, b);
    }
    for b in tail {
        block(&mut out, b);
    }
    for (i, row) in out.iter().take(rows).enumerate() {
        let mut cx = x;
        for (t, st) in row {
            cx = c.put(cx, y + i, t, *st);
        }
    }
}

// ------------------------------------------------------------------ Elara behind the preview switch

/// Where the right part of an area is: column, row, width, rows.
type Pane = (usize, usize, usize, usize);

/// As [`draw_home`] lays it out.
fn wide_pane(w: usize, h: usize) -> Pane {
    let x = list_width(w) + 3;
    (
        x,
        2,
        w.saturating_sub(x + 2),
        h.saturating_sub(3).max(4) - 2,
    )
}

/// As [`draw_detail_page`] lays it out.
fn narrow_pane(w: usize, h: usize) -> Pane {
    (2, 3, w.saturating_sub(4), h.saturating_sub(4).max(4) - 2)
}

/// The rows under the arrow: a gap, the name, up to two rows of text, a gap, the hint or the bar.
const UNDER: usize = 6;

/// The arrow in a pane of a screen, when there is room for one.
fn arrow_in((x, y, w, rows): Pane) -> Option<Place> {
    let h = (rows.saturating_sub(UNDER) * 2).min(26).min(w);
    (h >= 12).then(|| Place {
        x: x as f64 + w as f64 / 2.0,
        y: (y * 2 + 1) as f64 + h as f64 / 2.0,
        h: h as f64,
    })
}

/// Where the arrow is on a screen of `w` by `h`: nowhere when the preview's page is not the one shown.
pub fn arrow_place(app: &App, w: usize, h: usize) -> Option<Place> {
    let pane = match app.top() {
        Screen::Start { cursor, .. }
            if w >= home::NARROW && app.home_areas().get(*cursor) == Some(&HomeArea::Elara) =>
        {
            wide_pane(w, h)
        }
        Screen::Detail {
            area: HomeArea::Elara,
            ..
        } => narrow_pane(w, h),
        _ => return None,
    };
    (app.preview && !super::view::too_small(w, h)).then(|| arrow_in(pane))?
}

fn draw_preview(c: &mut Canvas, app: &App, pane: Pane) {
    let lang = app.lang;
    let (x, y, w, rows) = pane;
    if w < 8 || rows == 0 {
        return;
    }
    let mut row = y;
    if let Some(at) = arrow_in(pane) {
        for (cx, cy, ch, fg, bg) in handoff::arrow(at, app.loading) {
            c.put(cx, cy, &ch.to_string(), St::Picture(fg, bg));
        }
        row = ((at.y + at.h / 2.0) / 2.0).ceil() as usize + 1;
    }
    let end = y + rows;
    let mut line = |c: &mut Canvas, parts: &[(&str, St)]| {
        if row < end {
            let n: usize = parts.iter().map(|(t, _)| t.chars().count()).sum();
            c.runs(x + w.saturating_sub(n) / 2, row, parts);
        }
        row += 1;
    };
    line(
        c,
        &[(
            &clip(lang.pick("Elara im Terminal", "Elara in the terminal"), w),
            St::Bold,
        )],
    );
    let about = lang.pick(
        "Gib ihr Aufgaben und sprich jederzeit dazwischen.",
        "Give her tasks and cut in whenever you like.",
    );
    for text in wrap(about, w).into_iter().take(2) {
        line(c, &[(&text, St::Grey)]);
    }
    line(c, &[("", St::Plain)]);
    match app.loading {
        None => line(
            c,
            &[
                (" Enter ", St::Sel),
                (lang.pick("  Starten", "  Start"), St::Plain),
            ],
        ),
        Some(p) => {
            let bar = 26.min(w.saturating_sub(8));
            let full = ((p * bar as f32).round() as usize).min(bar);
            let (word, st) = if p < 1.0 {
                (lang.pick("lädt", "loading"), St::Accent)
            } else {
                (lang.pick("bereit", "ready"), St::Green)
            };
            line(
                c,
                &[
                    (&format!("{word:<8}"), st),
                    (&"━".repeat(full), St::Accent),
                    (&"━".repeat(bar - full), St::Dim),
                ],
            );
        }
    }
}

// ------------------------------------------------------------------ the overlays

/// Puts the search or the help over `base` (the page that was drawn), which is dimmed.
pub fn overlay(
    app: &App,
    ov: &Overlay,
    base: &[String],
    w: usize,
    h: usize,
    m: ColorMode,
) -> Vec<String> {
    let mut c = Canvas::from_lines(base, w, h);
    c.dim_all();
    match ov {
        Overlay::Search { query, cursor } => draw_search(&mut c, app, &query.value(), *cursor),
        Overlay::Help => draw_help(&mut c, app),
    }
    c.lines(m)
}

fn draw_search(c: &mut Canvas, app: &App, query: &str, cursor: usize) {
    let lang = app.lang;
    let hits = app.hits();
    let wide = c.w >= home::NARROW;
    let bw = if wide { 72.min(c.w - 4) } else { c.w - 2 };
    let x = (c.w - bw) / 2;
    let y = if c.h >= 20 { 3 } else { 1 };
    let inner = bw - 4;
    // a hit takes two rows when the command does not fit beside the label
    let per = if inner >= 64 { 1 } else { 2 };
    let chrome = 6;
    let cap = (c.h.saturating_sub(y + chrome + 1) / per).clamp(1, 8);
    let shown = hits.len().clamp(1, cap);
    let h_box = chrome + shown * per + usize::from(hits.len() > cap);
    c.clear_rect(x, y, bw, h_box);
    c.frame(x, y, bw, h_box, lang.pick("Suchen", "Search"));
    // a long query shows its end (where the typing goes on), never past the frame
    let room = inner.saturating_sub(3).max(1);
    let typed: String = if query.chars().count() > room {
        let tail: String = query
            .chars()
            .rev()
            .take(room - 1)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        format!("…{tail}")
    } else {
        query.to_owned()
    };
    c.runs(
        x + 2,
        y + 1,
        &[
            ("›", St::AccentBold),
            (" ", St::Plain),
            (&typed, St::AccentBold),
            ("_", St::Accent),
        ],
    );
    let ry = y + 3;
    if hits.is_empty() {
        c.put_clip(
            x + 2,
            ry,
            lang.pick(
                "Nichts gefunden. Probier ein anderes Wort.",
                "Nothing found. Try another word.",
            ),
            St::Grey,
            inner,
        );
    } else {
        let cursor = cursor.min(hits.len() - 1);
        let first = if hits.len() <= cap {
            0
        } else {
            cursor.saturating_sub(cap / 2).min(hits.len() - cap)
        };
        for (i, hit) in hits.iter().enumerate().skip(first).take(cap) {
            let row = ry + (i - first) * per;
            draw_hit(c, app, hit, x + 2, row, inner, i == cursor, per == 1);
        }
        if hits.len() > cap {
            let rest = hits.len() - cap;
            c.put(
                x + 2,
                ry + cap * per,
                &if lang == Lang::De {
                    format!("… und {rest} weitere (↑↓)")
                } else {
                    format!("… and {rest} more (↑↓)")
                },
                St::Dim,
            );
        }
    }
    let keys = lang.pick(
        [("Esc", "zurück"), ("Enter", "öffnen"), ("↑↓", "wählen")],
        [("Esc", "back"), ("Enter", "open"), ("↑↓", "select")],
    );
    let mut fx = x + 2;
    for (i, (k, t)) in keys.iter().enumerate() {
        if i > 0 {
            fx = c.put(fx, y + h_box - 2, "   ", St::Plain);
        }
        fx = c.put(fx, y + h_box - 2, k, St::Accent);
        fx = c.put(fx, y + h_box - 2, &format!(" {t}"), St::Grey);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_hit(
    c: &mut Canvas,
    app: &App,
    hit: &Hit,
    x: usize,
    y: usize,
    inner: usize,
    on: bool,
    one_row: bool,
) {
    let lang = app.lang;
    let a = hit.action;
    let coming = a.state == crate::actions::State::Coming;
    c.put(
        x,
        y,
        if on { "›" } else { " " },
        if on { St::AccentBold } else { St::Plain },
    );
    let label = a.label(lang);
    let base = if on {
        St::Bold
    } else if coming {
        St::Dim
    } else {
        St::Plain
    };
    let cmd = if coming {
        lang.pick("kommt", "coming").to_owned()
    } else {
        a.command_line()
    };
    if one_row {
        let cmd_w = cmd.chars().count();
        let label_room = inner.saturating_sub(2 + cmd_w + 2).max(10);
        put_marked(
            c,
            x + 2,
            y,
            label,
            &hit.label,
            base,
            St::AccentBold,
            label_room,
        );
        let cx = x + inner - cmd_w.min(inner.saturating_sub(4));
        put_marked(
            c,
            cx,
            y,
            &cmd,
            &hit.command,
            St::Grey,
            St::AccentBold,
            inner.saturating_sub(4),
        );
    } else {
        put_marked(
            c,
            x + 2,
            y,
            label,
            &hit.label,
            base,
            St::AccentBold,
            inner.saturating_sub(2),
        );
        put_marked(
            c,
            x + 2,
            y + 1,
            &cmd,
            &hit.command,
            St::Dim,
            St::AccentBold,
            inner.saturating_sub(2),
        );
    }
}

/// What the help says about the page on top.
pub struct Help {
    pub page: String,
    pub about: String,
    pub keys: Vec<(&'static str, String)>,
}

/// One sentence and the keys of the page the help was asked on. The home page and the search are in both languages; the pages below the home
/// page are in German, like their texts.
pub fn help_for(app: &App) -> Help {
    let lang = app.lang;
    let t = |de: &str, en: &str| lang.pick(de, en).to_owned();
    let narrow = app.narrow();
    let (page, about, mut keys): (String, String, Vec<(&'static str, String)>) = match app.top() {
        Screen::Start { .. } if narrow => (
            t("Startseite", "Home"),
            t(
                "Die Bereiche von Stonewave mit ihrem Zustand. Enter zeigt, was ein Bereich sagt und kann.",
                "The areas of Stonewave with their state. Enter shows what an area says and can do.",
            ),
            vec![
                ("↑↓", t("Bereich wählen", "select an area")),
                ("Enter", t("Bereich ansehen", "look at the area")),
                ("q", t("Menü beenden", "quit the menu")),
            ],
        ),
        Screen::Start { .. } => (
            t("Startseite", "Home"),
            t(
                "Links die Bereiche mit ihrem Zustand, rechts, was der gewählte Bereich sagt und kann.",
                "The areas with their state on the left; on the right, what the selected area says and can do.",
            ),
            vec![
                ("↑↓", t("Bereich wählen", "select an area")),
                ("Enter →", t("Bereich öffnen", "open the area")),
                ("Tab", t("eine Aktion rechts wählen", "pick an action on the right")),
                ("c", t("Befehl dazu zeigen", "show the command")),
                ("q", t("Menü beenden", "quit the menu")),
            ],
        ),
        Screen::Detail { .. } => (
            t("Bereich", "Area"),
            t(
                "Was dieser Bereich sagt und kann. Enter öffnet ihn; mit ↑↓ wählst du erst eine Aktion.",
                "What this area says and can do. Enter opens it; pick an action first with ↑↓.",
            ),
            vec![
                ("↑↓ Tab", t("Aktion wählen", "pick an action")),
                ("Enter", t("öffnen oder ausführen", "open or run")),
                ("c", t("Befehl dazu zeigen", "show the command")),
                ("Esc", t("zurück", "back")),
            ],
        ),
        Screen::Area { area, .. } => (
            area.label(lang).to_owned(),
            home::coming_sentence(*area, lang).map_or_else(
                || t("Von hier aus erreichst du die Seiten der Firma, der Flotte und des Programms.", "From here you reach the pages of the company, the fleet and the program."),
                str::to_owned,
            ),
            vec![
                ("↑↓", t("wählen", "select")),
                ("Enter", t("ausführen", "do it")),
                ("Esc", t("zurück", "back")),
            ],
        ),
        Screen::Server { .. } | Screen::Report(_) => (
            t("Dieser Computer", "This computer"),
            t(
                "Prüfen und warten: jeder Eintrag startet einen Befehl, den es auch zum Tippen gibt.",
                "Check and maintain: each entry starts a command that also exists to type.",
            ),
            vec![
                ("↑↓", t("wählen oder blättern", "select or scroll")),
                ("Enter", t("ausführen", "run")),
                ("Esc", t("zurück", "back")),
            ],
        ),
        Screen::Main { .. } | Screen::Agent { .. } | Screen::Wizard(_) | Screen::Add(_) => (
            t("Agenten", "Agents"),
            t(
                "Coding-Agenten auf diesem Computer verbinden und ihre Station führen.",
                "Connect coding agents on this computer and run their station.",
            ),
            vec![
                ("↑↓", t("wählen", "select")),
                ("Enter", t("weiter", "continue")),
                ("Esc", t("einen Schritt zurück", "one step back")),
            ],
        ),
        Screen::Confirm(_) => (
            t("Rückfrage", "Question"),
            t(
                "Etwas ändert sich erst nach deinem Ja. Enter ohne Wahl heißt Nein.",
                "Nothing changes before you say yes. Enter without a choice means no.",
            ),
            vec![
                ("↑↓", t("Ja oder Nein", "yes or no")),
                ("Esc", t("Nein, zurück", "no, back")),
            ],
        ),
        _ => (
            t("Seite", "Page"),
            t(
                "Eine Seite des Menüs. Esc geht einen Schritt zurück.",
                "A page of the menu. Esc goes one step back.",
            ),
            vec![("↑↓", t("blättern", "scroll")), ("Esc", t("zurück", "back"))],
        ),
    };
    if matches!(app.top(), Screen::Wizard(w) if matches!(w.step, Step::Name | Step::WaveUrl | Step::KeySource | Step::Workdir))
        || matches!(app.top(), Screen::Add(a) if a.step == AddStep::Name)
    {
        keys.push((
            "F1",
            t(
                "Hilfe (hier tippen / und ? als Text)",
                "help (here / and ? type text)",
            ),
        ));
    } else {
        keys.push(("/", t("alle Aktionen suchen", "search every action")));
        keys.push(("? F1", t("diese Hilfe", "this help")));
    }
    keys.push((
        "Strg-C",
        t("beendet das Menü überall", "quits the menu anywhere"),
    ));
    Help { page, about, keys }
}

fn draw_help(c: &mut Canvas, app: &App) {
    let lang = app.lang;
    let help = help_for(app);
    let bw = 70.min(c.w - 2);
    let inner = bw - 4;
    let about = wrap(&help.about, inner);
    let h_box = (about.len() + help.keys.len() + 6).min(c.h.saturating_sub(2));
    let x = (c.w - bw) / 2;
    let y = (c.h.saturating_sub(h_box)) / 2;
    c.clear_rect(x, y, bw, h_box);
    c.frame(
        x,
        y,
        bw,
        h_box,
        &format!("{} · {}", lang.pick("Hilfe", "Help"), help.page),
    );
    let mut row = y + 1;
    for l in &about {
        if row < y + h_box - 1 {
            c.put(x + 2, row, l, St::Plain);
        }
        row += 1;
    }
    row += 1;
    for (k, text) in &help.keys {
        if row < y + h_box - 2 {
            c.put(x + 2, row, k, St::Accent);
            c.put_clip(x + 2 + 9, row, text, St::Grey, inner.saturating_sub(9));
        }
        row += 1;
    }
    c.put(
        x + 2,
        y + h_box - 2,
        lang.pick("Esc schließt die Hilfe", "Esc closes the help"),
        St::Dim,
    );
}

/// Whether the page on top is drawn by this module.
pub fn draws(app: &App) -> bool {
    matches!(app.top(), Screen::Start { .. } | Screen::Detail { .. })
}
