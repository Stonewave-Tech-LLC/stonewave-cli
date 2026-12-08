//! The first moments of the menu: the banner and its wave, then the start page.
//!
//! It plays on a live terminal with colour, and not in CI. The first start of each version plays the whole wave; after that a short one.
//! Which version was seen is one small file in the per-user config folder. Anything that goes wrong with that file is ignored: the menu
//! never waits for it and never fails because of it.

use std::io::Read;
use std::path::PathBuf;
use std::time::Duration;

use crate::agent::dirs::Dirs;
use crate::agent::key::atomic_write;

/// The whole wave: the first start of a version.
pub const FULL: Duration = Duration::from_millis(1250);
/// The short wave: every later start.
pub const SHORT: Duration = Duration::from_millis(500);

/// The file that says which version has played the whole wave (in the config folder, next to the keys).
const MARKER: &str = "banner-seen";

/// Whether the wave may play at all: `get` reads one environment variable, `width` is the number of columns of the terminal.
/// Off for `NO_COLOR`, `TERM=dumb`, `STONEWAVE_NO_ANIM` and `CI` (when set and not empty), and on a terminal too narrow for the banner.
pub fn enabled(get: &dyn Fn(&str) -> Option<String>, width: usize) -> bool {
    let set = |name: &str| get(name).is_some_and(|v| !v.is_empty());
    !set("NO_COLOR")
        && !get("TERM").is_some_and(|t| t.eq_ignore_ascii_case("dumb"))
        && !set("STONEWAVE_NO_ANIM")
        && !set("CI")
        && crate::banner::fits_width(width)
}

/// How long the wave plays for a marker that says `seen` (the content of the file, if there was one).
pub fn length(seen: Option<&str>) -> Duration {
    if seen.is_some_and(|s| s.trim() == crate::VERSION) {
        SHORT
    } else {
        FULL
    }
}

/// Decides how long the wave plays (`None`: not at all) and, when it is the whole wave, notes the version as seen.
pub fn begin(dirs: &Dirs, get: &dyn Fn(&str) -> Option<String>, width: usize) -> Option<Duration> {
    if !enabled(get, width) {
        return None;
    }
    let len = length(read_marker(dirs).as_deref());
    if len == FULL {
        remember(dirs);
    }
    Some(len)
}

fn marker(dirs: &Dirs) -> PathBuf {
    dirs.config.join(MARKER)
}

/// What the marker says. A marker that is missing, not a plain file (a folder, a pipe), too long or not text reads as none.
fn read_marker(dirs: &Dirs) -> Option<String> {
    let path = marker(dirs);
    if !std::fs::symlink_metadata(&path).ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    std::fs::File::open(&path)
        .ok()?
        .take(64)
        .read_to_string(&mut text)
        .ok()?;
    Some(text)
}

/// Writes the version into the marker. Errors are ignored on purpose.
fn remember(dirs: &Dirs) {
    if !mine(&dirs.config) {
        return;
    }
    let made = make_dir(&dirs.config);
    if made.is_ok() {
        let _ = atomic_write(&marker(dirs), crate::VERSION.as_bytes(), 0o600);
    }
}

/// Whether the folder (or, when it is not there yet, the nearest one above it that is) belongs to the user running this: nothing is
/// written for somebody else (a `sudo` that kept the other person's `HOME`).
#[cfg(unix)]
fn mine(dir: &std::path::Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Some(existing) = dir.ancestors().find(|p| p.exists()) else {
        return false;
    };
    // SAFETY: geteuid has no arguments and cannot fail.
    std::fs::metadata(existing).is_ok_and(|m| m.uid() == unsafe { libc::geteuid() })
}

#[cfg(not(unix))]
fn mine(_: &std::path::Path) -> bool {
    true
}

/// Makes the config folder if it is not there: private to the user on Unix, like the other places this tool writes to.
fn make_dir(dir: &std::path::Path) -> std::io::Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::key::testdir::TempDir;
    use std::collections::HashMap;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let m: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |k| m.get(k).cloned()
    }

    const WIDE: usize = 100;

    #[test]
    fn plays_on_a_clean_environment_and_a_wide_terminal() {
        assert!(enabled(&env(&[]), WIDE));
        assert!(enabled(&env(&[("TERM", "xterm-256color")]), WIDE));
        // set but empty counts as not set
        assert!(enabled(
            &env(&[("NO_COLOR", ""), ("CI", ""), ("STONEWAVE_NO_ANIM", "")]),
            WIDE
        ));
    }

    #[test]
    fn each_switch_turns_it_off() {
        for pair in [
            ("NO_COLOR", "1"),
            ("TERM", "dumb"),
            ("TERM", "DUMB"),
            ("STONEWAVE_NO_ANIM", "1"),
            ("CI", "true"),
        ] {
            assert!(!enabled(&env(&[pair]), WIDE), "{pair:?}");
        }
    }

    #[test]
    fn a_terminal_too_narrow_for_the_banner_gets_none() {
        assert!(!enabled(&env(&[]), 40));
        assert!(enabled(&env(&[]), crate::banner::WIDTH + 4));
        assert!(!enabled(&env(&[]), crate::banner::WIDTH + 3));
    }

    #[test]
    fn full_for_a_new_version_short_for_the_same_one() {
        assert_eq!(length(None), FULL);
        assert_eq!(length(Some("")), FULL);
        assert_eq!(length(Some("0.0.0-other")), FULL);
        assert_eq!(length(Some(crate::VERSION)), SHORT);
        assert_eq!(length(Some(&format!("{}\n", crate::VERSION))), SHORT);
        assert!(FULL < Duration::from_millis(1500));
    }

    #[test]
    fn the_first_start_plays_the_whole_wave_and_notes_the_version() {
        let t = TempDir::new("intro-first");
        let dirs = Dirs::under(t.path());
        assert_eq!(begin(&dirs, &env(&[]), WIDE), Some(FULL));
        assert_eq!(
            std::fs::read_to_string(marker(&dirs)).unwrap(),
            crate::VERSION
        );
        // the next start of the same version is the short one
        assert_eq!(begin(&dirs, &env(&[]), WIDE), Some(SHORT));
    }

    #[test]
    fn another_version_plays_the_whole_wave_again_and_replaces_the_note() {
        let t = TempDir::new("intro-other");
        let dirs = Dirs::under(t.path());
        std::fs::create_dir_all(&dirs.config).unwrap();
        std::fs::write(marker(&dirs), "0.0.1-other").unwrap();
        assert_eq!(begin(&dirs, &env(&[]), WIDE), Some(FULL));
        assert_eq!(
            std::fs::read_to_string(marker(&dirs)).unwrap(),
            crate::VERSION
        );
    }

    #[test]
    fn a_note_of_the_same_version_is_not_written_again() {
        let t = TempDir::new("intro-same");
        let dirs = Dirs::under(t.path());
        std::fs::create_dir_all(&dirs.config).unwrap();
        // a trailing newline survives only if the file is left alone
        let text = format!("{}\n", crate::VERSION);
        std::fs::write(marker(&dirs), &text).unwrap();
        assert_eq!(begin(&dirs, &env(&[]), WIDE), Some(SHORT));
        assert_eq!(std::fs::read_to_string(marker(&dirs)).unwrap(), text);
    }

    #[test]
    fn nothing_is_read_or_written_when_it_is_off() {
        let t = TempDir::new("intro-off");
        let dirs = Dirs::under(t.path());
        assert_eq!(begin(&dirs, &env(&[("CI", "1")]), WIDE), None);
        assert_eq!(begin(&dirs, &env(&[("NO_COLOR", "1")]), WIDE), None);
        assert_eq!(begin(&dirs, &env(&[]), 30), None);
        assert!(!dirs.config.exists());
    }

    #[test]
    fn a_note_that_is_a_folder_is_ignored_and_nothing_fails() {
        let t = TempDir::new("intro-folder");
        let dirs = Dirs::under(t.path());
        std::fs::create_dir_all(marker(&dirs)).unwrap();
        // reads as none (the whole wave), the write fails quietly, the folder stays
        assert_eq!(begin(&dirs, &env(&[]), WIDE), Some(FULL));
        assert!(marker(&dirs).is_dir());
        assert_eq!(begin(&dirs, &env(&[]), WIDE), Some(FULL));
    }

    #[test]
    fn a_config_path_that_is_a_file_is_ignored_and_nothing_fails() {
        let t = TempDir::new("intro-blocked");
        let dirs = Dirs::under(t.path());
        std::fs::create_dir_all(dirs.config.parent().unwrap()).unwrap();
        std::fs::write(&dirs.config, "not a folder").unwrap();
        assert_eq!(begin(&dirs, &env(&[]), WIDE), Some(FULL));
        assert!(dirs.config.is_file());
    }

    #[test]
    fn a_long_or_odd_note_reads_as_none() {
        let t = TempDir::new("intro-odd");
        let dirs = Dirs::under(t.path());
        std::fs::create_dir_all(&dirs.config).unwrap();
        std::fs::write(marker(&dirs), vec![0xff_u8, 0xfe, 0x00]).unwrap();
        assert_eq!(read_marker(&dirs), None);
        std::fs::write(marker(&dirs), "x".repeat(10_000)).unwrap();
        assert_eq!(length(read_marker(&dirs).as_deref()), FULL);
    }

    #[cfg(unix)]
    #[test]
    fn the_folder_and_the_file_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let t = TempDir::new("intro-mode");
        let dirs = Dirs::under(t.path());
        begin(&dirs, &env(&[]), WIDE);
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dirs.config), 0o700);
        assert_eq!(mode(&marker(&dirs)), 0o600);
    }
}
