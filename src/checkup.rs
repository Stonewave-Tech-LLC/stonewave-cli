//! `stonewave doctor`: one report about this computer, in four groups, the same on Linux, Windows and macOS: this machine, the
//! connection, the agents, and the state of this program.
//!
//! It only reads. Nothing is repaired, deleted, signed in or changed. Every yellow or red line has one sentence that says what is wrong
//! and one that says what helps; what cannot be known is said to be unknown and is never shown as fine.
//!
//! The older lists of checks stay what they were (`doctor::CHECKS` is also the precheck of `setup` and the health report of a server,
//! `pc_doctor::PC_CHECKS` the health report of a PC): this report takes them over row by row and adds its own rows around them.
//!
//! Every row has a `code` and `facts` where its sentences are made here, so that the menu can say them in German from the English JSON
//! ([`detail_for`], [`advice_for`]).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use serde_json::{Value, json};

use crate::agent::dirs::Dirs;
use crate::agent::engine::Engine;
use crate::agent::exec::Exec;
use crate::agent::state::{self, State};
use crate::agent::vault::Vault;
use crate::agent::{self, MakeHttp, manage, signin, station, station_run};
use crate::connect::Account;
use crate::doctor::{self, Check, Def, Level, Probe, Ran};
use crate::lang::Lang;
use crate::platform::Os;
use crate::style::{ColorMode, pal};
use crate::term::{Result, Term, json_escape};
use crate::ui::{DETAIL, INDENT, pulse_dot};

/// Below this much free space a volume is red.
const DISK_RED_MB: u64 = 5 * 1024;
/// A volume is yellow below a tenth of its size or below this, whichever is smaller.
const DISK_YELLOW_CAP_MB: u64 = 50 * 1024;
/// A clock that differs from the account service by more than this is yellow.
const CLOCK_TOLERANCE_S: i64 = 120;
/// How long an agent program may take to show its help, and to answer about its sign-in.
const HELP_TIMEOUT: Duration = Duration::from_secs(10);
const STATUS_TIMEOUT: Duration = Duration::from_secs(15);
/// The part of a wake log that is looked at.
const WAKE_LOG_MAX: u64 = 2 * 1024 * 1024;

// ------------------------------------------------------------------ the rule for the disk

/// The level of a volume with `free_mb` of `total_mb` free: red below 5 GB; yellow below 10 % of the volume or 50 GB, whichever is
/// smaller. `None`: the size is not known and the free space alone does not decide.
pub fn disk_level(free_mb: u64, total_mb: Option<u64>) -> Option<Level> {
    if free_mb < DISK_RED_MB {
        return Some(Level::Fail);
    }
    // the threshold is never more than the cap, so this much is enough on a volume of any size
    if free_mb >= DISK_YELLOW_CAP_MB {
        return Some(Level::Ok);
    }
    let total = total_mb.filter(|t| *t > 0)?;
    Some(if free_mb.saturating_mul(10) < total {
        Level::Warn
    } else {
        Level::Ok
    })
}

// ------------------------------------------------------------------ rows

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Machine,
    Connection,
    Agents,
    Cli,
}

impl Group {
    /// The name in the JSON.
    pub fn name(self) -> &'static str {
        match self {
            Group::Machine => "machine",
            Group::Connection => "connection",
            Group::Agents => "agents",
            Group::Cli => "cli",
        }
    }

    fn title(self, lang: Lang) -> &'static str {
        match self {
            Group::Machine => lang.pick("Rechner", "This machine"),
            Group::Connection => lang.pick("Verbindung", "Connection"),
            Group::Agents => lang.pick("Agenten", "Agents"),
            Group::Cli => "Stonewave CLI",
        }
    }
}

/// An English text and its German.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Text {
    pub en: String,
    pub de: String,
}

impl Text {
    fn get(&self, lang: Lang) -> &str {
        lang.pick(&self.de, &self.en)
    }
}

fn text(en: impl Into<String>, de: impl Into<String>) -> Text {
    Text {
        en: en.into(),
        de: de.into(),
    }
}

/// What is wrong and what helps, one sentence each.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Advice {
    pub problem: Text,
    pub help: Text,
}

/// One row of the report.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub id: String,
    pub group: Group,
    pub label: Text,
    pub level: Level,
    /// It could not be found out. Never shown as fine.
    pub unknown: bool,
    pub detail: Text,
    /// Only for a yellow or red row.
    pub advice: Option<Advice>,
    pub code: Option<&'static str>,
    /// The values the sentences are made of (`null` when there are none). Never a key, a token or a path of the profile.
    pub facts: Value,
}

fn level_name(l: Level) -> &'static str {
    match l {
        Level::Ok => "ok",
        Level::Warn => "warn",
        Level::Fail => "fail",
        Level::Info => "info",
    }
}

fn needs_advice(l: Level) -> bool {
    matches!(l, Level::Warn | Level::Fail)
}

/// A row whose sentences are made here from its code.
fn item(
    id: impl Into<String>,
    group: Group,
    label: Text,
    level: Level,
    code: &'static str,
    facts: Value,
) -> Item {
    Item {
        id: id.into(),
        group,
        label,
        level,
        unknown: code.ends_with("_unknown"),
        detail: detail_for(code, &facts).unwrap_or_else(|| text(code, code)),
        advice: needs_advice(level)
            .then(|| advice_for(code, &facts))
            .flatten(),
        code: Some(code),
        facts,
    }
}

/// A row of one of the older lists: its sentences stay, a yellow or red one gets its two sentences on top.
pub(crate) fn from_check(group: Group, c: Check) -> Item {
    let (code, facts) = match classify(&c) {
        Some((code, facts)) => (Some(code), facts),
        None => (None, Value::Null),
    };
    Item {
        id: c.id.to_owned(),
        group,
        label: text(c.label, c.label_de),
        level: c.level,
        unknown: c.detail.starts_with("unknown") || c.detail.ends_with("version unknown"),
        advice: code.and_then(|code| advice_for(code, &facts)),
        detail: text(c.detail, c.detail_de),
        code,
        facts,
    }
}

/// Which problem a yellow or red row of the older lists is, by its English sentence.
fn classify(c: &Check) -> Option<(&'static str, Value)> {
    if !needs_advice(c.level) {
        return None;
    }
    let d = c.detail.as_str();
    let first = |s: &str| s.split(" · ").next().unwrap_or(s).to_owned();
    let before = |s: &str| s.split_once(" not reachable").map_or(s, |x| x.0).to_owned();
    Some(match c.id {
        "os" if d.starts_with("no /etc/os-release") => ("os_not_linux", Value::Null),
        "os" if d.starts_with("unknown") => ("os_unknown", Value::Null),
        "os" if d.contains("not tested yet") => ("os_untested", json!({"name": first(d)})),
        "os" => ("os_old_windows", Value::Null),
        "arch" if d.starts_with("unknown") => ("arch_unknown", Value::Null),
        "arch" => ("arch_unsupported", json!({"arch": first(d)})),
        "systemd" => ("systemd_missing", Value::Null),
        "agent_ssh" if d.starts_with("port ") => ("agent_ssh_port_taken", Value::Null),
        "agent_ssh" if d.starts_with("meant to be off") => ("agent_ssh_still_on", Value::Null),
        "agent_ssh" => ("agent_ssh_down", Value::Null),
        "openssh" if d.starts_with("no sshd") => ("openssh_missing", Value::Null),
        "openssh" if d.contains("needs") => ("openssh_old", Value::Null),
        "openssh" => ("openssh_unknown", Value::Null),
        "clock" if d.starts_with("not synchronized") => ("clock_unsynced", Value::Null),
        "clock" => ("clock_sync_unknown", Value::Null),
        "outbound" if d.starts_with("account reachable") => (
            "outbound_relay",
            json!({"address": before(d.split_once("relay ").map_or(d, |x| x.1))}),
        ),
        "outbound" if d.starts_with("no direct connection") => ("outbound_proxy", Value::Null),
        "outbound" => ("outbound_blocked", json!({"address": before(d)})),
        "curl" if d.starts_with("curl.exe not found") => ("curl_missing", Value::Null),
        "curl" => ("curl_unknown", Value::Null),
        "task" if d.starts_with("the background task is missing") => ("task_missing", Value::Null),
        "task" if d.starts_with("the line to Wave has stopped") => ("task_address", Value::Null),
        "task" if d == crate::pc_service::relay_not_enabled_line(Lang::En) => {
            ("task_not_enabled", Value::Null)
        }
        "task" => ("task_down", Value::Null),
        _ => return None,
    })
}

// ------------------------------------------------------------------ the sentences

struct Facts<'a>(&'a Value);

impl Facts<'_> {
    /// A short text of the facts, without control characters.
    fn s(&self, key: &str) -> String {
        crate::agent::key::scrub(self.0[key].as_str().unwrap_or(""))
            .chars()
            .filter(|c| !c.is_control())
            .take(80)
            .collect()
    }

    fn n(&self, key: &str) -> Option<i64> {
        self.0[key].as_i64()
    }
}

/// "22 GB", "4.9 GB": whole above 10 GB, one decimal below, always rounded down.
fn gb(mb: i64, lang: Lang) -> String {
    let mb = mb.max(0);
    if mb >= 10 * 1024 {
        format!("{} GB", mb / 1024)
    } else {
        let tenths = mb * 10 / 1024;
        format!("{}{}{} GB", tenths / 10, lang.pick(",", "."), tenths % 10)
    }
}

fn age(seconds: i64) -> Text {
    let s = seconds.max(0);
    if s < 60 {
        text("just now", "gerade eben")
    } else if s < 3600 {
        text(
            format!("{} min ago", s / 60),
            format!("vor {} Min.", s / 60),
        )
    } else if s < 86_400 {
        text(
            format!("{} h ago", s / 3600),
            format!("vor {} Std.", s / 3600),
        )
    } else if s < 2 * 86_400 {
        text("1 day ago", "vor 1 Tag")
    } else {
        text(
            format!("{} days ago", s / 86_400),
            format!("vor {} Tagen", s / 86_400),
        )
    }
}

/// The volume as it is named in a sentence.
fn volume(f: &Facts<'_>) -> Text {
    match f.s("volume").as_str() {
        "home" => text(
            "the volume of your home folder",
            "dem Laufwerk deines Benutzerordners",
        ),
        "" => text("the system drive", "dem Systemlaufwerk"),
        v => text(v, v),
    }
}

fn engine_label(name: &str) -> Text {
    Engine::parse(name).map_or_else(
        || text(name, name),
        |e| text(e.label_in(Lang::En), e.label_in(Lang::De)),
    )
}

fn key_words(state: &str) -> Text {
    match state {
        "accepted" => text("key accepted by Wave", "Schlüssel von Wave angenommen"),
        "refused" => text("key refused by Wave", "Schlüssel von Wave abgelehnt"),
        "missing" => text("no key file", "keine Schlüsseldatei"),
        "unreadable" => text("key file not readable", "Schlüsseldatei nicht lesbar"),
        _ => text(
            "unknown whether Wave accepts the key",
            "unbekannt, ob Wave den Schlüssel annimmt",
        ),
    }
}

/// The short words of a row made here; `None` for the codes of the older rows, which keep their own.
pub fn detail_for(code: &str, facts: &Value) -> Option<Text> {
    let f = Facts(facts);
    Some(match code {
        "disk_ok" | "disk_size_unknown" | "disk_low" | "disk_critical" => {
            let mb = f.n("free_mb").unwrap_or(0);
            let v = volume(&f);
            let only = matches!(code, "disk_low" | "disk_critical");
            let tail = if code == "disk_size_unknown" {
                (
                    " · unknown whether that is enough (the size of the volume could not be read)",
                    " · unbekannt, ob das reicht (die Größe ließ sich nicht lesen)",
                )
            } else {
                ("", "")
            };
            text(
                format!(
                    "{}{mb} MB free on {}{}",
                    if only { "only " } else { "" },
                    v.en,
                    tail.0
                ),
                format!(
                    "{}{mb} MB frei auf {}{}",
                    if only { "nur " } else { "" },
                    v.de,
                    tail.1
                ),
            )
        }
        "disk_unknown" => text(
            "unknown (the free space could not be read)",
            "unbekannt (der freie Platz ließ sich nicht lesen)",
        ),
        "restart_none" => text("no restart needed", "kein Neustart nötig"),
        "restart_pending" => text(
            "a restart is needed to finish updates",
            "ein Neustart ist nötig, um Updates abzuschließen",
        ),
        "restart_unknown" => match f.s("system").as_str() {
            "windows" => text(
                "unknown (Windows did not say whether a restart is needed)",
                "unbekannt (Windows hat nicht gesagt, ob ein Neustart nötig ist)",
            ),
            "macos" => text(
                "unknown (macOS does not say whether a restart is needed)",
                "unbekannt (macOS sagt nicht, ob ein Neustart nötig ist)",
            ),
            _ => text(
                "unknown (this system does not say whether a restart is needed)",
                "unbekannt (dieses System sagt nicht, ob ein Neustart nötig ist)",
            ),
        },
        "clock_ok" => text(
            "agrees with the Stonewave account service",
            "stimmt mit dem Stonewave-Konto überein",
        ),
        "clock_off" => {
            let min = f.n("offset_s").unwrap_or(0).abs() / 60;
            text(
                format!("off by {min} min from the Stonewave account service"),
                format!("weicht {min} Min. vom Stonewave-Konto ab"),
            )
        }
        "clock_unknown" => text(
            "unknown (the account service did not tell its time)",
            "unbekannt (das Stonewave-Konto hat keine Uhrzeit genannt)",
        ),
        "macos" => {
            let v = f.s("version");
            text(format!("macOS {v}"), format!("macOS {v}"))
        }
        "macos_unknown" => text(
            "unknown (the macOS version could not be read)",
            "unbekannt (die macOS-Version ließ sich nicht lesen)",
        ),
        "arch" => {
            let a = f.s("arch");
            text(a.clone(), a)
        }
        "account_signed_in" => text("signed in", "angemeldet"),
        "account_signed_out" => text(
            "not signed in (`stonewave login` signs in)",
            "nicht angemeldet (`stonewave login` meldet dich an)",
        ),
        "account_expired" => text("the sign-in has run out", "die Anmeldung ist abgelaufen"),
        "account_unknown" => text(
            "unknown (there is no keychain to look in)",
            "unbekannt (es gibt keinen Schlüsselbund zum Nachsehen)",
        ),
        "wave_reachable" => {
            let ms = f.n("ms").unwrap_or(0);
            let a = f.s("address");
            text(
                format!("{a} reachable ({ms} ms)"),
                format!("{a} erreichbar ({ms} ms)"),
            )
        }
        "wave_unreachable" => {
            let a = f.s("address");
            text(
                format!("{a} not reachable"),
                format!("{a} nicht erreichbar"),
            )
        }
        "wave_unknown" => text(
            "unknown (the address of Wave is not known until you sign in or connect an agent)",
            "unbekannt (die Adresse von Wave ist erst nach der Anmeldung oder mit einem Agenten bekannt)",
        ),
        "program_missing"
        | "program_present"
        | "program_signed_in"
        | "program_signed_out"
        | "program_signin_unknown" => program_detail(code, &f),
        "agents_none" => text(
            "no agent is connected to Wave (`stonewave agent connect` connects one)",
            "kein Agent ist mit Wave verbunden (`stonewave agent connect` verbindet einen)",
        ),
        "agents_unknown" => {
            if f.s("why") == "root" {
                text(
                    "unknown (agents belong to a person: run doctor without sudo)",
                    "unbekannt (Agenten gehören einem Menschen: starte doctor ohne sudo)",
                )
            } else {
                text(
                    "unknown (the folder of the agents could not be read)",
                    "unbekannt (der Ordner der Agenten ließ sich nicht lesen)",
                )
            }
        }
        "agent_state_unknown" => text(
            "unknown (the record of this agent could not be read)",
            "unbekannt (der Eintrag dieses Agenten ließ sich nicht lesen)",
        ),
        c if c.starts_with("agent_") => {
            let engine = engine_label(&f.s("engine"));
            let key = key_words(&f.s("key"));
            let wake = f.n("last_wake_age_s").map_or_else(
                || text("last wake-up unknown", "letzter Weckruf unbekannt"),
                |s| {
                    let a = age(s);
                    text(
                        format!("last wake-up {}", a.en),
                        format!("zuletzt geweckt {}", a.de),
                    )
                },
            );
            let mut en = format!("{} · {}", engine.en, key.en);
            let mut de = format!("{} · {}", engine.de, key.de);
            if facts["entry_unknown"] == true {
                en.push_str(" · unknown whether it has the `wave` entry");
                de.push_str(" · unbekannt, ob er den Eintrag `wave` hat");
            }
            if f.s("wake_service") == "unknown" {
                en.push_str(" · wake service unknown");
                de.push_str(" · Weck-Dienst unbekannt");
            }
            match f.s("program_missing").as_str() {
                "" => {}
                "node" => {
                    en.push_str(" · cannot wake up, program is missing");
                    de.push_str(" · kann nicht aufwachen, Programm fehlt");
                }
                _ => {
                    en.push_str(" · program not installed");
                    de.push_str(" · Programm nicht installiert");
                }
            }
            if facts["wakes_by_itself"] == false {
                en.push_str(" · does not wake up by itself");
                de.push_str(" · wacht nicht von selbst auf");
            }
            if facts["program_unknown"] == true {
                en.push_str(" · unknown whether its program is there");
                de.push_str(" · unbekannt, ob sein Programm da ist");
            }
            text(format!("{en} · {}", wake.en), format!("{de} · {}", wake.de))
        }
        "cli_version" => {
            let v = format!("{} ({})", f.s("version"), f.s("commit"));
            text(v.clone(), v)
        }
        "path_same" => text(
            "`stonewave` on your PATH is this program",
            "`stonewave` im PATH ist dieses Programm",
        ),
        "path_other" => text(
            "another `stonewave` comes first on your PATH",
            "im PATH steht ein anderes `stonewave` davor",
        ),
        "path_missing" => text(
            "this program is not on your PATH",
            "dieses Programm steht nicht im PATH",
        ),
        "path_unknown" => text("unknown", "unbekannt"),
        _ => return None,
    })
}

fn program_detail(code: &str, f: &Facts<'_>) -> Text {
    let connected: Vec<String> = f.0["connected"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    let wave = if connected.is_empty() {
        text("not connected to Wave", "nicht mit Wave verbunden")
    } else {
        let names = connected.join(", ");
        text(
            format!("connected to Wave as {names}"),
            format!("mit Wave verbunden als {names}"),
        )
    };
    let state = match code {
        "program_missing" => text(
            "not installed (not found on the PATH)",
            "nicht installiert (nicht im PATH gefunden)",
        ),
        "program_present" => text("installed", "installiert"),
        "program_signed_in" => text("installed · signed in", "installiert · angemeldet"),
        "program_signed_out" => text(
            "installed · not signed in",
            "installiert · nicht angemeldet",
        ),
        _ => text(
            "installed · sign-in unknown",
            "installiert · Anmeldung unbekannt",
        ),
    };
    // of a program that is not there, only a connected agent is worth a word
    if code == "program_missing" && connected.is_empty() {
        return state;
    }
    text(
        format!("{} · {}", state.en, wave.en),
        format!("{} · {}", state.de, wave.de),
    )
}

fn say(problem: Text, help: Text) -> Advice {
    Advice { problem, help }
}

/// "Run `stonewave agent connect` ..." for everything only a new connect mends.
fn connect_again(en: &str, de: &str) -> Text {
    text(
        format!("Run `stonewave agent connect` {en}."),
        format!("Starte `stonewave agent connect` {de}."),
    )
}

/// The two sentences of a yellow or red row; `None` for a code that is never either.
pub fn advice_for(code: &str, facts: &Value) -> Option<Advice> {
    let f = Facts(facts);
    let agent = f.s("agent");
    let address = f.s("address");
    Some(match code {
        "disk_low" | "disk_critical" => {
            let free = f.n("free_mb").unwrap_or(0);
            let v = volume(&f);
            let problem = match (code, f.n("total_mb")) {
                ("disk_low", Some(total)) => text(
                    format!(
                        "Only {} of {} are free on {}.",
                        gb(free, Lang::En),
                        gb(total, Lang::En),
                        v.en
                    ),
                    format!(
                        "Nur noch {} von {} sind frei auf {}.",
                        gb(free, Lang::De),
                        gb(total, Lang::De),
                        v.de
                    ),
                ),
                _ => text(
                    format!(
                        "Only {} are free on {}, too little to work safely.",
                        gb(free, Lang::En),
                        v.en
                    ),
                    format!(
                        "Nur noch {} sind frei auf {}, zu wenig zum sicheren Arbeiten.",
                        gb(free, Lang::De),
                        v.de
                    ),
                ),
            };
            let help = match f.s("system").as_str() {
                "windows" => text(
                    "Free up space under Settings > System > Storage, or move large files to another drive.",
                    "Schaffe Platz unter Einstellungen > System > Speicher, oder verschiebe große Dateien auf ein anderes Laufwerk.",
                ),
                "macos" => text(
                    "Free up space under System Settings > General > Storage, or move large files to another disk.",
                    "Schaffe Platz unter Systemeinstellungen > Allgemein > Speicher, oder verschiebe große Dateien auf ein anderes Laufwerk.",
                ),
                _ => text(
                    "Delete what is no longer needed (`du -xh /var | sort -h | tail` shows the largest folders) or enlarge the volume.",
                    "Lösche, was nicht mehr gebraucht wird (`du -xh /var | sort -h | tail` zeigt die größten Ordner), oder vergrößere das Laufwerk.",
                ),
            };
            say(problem, help)
        }
        "disk_unknown" => say(
            text(
                "The free disk space could not be read.",
                "Der freie Speicherplatz ließ sich nicht lesen.",
            ),
            text(
                "Look it up in the storage settings of this computer.",
                "Sieh in den Speicher-Einstellungen dieses Computers nach.",
            ),
        ),
        "restart_pending" => say(
            text(
                "A restart is pending to finish updates.",
                "Ein Neustart steht aus, um Updates abzuschließen.",
            ),
            text(
                "Restart this computer when it suits you.",
                "Starte den Computer neu, wenn es dir passt.",
            ),
        ),
        "clock_off" => {
            let min = f.n("offset_s").unwrap_or(0).abs() / 60;
            let help = if f.s("system") == "macos" {
                text(
                    "Turn on automatic date and time under System Settings > General > Date & Time.",
                    "Schalte unter Systemeinstellungen > Allgemein > Datum & Uhrzeit die automatische Einstellung ein.",
                )
            } else {
                text(
                    "Turn on automatic time under Settings > Time & language > Date & time, then press Sync now.",
                    "Schalte unter Einstellungen > Zeit und Sprache > Datum und Uhrzeit die automatische Zeit ein und drücke „Jetzt synchronisieren“.",
                )
            };
            say(
                text(
                    format!("The clock of this computer is off by {min} minutes."),
                    format!("Die Uhr dieses Computers geht {min} Minuten falsch."),
                ),
                help,
            )
        }
        "account_expired" => say(
            text(
                "Your Stonewave sign-in has run out.",
                "Deine Stonewave-Anmeldung ist abgelaufen.",
            ),
            text(
                "Sign in again with `stonewave login`.",
                "Melde dich mit `stonewave login` neu an.",
            ),
        ),
        "wave_unreachable" => say(
            text(
                format!("Wave at {address} cannot be reached from this computer."),
                format!("Wave unter {address} ist von diesem Computer aus nicht erreichbar."),
            ),
            text(
                "Check the internet connection and any firewall or proxy, then run `stonewave doctor` again.",
                "Prüfe Internet, Firewall und Proxy und starte dann `stonewave doctor` noch einmal.",
            ),
        ),
        "program_signed_out" => {
            let p = engine_label(&f.s("program"));
            let command = if f.s("program") == "codex" {
                "codex login"
            } else {
                "claude auth login"
            };
            say(
                text(
                    format!("{} is not signed in on this computer.", p.en),
                    format!("{} ist auf diesem Computer nicht angemeldet.", p.de),
                ),
                text(
                    format!("Sign in with `{command}`."),
                    format!("Melde dich mit `{command}` an."),
                ),
            )
        }
        "agent_key_missing" | "agent_key_unreadable" => say(
            if code == "agent_key_missing" {
                text(
                    format!("The key file of agent {agent} is missing."),
                    format!("Die Schlüsseldatei des Agenten {agent} fehlt."),
                )
            } else {
                text(
                    format!("The key file of agent {agent} cannot be read."),
                    format!("Die Schlüsseldatei des Agenten {agent} ist nicht lesbar."),
                )
            },
            connect_again("to make a new key", "für einen neuen Schlüssel"),
        ),
        "agent_key_refused" => say(
            text(
                format!("Wave no longer accepts the key of agent {agent}."),
                format!("Wave nimmt den Schlüssel des Agenten {agent} nicht mehr an."),
            ),
            connect_again("to make a new key", "für einen neuen Schlüssel"),
        ),
        "agent_key_expired" => say(
            text(
                format!("The key of agent {agent} has expired."),
                format!("Der Schlüssel des Agenten {agent} ist abgelaufen."),
            ),
            connect_again("to get a new key", "für einen neuen Schlüssel"),
        ),
        "agent_entry_missing" => say(
            text(
                format!(
                    "{} has no `wave` entry for agent {agent}.",
                    engine_label(&f.s("engine")).en
                ),
                format!(
                    "Bei {} fehlt der Eintrag `wave` für den Agenten {agent}.",
                    engine_label(&f.s("engine")).de
                ),
            ),
            connect_again("to add it again", "um ihn wieder einzutragen"),
        ),
        "agent_entry_elsewhere" => say(
            text(
                format!(
                    "The `wave` entry in {} is not for the Wave of agent {agent}.",
                    engine_label(&f.s("engine")).en
                ),
                format!(
                    "Der Eintrag `wave` bei {} gehört nicht zum Wave des Agenten {agent}.",
                    engine_label(&f.s("engine")).de
                ),
            ),
            text(
                format!("Run `stonewave agent status --agent {agent}` to see what to do."),
                format!(
                    "Starte `stonewave agent status --agent {agent}`, um zu sehen, was zu tun ist."
                ),
            ),
        ),
        "agent_program_missing" => {
            let p = engine_label(&f.s("program_missing"));
            say(
                text(
                    format!(
                        "{} is not installed on this PC. This agent cannot work here.",
                        p.en
                    ),
                    format!(
                        "{} ist auf diesem PC nicht installiert. Dieser Agent kann hier nicht arbeiten.",
                        p.de
                    ),
                ),
                text(
                    format!(
                        "Install {}, or remove the connection with `stonewave agent disconnect --agent {agent}`.",
                        p.en
                    ),
                    format!(
                        "Installiere {}, oder entferne die Verbindung mit `stonewave agent disconnect --agent {agent}`.",
                        p.de
                    ),
                ),
            )
        }
        "agent_wake_program_missing" => say(
            text(
                format!("Agent {agent} cannot wake up, program is missing: Node.js was not found."),
                format!(
                    "Der Agent {agent} kann nicht aufwachen, Programm fehlt: Node.js wurde nicht gefunden."
                ),
            ),
            text(
                "Install Node.js 18 or newer, then run `stonewave agent connect` again.",
                "Installiere Node.js 18 oder neuer und starte dann `stonewave agent connect` noch einmal.",
            ),
        ),
        "agent_service_down" => say(
            text(
                format!("The wake service of agent {agent} is not running."),
                format!("Der Weck-Dienst des Agenten {agent} läuft nicht."),
            ),
            connect_again("to set it up again", "um ihn neu einzurichten"),
        ),
        "agent_inbox_failing" => say(
            text(
                format!(
                    "The wake service of agent {agent} could not read its inbox on its last try."
                ),
                format!(
                    "Der Weck-Dienst des Agenten {agent} konnte die Eingänge zuletzt nicht lesen."
                ),
            ),
            text(
                format!("Run `stonewave agent status --agent {agent}` to see the reason."),
                format!("Starte `stonewave agent status --agent {agent}`, um den Grund zu sehen."),
            ),
        ),
        "agent_key_exposed" => say(
            text(
                format!("Other users of this computer can read the key file of agent {agent}."),
                format!(
                    "Andere Benutzer dieses Computers können die Schlüsseldatei des Agenten {agent} lesen."
                ),
            ),
            text(
                format!(
                    "Run `chmod 600` on the file that `stonewave agent status --agent {agent}` names."
                ),
                format!(
                    "Führe `chmod 600` auf der Datei aus, die `stonewave agent status --agent {agent}` nennt."
                ),
            ),
        ),
        "agent_key_expiring" => {
            let days = f.n("days_left").unwrap_or(0);
            say(
                text(
                    format!("The key of agent {agent} runs out in {days} days."),
                    format!(
                        "Der Schlüssel des Agenten {agent} läuft in {} ab.",
                        manage::days_de(days)
                    ),
                ),
                connect_again("again before then", "vorher noch einmal"),
            )
        }
        "path_other" => say(
            text(
                "Typing `stonewave` starts another copy than this one, because it comes first on your PATH.",
                "Wer `stonewave` tippt, startet eine andere Kopie als diese, weil sie im PATH davor steht.",
            ),
            text(
                "Remove the other copy, or put the folder of this one first on your PATH.",
                "Entferne die andere Kopie oder setze den Ordner dieser Kopie im PATH nach vorn.",
            ),
        ),
        "os_not_linux" => say(
            text(
                "This is not a Linux server, there is no /etc/os-release.",
                "Das ist kein Linux-Server, /etc/os-release fehlt.",
            ),
            text(
                "Set Stonewave up on Ubuntu 22.04 to 26.04 or Debian 12 to 13.",
                "Richte Stonewave auf Ubuntu 22.04 bis 26.04 oder Debian 12 bis 13 ein.",
            ),
        ),
        "os_untested" => {
            let name = f.s("name");
            say(
                text(
                    format!("{name} is not tested with Stonewave yet."),
                    format!("{name} ist mit Stonewave noch nicht getestet."),
                ),
                text(
                    "Use Ubuntu 22.04 to 26.04 or Debian 12 to 13 if you can.",
                    "Nimm wenn möglich Ubuntu 22.04 bis 26.04 oder Debian 12 bis 13.",
                ),
            )
        }
        "os_old_windows" => say(
            text(
                "This Windows is too old to have curl.exe, which the sign-in needs.",
                "Dieses Windows ist zu alt für curl.exe, das die Anmeldung braucht.",
            ),
            text(
                format!(
                    "Update Windows to build {} or newer.",
                    crate::pc_doctor::MIN_CURL_BUILD
                ),
                format!(
                    "Aktualisiere Windows auf Build {} oder neuer.",
                    crate::pc_doctor::MIN_CURL_BUILD
                ),
            ),
        ),
        "os_unknown" => say(
            text(
                "The Windows version could not be read.",
                "Die Windows-Version ließ sich nicht lesen.",
            ),
            text(
                "Run `winver` to see it, and update Windows if it is old.",
                "Sieh mit `winver` nach und aktualisiere Windows, wenn es alt ist.",
            ),
        ),
        "arch_unsupported" => {
            let a = f.s("arch");
            say(
                text(
                    format!("There is no ready-made build for this processor ({a})."),
                    format!("Für diesen Prozessor ({a}) gibt es keine fertige Version."),
                ),
                text(
                    "Use a computer with a supported processor, such as x86_64.",
                    "Nimm einen Computer mit unterstütztem Prozessor, zum Beispiel x86_64.",
                ),
            )
        }
        "arch_unknown" => say(
            text(
                "The processor type could not be read.",
                "Die Art des Prozessors ließ sich nicht lesen.",
            ),
            text("Check it with `uname -m`.", "Sieh mit `uname -m` nach."),
        ),
        "systemd_missing" => say(
            text(
                "systemd is not running, and the Stonewave service needs it.",
                "systemd läuft nicht, und der Stonewave-Dienst braucht es.",
            ),
            text(
                "Use a server that runs systemd.",
                "Nimm einen Server, auf dem systemd läuft.",
            ),
        ),
        "agent_ssh_port_taken" => say(
            text(
                "Another program holds the port of the agent SSH, so it cannot start.",
                "Ein anderes Programm hat den Port des SSH-Zugangs der Agenten, darum startet er nicht.",
            ),
            text(
                "Run `sudo stonewave setup`: it takes a free port.",
                "Starte `sudo stonewave setup`: Es nimmt einen freien Port.",
            ),
        ),
        "agent_ssh_down" => say(
            text(
                "The agent SSH is not running.",
                "Der SSH-Zugang der Agenten läuft nicht.",
            ),
            text(
                "Run `sudo stonewave setup`, and look at `stonewave server logs` if it stops again.",
                "Starte `sudo stonewave setup` und sieh in `stonewave server logs` nach, falls er wieder stehen bleibt.",
            ),
        ),
        "agent_ssh_still_on" => say(
            text(
                "The agent SSH is meant to be off on this server, but it is still on.",
                "Der SSH-Zugang der Agenten soll auf diesem Server aus sein, ist aber noch an.",
            ),
            text(
                "Run `sudo stonewave setup`, which switches it off.",
                "Starte `sudo stonewave setup`, das schaltet ihn aus.",
            ),
        ),
        "openssh_missing" => say(
            text(
                "There is no SSH server on this machine.",
                "Auf diesem Rechner gibt es keinen SSH-Server.",
            ),
            text(
                "Let `stonewave setup` install openssh-server, or install it with your package manager.",
                "Lass `stonewave setup` openssh-server installieren oder installiere es mit der Paketverwaltung.",
            ),
        ),
        "openssh_old" => say(
            text(
                "The SSH server is older than Stonewave needs.",
                "Der SSH-Server ist älter, als Stonewave braucht.",
            ),
            text(
                "Update openssh-server with your package manager.",
                "Aktualisiere openssh-server mit der Paketverwaltung.",
            ),
        ),
        "openssh_unknown" => say(
            text(
                "The version of the SSH server could not be read.",
                "Die Version des SSH-Servers ließ sich nicht lesen.",
            ),
            text("Check it with `sshd -V`.", "Sieh mit `sshd -V` nach."),
        ),
        "clock_unsynced" => say(
            text(
                "The clock of this server is not synchronized, and certificates depend on the time.",
                "Die Uhr dieses Servers ist nicht synchron, und Zertifikate hängen von der Uhrzeit ab.",
            ),
            text(
                "Turn on time synchronization with `sudo timedatectl set-ntp true`.",
                "Schalte die Zeit-Synchronisierung mit `sudo timedatectl set-ntp true` ein.",
            ),
        ),
        "clock_sync_unknown" => say(
            text(
                "Whether the clock is synchronized could not be read.",
                "Ob die Uhr synchron ist, ließ sich nicht lesen.",
            ),
            text(
                "Compare the output of `date -u` with the correct time.",
                "Vergleiche die Ausgabe von `date -u` mit der richtigen Uhrzeit.",
            ),
        ),
        "outbound_blocked" => say(
            text(
                format!("{address} cannot be reached from this computer."),
                format!("{address} ist von diesem Computer aus nicht erreichbar."),
            ),
            text(
                "Check the internet connection and allow outbound connections to that address in the firewall.",
                "Prüfe die Internetverbindung und erlaube in der Firewall ausgehende Verbindungen zu dieser Adresse.",
            ),
        ),
        "outbound_proxy" => say(
            text(
                "There is no direct connection to Stonewave, although a proxy is set.",
                "Es gibt keine direkte Verbindung zu Stonewave, obwohl ein Proxy gesetzt ist.",
            ),
            text(
                "Allow a direct outbound connection, or check that the proxy lets this program through.",
                "Erlaube eine direkte Verbindung nach außen oder prüfe, ob der Proxy dieses Programm durchlässt.",
            ),
        ),
        "outbound_relay" => say(
            text(
                format!("The line to Wave at {address} cannot be reached."),
                format!("Die Leitung zu Wave unter {address} ist nicht erreichbar."),
            ),
            text(
                "Allow outbound connections to that address in the firewall.",
                "Erlaube in der Firewall ausgehende Verbindungen zu dieser Adresse.",
            ),
        ),
        "curl_missing" => say(
            text(
                "curl.exe is missing in the Windows folder, and the sign-in needs it.",
                "curl.exe fehlt im Windows-Ordner, und die Anmeldung braucht es.",
            ),
            text(
                "Install the pending Windows updates, or repair Windows with `sfc /scannow`.",
                "Installiere die ausstehenden Windows-Updates oder repariere Windows mit `sfc /scannow`.",
            ),
        ),
        "curl_unknown" => say(
            text(
                "The Windows folder could not be read.",
                "Der Windows-Ordner ließ sich nicht lesen.",
            ),
            text(
                "Restart the computer and run `stonewave doctor` again.",
                "Starte den Computer neu und dann `stonewave doctor` noch einmal.",
            ),
        ),
        "task_missing" => say(
            text(
                "The background task of this PC is missing.",
                "Die Hintergrundaufgabe dieses PCs fehlt.",
            ),
            text(
                "Run `stonewave connect` to set it up again.",
                "Starte `stonewave connect`, um sie neu einzurichten.",
            ),
        ),
        "task_address" => say(
            text(
                "The line to Wave has stopped because the address saved on this PC is not usable.",
                "Die Verbindung zu Wave ist angehalten, weil die gespeicherte Adresse nicht nutzbar ist.",
            ),
            text(
                "Run `stonewave connect` to set it up again.",
                "Starte `stonewave connect`, um sie neu einzurichten.",
            ),
        ),
        "task_not_enabled" => say(
            text(
                "Your company does not have server connections switched on at Wave yet.",
                "Deine Firma hat Server-Verbindungen bei Wave noch nicht eingeschaltet.",
            ),
            text(
                "Ask Stonewave to switch them on, as the PC stays enrolled and keeps trying.",
                "Frag bei Stonewave nach, denn der PC bleibt eingetragen und versucht es weiter.",
            ),
        ),
        "task_down" => say(
            text(
                "The background task is there, but its line to Wave is not up.",
                "Die Hintergrundaufgabe ist da, aber ihre Verbindung zu Wave steht nicht.",
            ),
            text(
                "Check the internet connection, and see the reason with `stonewave status`.",
                "Prüfe die Internetverbindung und sieh den Grund mit `stonewave status` nach.",
            ),
        ),
        _ => return None,
    })
}

// ------------------------------------------------------------------ what the report reads

/// Runs an agent program for its help or its sign-in state: no input, killed when the time is up.
pub type RunProgram<'a> = &'a dyn Fn(&Path, &[&str], Duration) -> Option<Ran>;

/// Everything the report reads, in one place so tests can make up a computer.
pub struct Env<'a> {
    pub os: Os,
    pub probe: &'a dyn Probe,
    pub exec: &'a dyn Exec,
    pub vault: &'a dyn Vault,
    /// `None`: the home folder is not known.
    pub dirs: Option<&'a Dirs>,
    pub http_for: MakeHttp<'a>,
    pub run: RunProgram<'a>,
    /// Run as root: agents belong to a person, so theirs are not looked at and no agent program is started.
    pub root: bool,
    /// This program.
    pub exe: Option<PathBuf>,
}

/// The real computer, owned, so that a check can run on a thread of its own.
pub struct Machine {
    dirs: Option<Dirs>,
    vault: agent::vault::Keychain,
    exe: Option<PathBuf>,
}

impl Machine {
    pub fn detect() -> Machine {
        Machine {
            dirs: Dirs::system().ok(),
            vault: agent::vault::Keychain::system(),
            exe: std::env::current_exe().ok(),
        }
    }

    pub fn env(&self) -> Env<'_> {
        Env {
            os: Os::current(),
            probe: &doctor::SYSTEM,
            exec: &agent::exec::System,
            vault: &self.vault,
            dirs: self.dirs.as_ref(),
            http_for: &agent::real_http,
            run: &run_program,
            root: agent::running_as_root(),
            exe: self.exe.clone(),
        }
    }
}

/// Starts an agent program in the home folder (never in the current one, which could carry settings of a project), without the key of a
/// Wave agent in its environment.
fn run_program(program: &Path, args: &[&str], timeout: Duration) -> Option<Ran> {
    let mut command = Command::new(program);
    command
        .args(args)
        .env_remove("WAVE_AGENT_KEY")
        .env_remove("WAVE_AGENT_KEY_FILE");
    if let Some(home) = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }) {
        command.current_dir(home);
    }
    doctor::output_within(command, timeout, true)
}

/// The time of the account service (the `Date` header of one `HEAD` request without any credentials), in seconds since 1970.
pub(crate) fn server_time(url: &str) -> Option<i64> {
    let account = Account::parse(url).ok()?;
    let proto = if account.is_https() {
        "=https"
    } else {
        "=http,https"
    };
    let mut command = Command::new(crate::connect::curl_program());
    // `-q` first: curl then ignores a `.curlrc`
    command.args([
        "-q",
        "--silent",
        "--head",
        "--max-time",
        "5",
        "--connect-timeout",
        "3",
        "--proto",
        proto,
        "--user-agent",
        &format!("stonewave/{}", crate::VERSION),
        "--url",
        account.base(),
    ]);
    let ran = doctor::output_within(command, Duration::from_secs(8), false)?;
    (ran.code == Some(0))
        .then(|| parse_date_header(&ran.stdout))
        .flatten()
}

/// `Date: Fri, 25 Dec 2026 10:11:12 GMT` (the last one, when a proxy answered first).
fn parse_date_header(headers: &str) -> Option<i64> {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let value = headers
        .lines()
        .filter_map(|l| l.split_once(':'))
        .filter(|(name, _)| name.eq_ignore_ascii_case("date"))
        .map(|(_, v)| v.trim())
        .next_back()?;
    let mut parts = value.split_once(", ")?.1.split_whitespace();
    let day: u32 = parts.next()?.parse().ok()?;
    let month = parts.next()?;
    let month = MONTHS.iter().position(|m| *m == month)? + 1;
    let year: u32 = parts.next()?.parse().ok()?;
    let time = parts.next()?;
    agent::timefmt::parse_iso(&format!("{year:04}-{month:02}-{day:02}T{time}Z"))
}

// ------------------------------------------------------------------ the sign-in of an agent program

/// Whether the help of a command lists a `status` command under it. Without this a program that does not know the words could take them
/// as something else: a prompt for the model, or the start of a sign-in.
fn lists_status(help: &Ran, usage: &str) -> bool {
    let all = format!("{}\n{}", help.stdout, help.stderr);
    help.code == Some(0)
        && all.contains(usage)
        && all.lines().any(|l| {
            let l = l.trim_start();
            l == "status" || l.starts_with("status ")
        })
}

/// Signed in or not, as the program's own status command says it; `None` when there is no such command, it took too long or its answer
/// is not understood. Its token and credential files are never opened here, and nothing it prints is kept.
fn sign_in(run: RunProgram<'_>, engine: Engine, program: &Path) -> Option<bool> {
    match engine {
        Engine::ClaudeCode => {
            let help = run(program, &["auth", "--help"], HELP_TIMEOUT)?;
            if !lists_status(&help, "claude auth") {
                return None;
            }
            let ran = run(program, &["auth", "status"], STATUS_TIMEOUT)?;
            serde_json::from_str::<Value>(ran.stdout.trim()).ok()?["loggedIn"].as_bool()
        }
        Engine::Codex => {
            let help = run(program, &["login", "--help"], HELP_TIMEOUT)?;
            if !lists_status(&help, "codex login") {
                return None;
            }
            let ran = run(program, &["login", "status"], STATUS_TIMEOUT)?;
            let all = format!("{}\n{}", ran.stdout, ran.stderr);
            let out = all.contains("Not logged in");
            match ran.code {
                Some(0)
                    if !out
                        && (all.contains("Logged in") || all.contains("API key configured")) =>
                {
                    Some(true)
                }
                Some(code) if code != 0 && out => Some(false),
                _ => None,
            }
        }
        Engine::Grok | Engine::Other => None,
    }
}

// ------------------------------------------------------------------ the steps

/// One row to be made.
#[derive(Clone)]
pub enum Step {
    /// A row of one of the older lists.
    Old(Group, Def),
    MacSystem,
    MacCpu,
    MacOutbound,
    Disk,
    Restart,
    Clock,
    Account,
    Wave,
    Program(Engine),
    Agent(String),
    /// Why there is no row per agent: none is connected, or they cannot be looked at.
    NoAgents(&'static str),
    Version,
    OnPath,
}

impl Step {
    fn label(&self) -> Text {
        match self {
            Step::Old(_, d) => text(d.1, d.2),
            Step::MacSystem => text("System", "System"),
            Step::MacCpu => text("CPU", "CPU"),
            Step::MacOutbound => text("Outbound", "Verbindung zu Stonewave"),
            Step::Disk => text("Disk", "Festplatte"),
            Step::Restart => text("Restart", "Neustart"),
            Step::Clock => text("Clock", "Uhr"),
            Step::Account => text("Account", "Konto"),
            Step::Wave => text("Wave", "Wave"),
            Step::Program(e) => text(e.label(), e.label()),
            Step::Agent(a) => text(format!("Agent {a}"), format!("Agent {a}")),
            Step::NoAgents(_) => text("Wave agents", "Wave-Agenten"),
            Step::Version => text("Version", "Version"),
            Step::OnPath => text("PATH", "PATH"),
        }
    }

    fn group(&self) -> Group {
        match self {
            Step::Old(g, _) => *g,
            Step::MacSystem | Step::MacCpu | Step::Disk | Step::Restart | Step::Clock => {
                Group::Machine
            }
            Step::MacOutbound | Step::Account | Step::Wave => Group::Connection,
            Step::Program(_) | Step::Agent(_) | Step::NoAgents(_) => Group::Agents,
            Step::Version | Step::OnPath => Group::Cli,
        }
    }
}

fn old(list: &[Def], id: &str, group: Group) -> Option<Step> {
    list.iter()
        .find(|d| d.0 == id)
        .map(|d| Step::Old(group, *d))
}

/// The connected agents, or why they cannot be listed.
fn agents(env: &Env<'_>) -> std::result::Result<Vec<(String, State)>, &'static str> {
    if env.root {
        return Err("root");
    }
    let dirs = env.dirs.ok_or("unreadable")?;
    match std::fs::read_dir(&dirs.config) {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err("unreadable"),
    }
    Ok(state::list(&dirs.config)
        .into_iter()
        .filter_map(|(name, path)| State::load(&path).ok().map(|s| (name, s)))
        .collect())
}

/// The rows of the report of this system, in the order they are shown.
pub fn plan(env: &Env<'_>) -> Vec<Step> {
    use Group::{Cli, Connection, Machine};
    let linux = |id, g| old(&doctor::CHECKS, id, g);
    let pc = |id, g| old(&crate::pc_doctor::PC_CHECKS, id, g);
    let mut steps: Vec<Option<Step>> = match env.os {
        Os::Windows => vec![
            pc("os", Machine),
            pc("arch", Machine),
            pc("curl", Machine),
            Some(Step::Disk),
            Some(Step::Restart),
            Some(Step::Clock),
            pc("outbound", Connection),
            Some(Step::Account),
            Some(Step::Wave),
            pc("connected", Connection),
            pc("task", Connection),
        ],
        Os::Mac => vec![
            Some(Step::MacSystem),
            Some(Step::MacCpu),
            Some(Step::Disk),
            Some(Step::Restart),
            Some(Step::Clock),
            Some(Step::MacOutbound),
            Some(Step::Account),
            Some(Step::Wave),
        ],
        Os::Linux | Os::Other(_) => vec![
            linux("os", Machine),
            linux("arch", Machine),
            linux("root", Machine),
            linux("systemd", Machine),
            linux("openssh", Machine),
            linux("firewall", Machine),
            doctor::has_agent_ssh(env.probe).then_some(Step::Old(Machine, doctor::AGENT_SSH_CHECK)),
            Some(Step::Disk),
            Some(Step::Restart),
            linux("clock", Machine),
            linux("outbound", Connection),
            Some(Step::Account),
            Some(Step::Wave),
        ],
    };
    steps.extend([Engine::ClaudeCode, Engine::Codex, Engine::Grok].map(|e| Some(Step::Program(e))));
    match agents(env) {
        Ok(list) if list.is_empty() => steps.push(Some(Step::NoAgents("none"))),
        Ok(list) => steps.extend(list.into_iter().map(|(name, _)| Some(Step::Agent(name)))),
        Err(why) => steps.push(Some(Step::NoAgents(why))),
    }
    steps.push(Some(Step::Version));
    steps.push(Some(Step::OnPath));
    if env.os == Os::Linux {
        steps.push(linux("existing", Cli));
    }
    steps.into_iter().flatten().collect()
}

/// Makes one row.
pub fn run_step(step: &Step, env: &Env<'_>) -> Item {
    let label = step.label();
    let group = step.group();
    let row = |id: &str, level, code, facts| item(id, group, label.clone(), level, code, facts);
    match step {
        Step::Old(g, def) => {
            let (id, en, de, check) = *def;
            let (level, detail, detail_de) = check(env.probe);
            from_check(
                *g,
                Check {
                    id,
                    label: en,
                    label_de: de,
                    level,
                    detail,
                    detail_de,
                },
            )
        }
        Step::MacSystem => match mac_version(env.probe) {
            Some(v) => row("os", Level::Ok, "macos", json!({"version": v})),
            None => row("os", Level::Info, "macos_unknown", Value::Null),
        },
        Step::MacCpu => {
            let arch = env.probe.cpu_arch();
            if matches!(arch.as_str(), "x86_64" | "aarch64") {
                row("arch", Level::Ok, "arch", json!({"arch": arch}))
            } else {
                let mut r = row(
                    "arch",
                    Level::Warn,
                    "arch_unsupported",
                    json!({"arch": arch}),
                );
                r.detail = text(arch.clone(), arch);
                r
            }
        }
        Step::MacOutbound => {
            let (level, detail, detail_de) = doctor::outbound_to(env.probe, None, doctor::Who::Mac);
            from_check(
                group,
                Check {
                    id: "outbound",
                    label: "Outbound",
                    label_de: "Verbindung zu Stonewave",
                    level,
                    detail,
                    detail_de,
                },
            )
        }
        Step::Disk => disk(env, row),
        Step::Restart => {
            let (level, code) = match restart_pending(env) {
                Some(true) => (Level::Warn, "restart_pending"),
                Some(false) => (Level::Ok, "restart_none"),
                None => (Level::Info, "restart_unknown"),
            };
            row(
                "reboot_required",
                level,
                code,
                json!({"system": env.os.name()}),
            )
        }
        Step::Clock => {
            let url = env
                .probe
                .env("STONEWAVE_ACCOUNT_URL")
                .unwrap_or_else(|| crate::connect::DEFAULT_ACCOUNT.to_owned());
            let server = env.probe.server_time(&url);
            match server {
                Some(t) => {
                    let offset = i64::try_from(env.probe.now_secs()).unwrap_or(i64::MAX) - t;
                    let (level, code) = if offset.saturating_abs() > CLOCK_TOLERANCE_S {
                        (Level::Warn, "clock_off")
                    } else {
                        (Level::Ok, "clock_ok")
                    };
                    row(
                        "clock",
                        level,
                        code,
                        json!({"offset_s": offset, "system": env.os.name()}),
                    )
                }
                None => row("clock", Level::Info, "clock_unknown", Value::Null),
            }
        }
        Step::Account => {
            let now = i64::try_from(env.probe.now_secs()).unwrap_or(i64::MAX);
            let (level, code) = match signin::state(env.vault, now) {
                signin::State::SignedIn(_) => (Level::Ok, "account_signed_in"),
                signin::State::SignedOut => (Level::Info, "account_signed_out"),
                signin::State::Expired(_) => (Level::Warn, "account_expired"),
                signin::State::NoKeychain => (Level::Info, "account_unknown"),
            };
            row("account", level, code, Value::Null)
        }
        Step::Wave => match wave_address(env) {
            Some(address) => {
                let (host, port) = doctor::host_port(address.base());
                let shown = format!("{host}:{port}");
                match env.probe.connect(&host, port) {
                    Ok(d) => row(
                        "wave",
                        Level::Ok,
                        "wave_reachable",
                        json!({"address": shown, "ms": u64::try_from(d.as_millis()).unwrap_or(u64::MAX)}),
                    ),
                    Err(_) => row(
                        "wave",
                        Level::Warn,
                        "wave_unreachable",
                        json!({"address": shown}),
                    ),
                }
            }
            None => row("wave", Level::Info, "wave_unknown", Value::Null),
        },
        Step::Program(engine) => program(env, *engine, row),
        Step::Agent(name) => agent_row(env, name, row),
        Step::NoAgents(why) => {
            let code = if *why == "none" {
                "agents_none"
            } else {
                "agents_unknown"
            };
            row("wave_agents", Level::Info, code, json!({"why": why}))
        }
        Step::Version => row(
            "cli_version",
            Level::Info,
            "cli_version",
            json!({"version": crate::VERSION, "commit": crate::COMMIT}),
        ),
        Step::OnPath => {
            let (level, code) = on_path(env);
            row("cli_path", level, code, Value::Null)
        }
    }
}

/// `ProductVersion` of the system's own version file.
fn mac_version(p: &dyn Probe) -> Option<String> {
    let plist = p.read("/System/Library/CoreServices/SystemVersion.plist")?;
    let after = plist.split_once("<key>ProductVersion</key>")?.1;
    let value = after.split_once("<string>")?.1.split_once("</string>")?.0;
    (!value.is_empty() && value.chars().all(|c| c.is_ascii_digit() || c == '.'))
        .then(|| value.to_owned())
}

/// Free and total megabytes of the volume the doctor looks at, and its name.
fn volume_sizes(env: &Env<'_>) -> (Option<u64>, Option<u64>, String) {
    let p = env.probe;
    let df = |path: &str| {
        let out = p.run("df", &["-Pk", path]);
        (
            out.as_deref().and_then(doctor::parse_df_free_mb),
            out.as_deref().and_then(crate::health::parse_df_total_mb),
        )
    };
    match env.os {
        Os::Windows => {
            let path = p.env("LOCALAPPDATA");
            let drive = path
                .as_deref()
                .and_then(crate::pc_doctor::drive_of)
                .unwrap_or_default()
                .to_owned();
            (
                path.as_deref().and_then(|d| p.free_mb(d)),
                path.as_deref().and_then(|d| p.total_mb(d)),
                drive,
            )
        }
        Os::Mac => {
            let (free, total) = p.env("HOME").map_or((None, None), |h| df(&h));
            (free, total, "home".to_owned())
        }
        Os::Linux | Os::Other(_) => {
            let (free, total) = df("/var");
            (free, total, "/var".to_owned())
        }
    }
}

fn disk(env: &Env<'_>, row: impl Fn(&str, Level, &'static str, Value) -> Item) -> Item {
    let (free, total, volume) = volume_sizes(env);
    let system = env.os.name();
    let Some(free) = free else {
        return row(
            "disk",
            Level::Warn,
            "disk_unknown",
            json!({"volume": volume, "system": system}),
        );
    };
    let (level, code) = match disk_level(free, total) {
        Some(Level::Fail) => (Level::Fail, "disk_critical"),
        Some(Level::Warn) => (Level::Warn, "disk_low"),
        Some(_) => (Level::Ok, "disk_ok"),
        None => (Level::Info, "disk_size_unknown"),
    };
    row(
        "disk",
        level,
        code,
        json!({"free_mb": free, "total_mb": total, "volume": volume, "system": system}),
    )
}

fn restart_pending(env: &Env<'_>) -> Option<bool> {
    let p = env.probe;
    match env.os {
        Os::Windows => p.reboot_pending(),
        Os::Linux => {
            use doctor::Presence;
            let flags = ["/var/run/reboot-required", "/run/reboot-required"].map(|f| p.presence(f));
            if flags.contains(&Presence::Present) {
                Some(true)
            } else if flags.iter().all(|f| *f == Presence::Absent)
                && p.exists("/etc/debian_version")
            {
                // Debian and Ubuntu write that file when they need one; other systems do not have this habit
                Some(false)
            } else {
                None
            }
        }
        Os::Mac | Os::Other(_) => None,
    }
}

/// Where Wave is: `STONEWAVE_WAVE_URL`, else where a connected agent talks to, else where the kept sign-in reads.
fn wave_address(env: &Env<'_>) -> Option<Account> {
    let named = env.probe.env("STONEWAVE_WAVE_URL").or_else(|| {
        if let Some((_, st)) = agents(env).ok().and_then(|a| a.into_iter().next()) {
            return Some(st.wave_url);
        }
        let now = i64::try_from(env.probe.now_secs()).unwrap_or(i64::MAX);
        match signin::state(env.vault, now) {
            signin::State::SignedIn(i) | signin::State::Expired(i) => Some(i.wave),
            _ => None,
        }
    })?;
    Account::parse_as("Wave", &named).ok()
}

/// The program on the PATH. An entry of the PATH that is not a full path is not looked at: it would mean the current folder.
fn find(env: &Env<'_>, name: &str) -> Option<PathBuf> {
    env.exec.which(name).filter(|p| p.has_root())
}

fn program(
    env: &Env<'_>,
    engine: Engine,
    row: impl Fn(&str, Level, &'static str, Value) -> Item,
) -> Item {
    let id = format!("agent_{}", engine.name().replace('-', "_"));
    let connected: Vec<String> = agents(env)
        .unwrap_or_default()
        .into_iter()
        .filter(|(_, s)| Engine::parse(&s.engine) == Some(engine))
        .map(|(n, _)| n)
        .collect();
    let path = engine.program().and_then(|p| find(env, p));
    let (level, code, signed_in) = match &path {
        None => (Level::Info, "program_missing", None),
        Some(_) if engine == Engine::Grok => (Level::Info, "program_present", None),
        Some(p) => {
            let signed_in = if env.root {
                None
            } else {
                sign_in(env.run, engine, p)
            };
            match signed_in {
                Some(true) => (Level::Ok, "program_signed_in", signed_in),
                Some(false) => (Level::Warn, "program_signed_out", signed_in),
                None => (Level::Info, "program_signin_unknown", signed_in),
            }
        }
    };
    row(
        &id,
        level,
        code,
        json!({"program": engine.name(), "installed": path.is_some(), "signed_in": signed_in, "connected": connected}),
    )
}

/// The last time the agent was woken, when this computer has a record of it: the run times of the station, or the wake log of the wake
/// service when its last line is news (the log carries no times of its own, so that is when it was written).
fn last_wake(dirs: &Dirs, st: &State) -> Option<i64> {
    let run = station_run::StationState::load(&station_run::paths(dirs, &st.agent).state)
        .runs
        .into_iter()
        .max()
        .and_then(|t| i64::try_from(t).ok());
    let news = st
        .wake_log
        .as_deref()
        .and_then(|p| news_written(Path::new(p)));
    run.max(news)
}

fn news_written(log: &Path) -> Option<i64> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(log).ok()?;
    let meta = file.metadata().ok()?;
    let written = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    file.seek(SeekFrom::Start(meta.len().saturating_sub(WAKE_LOG_MAX)))
        .ok()?;
    let mut bytes = Vec::new();
    file.take(WAKE_LOG_MAX).read_to_end(&mut bytes).ok()?;
    let all = String::from_utf8_lossy(&bytes);
    // a log of exactly this many lines may just have been cut (and so written) by a new connect: its time says nothing then
    if meta.len() <= WAKE_LOG_MAX && all.lines().count() == station::LOG_LINES {
        return None;
    }
    let last = all.lines().rev().find(|l| !l.trim().is_empty())?;
    // an entry or a task carries `|`; the service's own lines (no answer, back again) do not
    (last.starts_with("fleet: ") && last.contains(" | "))
        .then(|| i64::try_from(written).ok())
        .flatten()
}

/// What can be said about the programs a connected agent needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Programs {
    /// An agent of another kind: there is no program this computer could be asked about.
    NotJudged,
    There,
    /// The agent's own program is not installed.
    NoEngine(&'static str),
    /// The program the wake service starts (Node.js) is gone.
    NoNode,
    /// A wake service is registered, but what it uses cannot be told.
    Unknown,
}

/// The agent's program counts when it is on the PATH, or else where its wake service would find it: in a PATH the definition of the service sets,
/// or next to the program it starts (where npm installs).
fn agent_programs(env: &Env<'_>, st: &State) -> Programs {
    let Some(engine) = Engine::parse(&st.engine) else {
        return Programs::NotJudged;
    };
    let Some(name) = engine.program() else {
        return Programs::NotJudged;
    };
    let on_path = find(env, name).is_some();
    let Some(service) = &st.service else {
        return if on_path {
            Programs::There
        } else {
            Programs::NoEngine(engine.name())
        };
    };
    let Some(d) = service
        .files
        .first()
        .and_then(|f| std::fs::read_to_string(f).ok())
        .and_then(|t| station::definition(&service.kind, &t))
    else {
        return Programs::Unknown;
    };
    let endings: &[&str] = if env.os == Os::Windows {
        &[".exe", ".cmd", ".bat"]
    } else {
        &[""]
    };
    let at_the_service = || {
        d.path
            .iter()
            .map(PathBuf::as_path)
            .chain(d.program.parent())
            .any(|folder| {
                endings
                    .iter()
                    .any(|e| folder.join(format!("{name}{e}")).is_file())
            })
    };
    if !on_path && !at_the_service() {
        Programs::NoEngine(engine.name())
    } else if !d.program.is_file() {
        Programs::NoNode
    } else {
        Programs::There
    }
}

fn agent_row(
    env: &Env<'_>,
    name: &str,
    row: impl Fn(&str, Level, &'static str, Value) -> Item,
) -> Item {
    let id = format!("wave_agent:{name}");
    let found = env
        .dirs
        .and_then(|d| State::load(&d.state_file(name)).ok().map(|st| (d, st)));
    let Some((dirs, st)) = found else {
        return row(
            &id,
            Level::Info,
            "agent_state_unknown",
            json!({"agent": name}),
        );
    };
    let ctx = agent::Ctx {
        dirs,
        exec: env.exec,
        http_for: env.http_for,
        host: "",
        os: "",
        timing: agent::Timing::default(),
        lang: Lang::En,
    };
    let wave = env.probe.env("STONEWAVE_WAVE_URL");
    let said = agent::reach::Said {
        flag: None,
        env: wave.as_deref(),
    };
    let report = manage::report(&ctx, &st, said);
    let j = &report.json;
    let key = &j["local"]["key_file"];
    let service = &j["local"]["service"];
    let days = j["key_days_left"].as_i64();
    let exists = key["exists"].as_bool() == Some(true);
    let readable = key["readable"].as_bool() == Some(true);
    let accepted = j["remote"]["reachable"].as_bool() == Some(true);
    let recorded = st.service.is_some();
    let installed = service["installed"].as_bool() == Some(true);
    let active = service["active"].as_bool();
    let wake_service = if !recorded {
        "none"
    } else if !installed || active == Some(false) {
        "not_running"
    } else if active == Some(true) {
        "set_up"
    } else {
        "unknown"
    };
    // an engine of another kind has no file to look into: that is not something that could be found out
    let entry_unknown = j["local"]["engine_entry"].as_str() == Some("unknown")
        && Engine::parse(&st.engine).is_some_and(|e| e != Engine::Other);
    let programs = agent_programs(env, &st);
    let code = if !exists {
        "agent_key_missing"
    } else if !readable {
        "agent_key_unreadable"
    } else if days.is_some_and(|d| d < 0) {
        "agent_key_expired"
    } else if report.refused {
        "agent_key_refused"
    } else if matches!(programs, Programs::NoEngine(_)) {
        "agent_program_missing"
    } else if j["local"]["engine_entry"].as_str() == Some("missing") {
        "agent_entry_missing"
    } else if j["local"]["engine_entry"].as_str() == Some("other_address") {
        "agent_entry_elsewhere"
    } else if programs == Programs::NoNode {
        "agent_wake_program_missing"
    } else if wake_service == "not_running" {
        "agent_service_down"
    } else if service["inbox_failing"].as_bool() == Some(true) {
        "agent_inbox_failing"
    } else if key["private"].as_bool() == Some(false) {
        "agent_key_exposed"
    } else if days.is_some_and(|d| d <= manage::WARN_DAYS) {
        "agent_key_expiring"
    } else if entry_unknown {
        "agent_entry_unknown"
    } else if wake_service == "unknown" {
        "agent_service_unknown"
    } else if programs == Programs::Unknown {
        "agent_program_unknown"
    } else if !accepted {
        "agent_key_unknown"
    } else {
        "agent_ok"
    };
    let level = match code {
        "agent_ok" => Level::Ok,
        "agent_key_unknown"
        | "agent_entry_unknown"
        | "agent_service_unknown"
        | "agent_program_unknown" => Level::Info,
        _ => Level::Warn,
    };
    let key_state = if !exists {
        "missing"
    } else if !readable {
        "unreadable"
    } else if report.refused {
        "refused"
    } else if accepted {
        "accepted"
    } else {
        "unknown"
    };
    let now = i64::try_from(env.probe.now_secs()).unwrap_or(i64::MAX);
    let age = last_wake(dirs, &st).map(|t| now.saturating_sub(t).max(0));
    let missing = match programs {
        Programs::NoEngine(p) => Some(p),
        Programs::NoNode => Some("node"),
        _ => None,
    };
    // an agent that is there but has nothing to wake it is fine, and the row says it; a running station wakes it too
    let wakes_by_itself = !(programs == Programs::There
        && wake_service == "none"
        && !station_run::station_running(&station_run::paths(dirs, name).lock));
    row(
        &id,
        level,
        code,
        json!({
            "agent": st.agent, "engine": st.engine, "key": key_state, "days_left": days,
            "entry_unknown": entry_unknown, "wake_service": wake_service, "last_wake_age_s": age,
            "program_missing": missing, "program_unknown": programs == Programs::Unknown,
            "wakes_by_itself": wakes_by_itself,
        }),
    )
}

/// Whether the `stonewave` that typing the name starts is this program.
fn on_path(env: &Env<'_>) -> (Level, &'static str) {
    let Some(found) = find(env, "stonewave") else {
        return (Level::Info, "path_missing");
    };
    let real = |p: &Path| std::fs::canonicalize(p).ok();
    match (env.exe.as_deref().and_then(real), real(&found)) {
        (Some(a), Some(b)) if a == b => (Level::Ok, "path_same"),
        (Some(_), Some(_)) => (Level::Warn, "path_other"),
        _ => (Level::Info, "path_unknown"),
    }
}

/// All rows, one after another.
pub fn collect(env: &Env<'_>) -> Vec<Item> {
    plan(env).iter().map(|s| run_step(s, env)).collect()
}

/// Whether no row is red.
pub fn passed(items: &[Item]) -> bool {
    items.iter().all(|i| i.level != Level::Fail)
}

// ------------------------------------------------------------------ JSON

/// One JSON object for agents, English in both languages. The fields `schema`, `host`, `passed`, `checks` (with `id`, `level` and
/// `detail`), `applicable` and, on a PC or a Mac, `os` are what they always were; everything else was added around them.
pub fn to_json(host: &str, os: &Os, items: &[Item]) -> String {
    let checks: Vec<String> = items
        .iter()
        .map(|i| {
            let mut o = format!(
                r#"{{"id":"{}","level":"{}","detail":"{}","group":"{}""#,
                json_escape(&i.id),
                level_name(i.level),
                json_escape(&i.detail.en),
                i.group.name()
            );
            if i.unknown {
                o.push_str(r#","unknown":true"#);
            }
            if let Some(code) = i.code {
                o.push_str(&format!(r#","code":"{code}""#));
            }
            if let Some(a) = &i.advice {
                o.push_str(&format!(
                    r#","problem":"{}","help":"{}""#,
                    json_escape(&a.problem.en),
                    json_escape(&a.help.en)
                ));
            }
            if !i.facts.is_null() {
                o.push_str(&format!(r#","facts":{}"#, i.facts));
            }
            o.push('}');
            o
        })
        .collect();
    let tail = match os {
        Os::Linux => String::new(),
        other => format!(r#","os":"{}""#, json_escape(other.name())),
    };
    format!(
        r#"{{"schema":"{}","host":"{}","passed":{},"checks":[{}],"applicable":true{tail}}}"#,
        doctor::SCHEMA,
        json_escape(host),
        passed(items),
        checks.join(",")
    )
}

// ------------------------------------------------------------------ screen

fn icon(m: ColorMode, i: &Item) -> String {
    match i.level {
        Level::Ok => m.fg_bold(pal::GREEN, "✓"),
        Level::Warn => m.fg_bold(pal::AMBER, "◆"),
        Level::Fail => m.fg_bold(pal::RED, "✗"),
        Level::Info if i.unknown => m.fg(pal::GREY, "?"),
        Level::Info => m.fg(pal::GREY, "·"),
    }
}

fn pad(label: &str, label_w: usize) -> String {
    " ".repeat(label_w.saturating_sub(label.chars().count()) + 2)
}

/// The lines of one row: the words of a fine row, or the problem and under it what helps.
fn row_lines(m: ColorMode, i: &Item, label_w: usize, lang: Lang, width: usize) -> Vec<String> {
    // icon, space, label, two spaces
    let indent = DETAIL.len() + 2 + label_w + 2;
    let room = width.saturating_sub(indent + 1).max(30);
    let color = |line: &str| match i.level {
        Level::Fail => m.fg(pal::RED, line),
        Level::Warn => m.fg(pal::AMBER, line),
        _ => m.fg(pal::GREY, line),
    };
    let words = i
        .advice
        .as_ref()
        .map_or_else(|| i.detail.get(lang), |a| a.problem.get(lang));
    let label = i.label.get(lang);
    let mut lines: Vec<String> = Vec::new();
    for (n, part) in agent::tui::view::wrap(words, room).iter().enumerate() {
        lines.push(if n == 0 {
            format!(
                "{DETAIL}{} {label}{}{}",
                icon(m, i),
                pad(label, label_w),
                color(part)
            )
        } else {
            format!("{}{}", " ".repeat(indent), color(part))
        });
    }
    if let Some(a) = &i.advice {
        for (n, part) in agent::tui::view::wrap(a.help.get(lang), room.saturating_sub(2))
            .iter()
            .enumerate()
        {
            let arrow = if n == 0 { "→ " } else { "  " };
            lines.push(format!("{}{arrow}{part}", " ".repeat(indent)));
        }
    }
    lines
}

fn head_lines(m: ColorMode, host: &str, lang: Lang, os: &Os) -> [String; 2] {
    let title = match os {
        // the name of the machine is in the banner above; this says which kind of machine the list is for
        Os::Windows => lang
            .pick("Dieser Rechner · Windows-PC", "This computer · Windows PC")
            .to_owned(),
        Os::Mac => lang
            .pick("Dieser Rechner · Mac", "This computer · Mac")
            .to_owned(),
        Os::Linux | Os::Other(_) => lang.pick(format!("Prüfe {host}"), format!("Checking {host}")),
    };
    [
        format!("{INDENT}{} {}", m.fg(pal::CYAN, "●"), m.bold(&title)),
        format!(
            "{DETAIL}{}",
            m.fg(
                pal::GREY,
                lang.pick(
                    "Nur lesen: Auf diesem Computer wird nichts geändert.",
                    "Read only: nothing on this machine is changed."
                )
            )
        ),
    ]
}

/// The closing line: what the result means.
fn verdict_line(m: ColorMode, items: &[Item], lang: Lang, os: &Os) -> String {
    let fails = items.iter().filter(|i| i.level == Level::Fail).count();
    let warns = items.iter().filter(|i| i.level == Level::Warn).count();
    let unknown = items
        .iter()
        .filter(|i| i.unknown && i.level == Level::Info)
        .count();
    if fails > 0 {
        let text = match (fails, lang) {
            (1, Lang::De) => "Nicht bereit · 1 Prüfung fehlgeschlagen".to_owned(),
            (n, Lang::De) => format!("Nicht bereit · {n} Prüfungen fehlgeschlagen"),
            (1, Lang::En) => "Not ready · 1 check failed".to_owned(),
            (n, Lang::En) => format!("Not ready · {n} checks failed"),
        };
        return format!("{INDENT}{} {}", m.fg_bold(pal::RED, "✗"), m.bold(&text));
    }
    let server = matches!(os, Os::Linux | Os::Other(_));
    let mut extra = Vec::new();
    let (mark, headline) = if server {
        if warns > 0 {
            extra.push(lang.pick(
                format!("{warns} zum Ansehen"),
                format!("{warns} to look at"),
            ));
        }
        (
            m.fg_bold(pal::GREEN, "✓"),
            lang.pick("Bereit zum Verbinden", "Ready to connect")
                .to_owned(),
        )
    } else if warns > 0 {
        (
            m.fg_bold(pal::AMBER, "◆"),
            lang.pick(
                format!("{warns} zum Ansehen"),
                format!("{warns} to look at"),
            ),
        )
    } else if unknown > 0 {
        (
            m.fg(pal::GREY, "?"),
            lang.pick("Nichts Auffälliges gefunden", "Nothing wrong found")
                .to_owned(),
        )
    } else {
        (
            m.fg_bold(pal::GREEN, "✓"),
            lang.pick("Alles in Ordnung", "All good").to_owned(),
        )
    };
    if unknown > 0 {
        extra.push(lang.pick(format!("{unknown} unbekannt"), format!("{unknown} unknown")));
    }
    let extra: String = extra.iter().map(|e| format!(" · {e}")).collect();
    format!(
        "{INDENT}{mark} {}{}",
        m.bold(&headline),
        m.fg(pal::GREY, &extra)
    )
}

fn label_width(steps: &[Step], lang: Lang) -> usize {
    steps
        .iter()
        .map(|s| s.label().get(lang).chars().count())
        .max()
        .unwrap_or(0)
}

/// Shows the rows as they finish and the closing line.
///
/// Each check runs on its own detached thread, so the screen keeps moving while one waits and Ctrl-C stops at once (a check still
/// running is simply left behind when the program ends). Only the running line is redrawn: the report is taller than many terminals.
pub fn show(term: &mut Term, host: &str, lang: Lang, machine: Arc<Machine>) -> Result<Vec<Item>> {
    let m = term.mode();
    let width = usize::from(term.caps.width);
    let (os, steps) = {
        let env = machine.env();
        (env.os.clone(), plan(&env))
    };
    let label_w = label_width(&steps, lang);
    term.blank();
    for l in head_lines(m, host, lang, &os) {
        term.line(&l);
    }
    if term.caps.live {
        term.hide_cursor();
    }
    let started = std::time::Instant::now();
    let mut done: Vec<Item> = Vec::with_capacity(steps.len());
    let mut group = None;
    for step in steps {
        if group != Some(step.group()) {
            group = Some(step.group());
            term.blank();
            term.line(&format!("{INDENT}{}", m.bold(step.group().title(lang))));
        }
        let mark = term.mark();
        let item = if term.caps.live {
            let (tx, rx) = mpsc::channel();
            let (worker, step_of_worker) = (Arc::clone(&machine), step.clone());
            std::thread::spawn(move || {
                let _ = tx.send(run_step(&step_of_worker, &worker.env()));
            });
            loop {
                let t = if term.caps.animate {
                    started.elapsed().as_secs_f32()
                } else {
                    0.0
                };
                let label = step.label();
                let label = label.get(lang);
                let running = format!(
                    "{DETAIL}{} {}{}{}",
                    pulse_dot(m, t),
                    m.bold(label),
                    pad(label, label_w),
                    m.fg(pal::CYAN, lang.pick("prüft", "checking"))
                );
                term.repaint(mark, &[running]);
                match rx.try_recv() {
                    Ok(item) => break item,
                    // A check that panicked counts as unknown instead of taking the screen down.
                    Err(mpsc::TryRecvError::Disconnected) => break crashed(&step),
                    Err(mpsc::TryRecvError::Empty) => {}
                }
                term.wait(Duration::from_millis(40))?;
            }
        } else {
            run_step(&step, &machine.env())
        };
        let lines = row_lines(m, &item, label_w, lang, width);
        if term.caps.live {
            term.repaint(mark, &lines);
        } else {
            for l in &lines {
                term.line(l);
            }
        }
        term.flush()?;
        done.push(item);
    }
    term.blank();
    term.line(&verdict_line(m, &done, lang, &os));
    term.flush()?;
    Ok(done)
}

fn crashed(step: &Step) -> Item {
    let label = step.label();
    Item {
        id: "check".to_owned(),
        group: step.group(),
        label,
        level: Level::Info,
        unknown: true,
        detail: text(
            "unknown (the check crashed)",
            "unbekannt (die Prüfung ist abgestürzt)",
        ),
        advice: None,
        code: None,
        facts: Value::Null,
    }
}

/// The whole text for finished rows, without colour and without wrapping: what the screen shows at the end.
#[cfg(test)]
pub(crate) fn plain_screen(host: &str, items: &[Item], lang: Lang, os: &Os) -> String {
    let m = ColorMode::None;
    let label_w = items
        .iter()
        .map(|i| i.label.get(lang).chars().count())
        .max()
        .unwrap_or(0);
    let mut out = String::from("\n");
    for l in head_lines(m, host, lang, os) {
        out.push_str(&l);
        out.push('\n');
    }
    let mut group = None;
    for i in items {
        if group != Some(i.group) {
            group = Some(i.group);
            out.push_str(&format!("\n{INDENT}{}\n", i.group.title(lang)));
        }
        for l in row_lines(m, i, label_w, lang, 1000) {
            out.push_str(&l);
            out.push('\n');
        }
    }
    out.push('\n');
    out.push_str(&verdict_line(m, items, lang, os));
    out.push('\n');
    out
}

#[cfg(test)]
#[path = "checkup_tests.rs"]
mod tests;
