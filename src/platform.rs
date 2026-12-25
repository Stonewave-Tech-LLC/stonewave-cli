//! Where this program runs, and what to say when the server commands have nothing to do here.
//!
//! `doctor`, `status` and `server …` look at a Linux server (`/etc/os-release`, systemd, `/var/lib/stonewave`). On a Windows PC or a Mac
//! there is nothing to look at, and a red list of failed Linux checks would only frighten. So these commands ask [`gate`] first: on anything
//! but Linux it prints one calm German sentence (or one JSON object with `--json`) and the exit code is [`EXIT_NOT_HERE`].
//! Exceptions on a Windows PC: plain `doctor` runs with the short list of `pc_doctor.rs` ([`has_pc_doctor`]), `connect` enrols the
//! PC with Wave and sets up its background task ([`has_pc_connect`]), `daemon` is that background part ([`has_pc_daemon`]), `status`
//! shows the state of the PC ([`has_pc_status`], `pc_status.rs`), `revoke` disconnects it ([`has_pc_revoke`]), and `server logs` and
//! `server updates` read the PC's own log files and ask Windows whether a restart is needed ([`has_pc_logs`], [`has_pc_updates`]). Still
//! gated there: `doctor --health`, `setup`, `agent-shell` and `revoke --device`. A Mac is gated for all of it.
//!
//! The platform is a parameter ([`Os`]), not a `cfg`: the tests cover Windows, macOS and Linux on every runner.

use std::io::Write;

use crate::lang::Lang;

/// Exit code 4: this command is not for this machine ("hier nicht zuständig"). It is not a finding (1), not a wrong command line (2) and not
/// the refusal of `stonewave update` (3).
pub const EXIT_NOT_HERE: u8 = 4;

/// The system a command runs on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Os {
    Linux,
    Windows,
    Mac,
    /// Anything else (FreeBSD, ...), by the name Rust gives it.
    Other(String),
}

impl Os {
    /// The system this program was built for (`std::env::consts::OS`).
    pub fn current() -> Os {
        Os::from_name(std::env::consts::OS)
    }

    /// `linux`, `windows`, `macos`, or any other name.
    pub fn from_name(name: &str) -> Os {
        match name {
            "linux" => Os::Linux,
            "windows" => Os::Windows,
            "macos" => Os::Mac,
            other => Os::Other(other.to_owned()),
        }
    }

    /// The name in the JSON: `windows`, `macos`, or the other system's own name.
    pub fn name(&self) -> &str {
        match self {
            Os::Linux => "linux",
            Os::Windows => "windows",
            Os::Mac => "macos",
            Os::Other(n) => n,
        }
    }

    /// The calm sentence for a system that is not a Linux server, in German; `None` on Linux. This is the sentence of the JSON, which does
    /// not depend on `--lang`.
    pub fn message(&self) -> Option<&'static str> {
        self.message_in(Lang::De)
    }

    /// The same calm sentence in the language of the text output (`--lang`).
    pub fn message_in(&self, lang: Lang) -> Option<&'static str> {
        match (self, lang) {
            (Os::Linux, _) => None,
            (Os::Windows, Lang::De) => Some(
                "Das ist ein Windows-PC. Server-Befehle sind für Linux-Server; hier verbindest du Agenten (`stonewave agents`).",
            ),
            (Os::Mac, Lang::De) => Some(
                "Das ist ein Mac. Server-Befehle sind für Linux-Server; hier verbindest du Agenten (`stonewave agents`).",
            ),
            (Os::Other(_), Lang::De) => Some(
                "Das ist kein Linux-Server. Server-Befehle sind für Linux-Server; hier verbindest du Agenten (`stonewave agents`).",
            ),
            (Os::Windows, Lang::En) => Some(
                "This is a Windows PC. Server commands are for Linux servers; here you connect agents (`stonewave agents`).",
            ),
            (Os::Mac, Lang::En) => Some(
                "This is a Mac. Server commands are for Linux servers; here you connect agents (`stonewave agents`).",
            ),
            (Os::Other(_), Lang::En) => Some(
                "This is not a Linux server. Server commands are for Linux servers; here you connect agents (`stonewave agents`).",
            ),
        }
    }
}

/// Whether plain `doctor` (and `server check`) runs here instead of the calm sentence: on a Linux server, a Windows PC and a Mac, each
/// with the checks of that system (`checkup.rs`). Of the other server commands only `doctor --health`, `setup`, `agent-shell` and
/// `revoke --device` are still [`gate`]d on Windows, and a Mac is gated for all of them.
pub fn has_doctor(os: &Os) -> bool {
    matches!(os, Os::Linux | Os::Windows | Os::Mac)
}

/// Whether `connect` (also `connect --sign-in-only`) runs here as the connect of a PC instead of the calm sentence: on Windows, yes. It signs
/// in, enrols the PC with Wave and keeps the key for the current user; it needs no administrator rights and sets up no services.
pub fn has_pc_connect(os: &Os) -> bool {
    matches!(os, Os::Windows)
}

/// Whether `status` (and `status --json`) runs here as the status of a PC instead of the calm sentence: on Windows, yes. It only reads the
/// files of the PC and asks Windows about the task; a Mac is gated like for everything else.
pub fn has_pc_status(os: &Os) -> bool {
    matches!(os, Os::Windows)
}

/// Whether `daemon` runs here as the background part of a PC ("PC mode": it reports health and takes nothing in) instead of the calm
/// sentence: on Windows, yes. A Mac is gated for it like for everything else. (`agent-shell` has no meaning on a PC: it stays gated there.)
pub fn has_pc_daemon(os: &Os) -> bool {
    matches!(os, Os::Windows)
}

/// Whether `revoke` runs here as the disconnect of a PC instead of the calm sentence: on Windows, yes. It ends and removes the background
/// task of the current user and needs no administrator rights and no internet; a Mac is gated like for everything else.
pub fn has_pc_revoke(os: &Os) -> bool {
    matches!(os, Os::Windows)
}

/// Whether `server logs` runs here as the reader of the PC's own log files (`pc_logs.rs`) instead of the calm sentence: on Windows, yes. It
/// reads two files of this user and nothing else; a Mac is gated like for everything else.
pub fn has_pc_logs(os: &Os) -> bool {
    matches!(os, Os::Windows)
}

/// Whether `server updates` runs here (`pc_updates.rs`: is a restart needed, read only) instead of the calm sentence: on Windows, yes.
pub fn has_pc_updates(os: &Os) -> bool {
    matches!(os, Os::Windows)
}

/// The JSON a command prints where it is not applicable. `schema` is the command's usual schema name, when it has one.
pub fn not_here_json(os: &Os, schema: Option<&str>) -> serde_json::Value {
    let mut v = serde_json::Map::new();
    if let Some(s) = schema {
        v.insert("schema".into(), s.into());
    }
    v.insert("applicable".into(), false.into());
    v.insert("reason".into(), "not_linux".into());
    v.insert("os".into(), os.name().into());
    v.insert("message".into(), os.message().unwrap_or("").into());
    serde_json::Value::Object(v)
}

/// Asked first by every server command. On Linux: `None`, the command goes on. Elsewhere: prints the one line (or the JSON object) to `out`
/// and returns the exit code to end with, [`EXIT_NOT_HERE`]. Nothing else runs. The text is in `lang`; the JSON is the same in both.
pub fn gate(
    os: &Os,
    json: bool,
    schema: Option<&str>,
    lang: Lang,
    out: &mut impl Write,
) -> Option<u8> {
    let message = os.message_in(lang)?;
    // a reader that went away (`| head`) has nothing left to be told; the answer is the same
    let _ = if json {
        writeln!(out, "{}", not_here_json(os, schema))
    } else {
        writeln!(out, "{message}")
    };
    Some(EXIT_NOT_HERE)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(os: &Os, json: bool, schema: Option<&str>) -> (Option<u8>, String) {
        run_in(os, json, schema, Lang::De)
    }

    fn run_in(os: &Os, json: bool, schema: Option<&str>, lang: Lang) -> (Option<u8>, String) {
        let mut out = Vec::new();
        let code = gate(os, json, schema, lang, &mut out);
        (code, String::from_utf8(out).unwrap())
    }

    #[test]
    fn english_on_request_and_the_json_stays_german() {
        let (code, out) = run_in(&Os::Windows, false, None, Lang::En);
        assert_eq!(code, Some(4));
        assert_eq!(
            out,
            "This is a Windows PC. Server commands are for Linux servers; here you connect agents (`stonewave agents`).
"
        );
        let (_, mac) = run_in(&Os::Mac, false, None, Lang::En);
        assert!(mac.starts_with("This is a Mac. Server commands"), "{mac}");
        let (_, other) = run_in(&Os::from_name("freebsd"), false, None, Lang::En);
        assert!(other.starts_with("This is not a Linux server."), "{other}");
        for os in [Os::Windows, Os::Mac, Os::from_name("freebsd")] {
            assert_eq!(
                run_in(&os, true, Some("x/1"), Lang::En),
                run_in(&os, true, Some("x/1"), Lang::De),
                "the JSON does not depend on --lang"
            );
            assert!(
                os.message_in(Lang::En)
                    .unwrap()
                    .contains("`stonewave agents`")
            );
        }
    }

    #[test]
    fn exit_code_four_is_free() {
        assert_eq!(EXIT_NOT_HERE, 4);
    }

    #[test]
    fn linux_goes_on_and_prints_nothing() {
        assert_eq!(run(&Os::Linux, false, None), (None, String::new()));
        assert_eq!(run(&Os::Linux, true, Some("x/1")), (None, String::new()));
    }

    #[test]
    fn windows_says_one_calm_line() {
        let (code, out) = run(&Os::Windows, false, None);
        assert_eq!(code, Some(4));
        assert_eq!(
            out,
            "Das ist ein Windows-PC. Server-Befehle sind für Linux-Server; hier verbindest du Agenten (`stonewave agents`).\n"
        );
    }

    #[test]
    fn macos_says_mac() {
        let (code, out) = run(&Os::Mac, false, None);
        assert_eq!(code, Some(4));
        assert!(out.starts_with("Das ist ein Mac. Server-Befehle sind für Linux-Server;"));
        assert_eq!(out.lines().count(), 1);
    }

    #[test]
    fn other_systems_are_not_linux_servers() {
        let os = Os::from_name("freebsd");
        let (code, out) = run(&os, false, None);
        assert_eq!(code, Some(4));
        assert!(out.starts_with(
            "Das ist kein Linux-Server. Server-Befehle sind für Linux-Server; hier verbindest du Agenten"
        ));
    }

    #[test]
    fn the_words_are_calm() {
        for os in [Os::Windows, Os::Mac, Os::from_name("freebsd")] {
            let m = os.message().unwrap();
            for bad in ["sudo", "/etc", "fail", "\u{1b}", "root"] {
                assert!(!m.contains(bad), "{m}");
            }
            assert!(m.contains("`stonewave agents`"));
        }
    }

    #[test]
    fn json_names_why_and_where() {
        for (os, name) in [
            (Os::Windows, "windows"),
            (Os::Mac, "macos"),
            (Os::from_name("freebsd"), "freebsd"),
        ] {
            let (code, out) = run(&os, true, Some("stonewave.health/1"));
            assert_eq!(code, Some(4));
            assert_eq!(out.lines().count(), 1);
            let v: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
            assert_eq!(v["schema"], "stonewave.health/1");
            assert_eq!(v["applicable"], false);
            assert_eq!(v["reason"], "not_linux");
            assert_eq!(v["os"], name);
            assert_eq!(v["message"], os.message().unwrap());
        }
    }

    #[test]
    fn json_without_a_usual_schema_has_none() {
        let v = not_here_json(&Os::Windows, None);
        assert!(v.get("schema").is_none());
        assert_eq!(v["applicable"], false);
    }

    #[test]
    fn names_map_both_ways() {
        assert_eq!(Os::from_name("linux"), Os::Linux);
        assert_eq!(Os::from_name("windows"), Os::Windows);
        assert_eq!(Os::from_name("macos"), Os::Mac);
        assert_eq!(Os::current(), Os::from_name(std::env::consts::OS));
    }
}
