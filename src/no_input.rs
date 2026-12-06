//! `--no-input` (and `STONEWAVE_NO_INPUT=1`): the program never asks a question and never opens the menu.
//!
//! `--no-input` only matters where the CLI would otherwise ask: a command that never asks behaves exactly as without it.
//!
//! This is for agents and scripts. Where a command would ask, it stops with exit code 2 and one sentence that names the flag that is missing
//! (`--yes`); with `--json` the same fact is one JSON object (`stonewave.error/1`) on stdout. Nothing is guessed and nothing is done half way:
//! the check comes before anything changes.
//!
//! The switch is global like `--lang`: `main` takes `--no-input` out of the words before any command reads them (but not after a bare `--`,
//! where the words belong to another program) and reads the environment once. Everything that could wait for a key looks at [`on`].

use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::lang::Lang;

/// The environment variable that has the same meaning as `--no-input` when it is `1`.
pub const ENV: &str = "STONEWAVE_NO_INPUT";

/// The exit code of "a wrong command line", which is what a missing flag is.
pub const EXIT_MISSING_FLAG: u8 = 2;

static ON: AtomicBool = AtomicBool::new(false);

/// Whether this run must never ask and never open the menu.
pub fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

/// Turns the switch on or off for this run (`main` does it once; tests of the pieces that ask use it too).
pub fn set(v: bool) {
    ON.store(v, Ordering::Relaxed);
}

/// Whether the value of [`ENV`] asks for it: exactly `1`.
pub fn env_asks(value: Option<&str>) -> bool {
    value == Some("1")
}

/// Takes every `--no-input` out of the words (not after a bare `--`). Returns the rest and whether the flag was there.
pub fn take(raw: Vec<String>) -> (Vec<String>, bool) {
    let mut rest = Vec::with_capacity(raw.len());
    let mut found = false;
    let mut it = raw.into_iter();
    while let Some(a) = it.next() {
        if a == "--" {
            rest.push(a);
            rest.extend(it.by_ref());
            break;
        }
        if a == "--no-input" {
            found = true;
        } else {
            rest.push(a);
        }
    }
    (rest, found)
}

/// The one sentence for a command that would ask: it names what is missing.
pub fn sentence(lang: Lang, command: &str, flag: &str) -> String {
    lang.pick(
        format!(
            "{command} würde hier nachfragen, und mit --no-input wird nie gefragt. Gib {flag} an, wenn du es wirklich willst."
        ),
        format!(
            "{command} would ask here, and --no-input never asks. Add {flag} if you really want it."
        ),
    )
}

/// The same fact as one JSON object, the same in both languages (the sentence is English, like the other errors of the JSON outputs).
pub fn json(command: &str, flag: &str) -> serde_json::Value {
    serde_json::json!({
        "schema": "stonewave.error/1",
        "error": "needs_flag",
        "command": command,
        "missing": flag,
        "message": sentence(Lang::En, command, flag),
    })
}

/// Stops a command that would ask: one sentence on stderr (one JSON object on stdout with `json`) and exit code 2. The caller has not
/// changed anything yet.
pub fn refuse(lang: Lang, json_mode: bool, command: &str, flag: &str) -> ExitCode {
    if json_mode {
        println!("{}", json(command, flag));
    } else {
        eprintln!("stonewave: {}", sentence(lang, command, flag));
    }
    ExitCode::from(EXIT_MISSING_FLAG)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn the_flag_is_taken_out_wherever_it_stands() {
        assert_eq!(take(w(&["doctor"])), (w(&["doctor"]), false));
        assert_eq!(take(w(&["--no-input", "update"])), (w(&["update"]), true));
        assert_eq!(
            take(w(&["agent", "disconnect", "--no-input", "--yes"])),
            (w(&["agent", "disconnect", "--yes"]), true)
        );
    }

    #[test]
    fn words_after_a_bare_double_dash_are_left_alone() {
        assert_eq!(
            take(w(&["agent", "run", "--", "tool", "--no-input"])),
            (w(&["agent", "run", "--", "tool", "--no-input"]), false)
        );
    }

    #[test]
    fn only_a_one_in_the_environment_counts() {
        assert!(env_asks(Some("1")));
        for v in [None, Some(""), Some("0"), Some("true"), Some("yes")] {
            assert!(!env_asks(v), "{v:?}");
        }
    }

    #[test]
    fn the_sentence_names_the_command_and_the_flag_in_both_languages() {
        let de = sentence(Lang::De, "logout", "--yes");
        let en = sentence(Lang::En, "logout", "--yes");
        assert!(de.contains("logout") && de.contains("--yes") && de.contains("nie gefragt"));
        assert!(en.contains("logout") && en.contains("--yes") && en.contains("never asks"));
        assert!(!de.contains('\n') && !en.contains('\n'));
    }

    #[test]
    fn the_json_is_one_object_and_does_not_depend_on_the_language() {
        let v = json("update", "--yes");
        assert_eq!(v["schema"], "stonewave.error/1");
        assert_eq!(v["error"], "needs_flag");
        assert_eq!(v["missing"], "--yes");
        assert_eq!(v["command"], "update");
        assert!(!v.to_string().contains('\n'));
    }
}
