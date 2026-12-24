//! Handing the terminal to another program from the menu, behind a switch, to try it out.
//!
//! With `STONEWAVE_ELARA_PREVIEW` set to the full path of a program, the Elara row shows an arrow; Enter fills it like a
//! loading bar and then that program gets the whole terminal. Nothing is downloaded or installed. When it ends (on its
//! own, by Ctrl-C, or by crashing) the terminal is put back exactly as it was and the menu is where it was left, with
//! Elara chosen. Without the variable the menu is what it always was.
//!
//! The program is started as `<program> --from-menu X Y H`: where the arrow is (column, pixel row and height in pixel
//! rows, two pixel rows to a text row), so it can carry on from there. Without an arrow on screen it gets no words.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::time::Duration;

use crate::style::{Rgb, pal};

/// The switch.
pub const SWITCH: &str = "STONEWAVE_ELARA_PREVIEW";

/// How long the arrow takes to fill, and how long "ready" stays before the handover.
pub const LOAD: Duration = Duration::from_millis(1200);
pub const READY: Duration = Duration::from_millis(250);

/// The program to hand over to: only a full path to a file counts.
pub fn program(get: &dyn Fn(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    let path = PathBuf::from(get(SWITCH)?);
    (path.is_absolute() && path.is_file()).then_some(path)
}

// ------------------------------------------------------------------ running it

/// How the other program ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    Fine,
    /// By Ctrl-C.
    Interrupted,
    /// With an error or a crash; the code, when there is one.
    Failed(Option<i32>),
    NotStarted,
}

fn interrupted(status: ExitStatus) -> bool {
    #[cfg(windows)]
    {
        // STATUS_CONTROL_C_EXIT
        status.code() == Some(0xC000_013A_u32.cast_signed())
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        status.signal() == Some(libc::SIGINT) || status.code() == Some(130)
    }
}

/// Runs the program with the terminal as it is. The caller has taken care of the terminal and of Ctrl-C.
pub fn run(program: &Path, args: &[String]) -> Ended {
    match Command::new(program).args(args).status() {
        Ok(s) if s.success() => Ended::Fine,
        Ok(s) if interrupted(s) => Ended::Interrupted,
        Ok(s) => Ended::Failed(s.code()),
        Err(_) => Ended::NotStarted,
    }
}

/// What a program that owned the screen may have left on: synchronised output, colours, mouse and paste reporting, a
/// scroll region, no line wrap, a hidden cursor. The alternate screen is left alone: whichever screen a failed program
/// wrote its last words on, they stay in view until the menu takes over. Resetting the scroll region sends the cursor
/// home, so its place is kept around that.
pub const RESET: &str = "\x1b[?2026l\x1b[0m\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?2004l\x1b7\x1b[r\x1b8\x1b[?7h\x1b[?25h";

/// Before the handover: the cursor to the bottom line, emptied, so a program that only prints lines starts under the
/// menu's picture and not in the middle of it.
pub const BELOW: &str = "\x1b[999;1H\x1b[2K";

/// The modes of the terminal, to put them back after the program, however it left them.
pub struct Modes(sys::Saved);

impl Modes {
    pub fn save() -> Modes {
        Modes(sys::save())
    }

    pub fn restore(&self) {
        sys::restore(&self.0);
    }
}

#[cfg(windows)]
mod sys {
    use std::ffi::c_void;

    unsafe extern "system" {
        fn GetStdHandle(which: u32) -> *mut c_void;
        fn GetConsoleMode(handle: *mut c_void, mode: *mut u32) -> i32;
        fn SetConsoleMode(handle: *mut c_void, mode: u32) -> i32;
    }

    /// Input and output.
    const HANDLES: [u32; 2] = [-10_i32 as u32, -11_i32 as u32];

    pub struct Saved([Option<u32>; 2]);

    pub fn save() -> Saved {
        Saved(HANDLES.map(|which| {
            let mut mode = 0;
            // SAFETY: `mode` outlives the call; a handle that is no console makes it fail.
            (unsafe { GetConsoleMode(GetStdHandle(which), &raw mut mode) } != 0).then_some(mode)
        }))
    }

    pub fn restore(saved: &Saved) {
        for (which, mode) in HANDLES.into_iter().zip(saved.0) {
            if let Some(mode) = mode {
                // SAFETY: no pointers involved.
                unsafe { SetConsoleMode(GetStdHandle(which), mode) };
            }
        }
    }
}

#[cfg(unix)]
mod sys {
    pub struct Saved(Option<libc::termios>);

    pub fn save() -> Saved {
        // SAFETY: an all-zero termios is a valid place to read into.
        unsafe {
            let mut t: libc::termios = std::mem::zeroed();
            Saved((libc::tcgetattr(libc::STDIN_FILENO, &raw mut t) == 0).then_some(t))
        }
    }

    pub fn restore(saved: &Saved) {
        if let Some(t) = &saved.0 {
            // SAFETY: `t` is what tcgetattr gave.
            unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, t) };
        }
    }
}

// ------------------------------------------------------------------ the arrow

const ARROW: &[u8] = include_bytes!("arrow-51x64.rgba");

struct Img {
    w: usize,
    h: usize,
    d: Vec<u8>,
}

/// Half the size, colours weighted by opacity.
fn halved(m: &Img) -> Img {
    let (w, h) = (m.w / 2, m.h / 2);
    let mut d = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let (mut sum, mut a) = ([0.0f64; 3], 0.0f64);
            for (i, j) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let k = ((y * 2 + j) * m.w + x * 2 + i) * 4;
                let q = f64::from(m.d[k + 3]);
                for (c, s) in sum.iter_mut().enumerate() {
                    *s += f64::from(m.d[k + c]) * q;
                }
                a += q;
            }
            let k = (y * w + x) * 4;
            if a > 0.0 {
                for (c, s) in sum.iter().enumerate() {
                    d[k + c] = (s / a) as u8;
                }
            }
            d[k + 3] = (a / 4.0) as u8;
        }
    }
    Img { w, h, d }
}

/// Where the arrow is: the middle column, the middle pixel row and the height in pixel rows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    pub x: f64,
    pub y: f64,
    pub h: f64,
}

impl Place {
    /// The words for the program that carries on from here.
    pub fn args(&self) -> Vec<String> {
        vec![
            "--from-menu".into(),
            format!("{:.2}", self.x),
            format!("{:.2}", self.y),
            format!("{:.2}", self.h),
        ]
    }
}

/// One character cell of the arrow: the character, its colour and the colour behind it.
pub type Cell = (usize, usize, char, Rgb, Option<Rgb>);

const GROUND: Rgb = Rgb(8, 14, 23);

/// The arrow at `at`. `loading`: how far the bar is (0 to 1); without it the arrow rests, half lit.
pub fn arrow(at: Place, loading: Option<f32>) -> Vec<Cell> {
    // the ripple on the fill line runs with the bar
    let t = f64::from(loading.unwrap_or(0.0)) * LOAD.as_secs_f64();
    let large = Img {
        w: 51,
        h: 64,
        d: ARROW.to_vec(),
    };
    let small = halved(&large);
    let m = if small.h as f64 >= at.h * 1.6 {
        &small
    } else {
        &large
    };
    let (mw, mh) = (m.w as f64, m.h as f64);
    let s = at.h / mh;
    let half_w = mw * s / 2.0;
    // the fill rises from the bottom, gently at both ends
    let fill = loading.map(|p| {
        let p = f64::from(p.clamp(0.0, 1.0));
        p * p * (3.0 - 2.0 * p)
    });
    let x0 = (at.x - half_w).floor().max(0.0) as usize;
    let x1 = (at.x + half_w).ceil().max(0.0) as usize;
    let y0 = (at.y - at.h / 2.0).floor().max(0.0) as usize / 2;
    let y1 = ((at.y + at.h / 2.0).ceil().max(0.0) as usize).div_ceil(2);
    let pixel = |x: usize, y: usize| -> Option<Rgb> {
        let (mut sum, mut q, mut up) = ([0.0f64; 3], 0.0f64, 0.0f64);
        for j in 0..3 {
            for i in 0..3 {
                let u = (x as f64 + (f64::from(i) + 0.5) / 3.0 - at.x) / s + mw / 2.0;
                let v = (y as f64 + (f64::from(j) + 0.5) / 3.0 - (at.y - at.h / 2.0)) / s;
                if u < 0.0 || v < 0.0 || u >= mw || v >= mh {
                    continue;
                }
                let k = (v as usize * m.w + u as usize) * 4;
                let d = f64::from(m.d[k + 3]);
                for (n, c) in sum.iter_mut().enumerate() {
                    *c += f64::from(m.d[k + n]) * d;
                }
                q += d;
                if fill.is_some_and(|f| v / mh >= 1.0 - f) {
                    up += d;
                }
            }
        }
        let cover = q / (255.0 * 9.0);
        if cover < 0.15 {
            return None;
        }
        let colour = Rgb((sum[0] / q) as u8, (sum[1] / q) as u8, (sum[2] / q) as u8);
        let lit = match fill {
            // resting
            None => 0.55,
            Some(_) => 0.2 + 0.8 * (up / q),
        };
        let mut c = GROUND.mix(colour, (cover.min(1.0) * lit) as f32);
        // a bright ripple rides on the fill line
        if let Some(f) = fill
            && f > 0.0
            && f < 1.0
        {
            let line = at.y + at.h / 2.0 - at.h * f;
            let wave = line + (x as f64 + t * 9.0).sin() * 0.7;
            if (y as f64 + 0.5 - wave).abs() < 0.6 {
                c = c.mix(pal::FOAM, 0.45);
            }
        }
        Some(c)
    };
    let mut cells = Vec::new();
    for row in y0..y1 {
        for x in x0..x1 {
            match (pixel(x, row * 2), pixel(x, row * 2 + 1)) {
                (None, None) => {}
                (Some(a), None) => cells.push((x, row, '▀', a, None)),
                (None, Some(b)) => cells.push((x, row, '▄', b, None)),
                (Some(a), Some(b)) => cells.push((x, row, '▀', a, Some(b))),
            }
        }
    }
    cells
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    const AT: Place = Place {
        x: 30.0,
        y: 20.0,
        h: 26.0,
    };

    #[test]
    fn only_a_full_path_to_a_file_switches_it_on() {
        let me = std::env::current_exe().unwrap();
        let with = |v: Option<OsString>| program(&move |k| (k == SWITCH).then(|| v.clone())?);
        assert_eq!(with(Some(me.clone().into())), Some(me.clone()));
        assert_eq!(with(None), None);
        assert_eq!(with(Some("".into())), None);
        assert_eq!(with(Some(me.file_name().unwrap().into())), None);
        assert_eq!(with(Some(me.parent().unwrap().into())), None);
        assert_eq!(with(Some(me.with_extension("gone").into())), None);
    }

    #[test]
    fn the_arrow_stays_in_its_box_and_fills_from_the_bottom() {
        let resting = arrow(AT, None);
        assert!(resting.len() > 80, "{}", resting.len());
        for (x, y, ..) in &resting {
            assert!((19..=41).contains(x) && (3..=17).contains(y), "{x} {y}");
        }
        let bright = |cells: &[Cell], rows: std::ops::Range<usize>| -> u32 {
            cells
                .iter()
                .filter(|c| rows.contains(&c.1))
                .map(|c| u32::from(c.3.1))
                .sum()
        };
        let (empty, half) = (arrow(AT, Some(0.0)), arrow(AT, Some(0.5)));
        assert_eq!(bright(&empty, 3..8), bright(&half, 3..8), "the top waits");
        assert!(bright(&half, 13..18) > bright(&empty, 13..18) * 2);
    }

    #[test]
    fn the_words_say_where_the_arrow_is() {
        assert_eq!(AT.args(), ["--from-menu", "30.00", "20.00", "26.00"]);
    }
}
