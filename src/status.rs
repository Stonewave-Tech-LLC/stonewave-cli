//! `stonewave status`: what is true on this machine right now. It reads files and asks systemd; it talks to nobody.

use serde_json::{Value, json};

use crate::banner;
use crate::connect::tame;
use crate::flow::{Host, Outcome};
use crate::lang::Lang;
use crate::realsys::RealSys;
use crate::relay::{IDENTITY_FILE, Identity};
use crate::setup::{self, Sys};
use crate::sshport;
use crate::style::{ColorMode, pal};
use crate::term::{Result, Term};
use crate::ui::{DETAIL, INDENT, kv};

/// The schema name of `status --json` (on a Linux server and, with `"os": "windows"`, on a PC).
pub const SCHEMA: &str = "stonewave.status/1";

/// What reading the state file said. `/var/lib/stonewave` is private to the daemon user, so a person without sudo gets
/// `Denied`, which is not the same as "not set up".
#[derive(Debug, Clone, PartialEq)]
pub enum Access {
    Found(serde_json::Value),
    Missing,
    Denied,
}

pub fn read_access(path: &str) -> Access {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).map_or(Access::Missing, Access::Found),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Access::Denied,
        Err(_) => Access::Missing,
    }
}

fn read_json(path: &str) -> Option<serde_json::Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

pub(crate) fn age_of(now: u64, ts: u64, lang: Lang) -> String {
    let d = now.saturating_sub(ts);
    match (d, lang) {
        (0..=89, Lang::De) => format!("vor {d} s"),
        (90..=5399, Lang::De) => format!("vor {} Min.", d / 60),
        (_, Lang::De) => format!("vor {} Std.", d / 3600),
        (0..=89, Lang::En) => format!("{d} s ago"),
        (90..=5399, Lang::En) => format!("{} min ago", d / 60),
        (_, Lang::En) => format!("{} h ago", d / 3600),
    }
}

/// How wide the label column is: the longest German label is "Zugang für Agenten (SSH)".
fn label_width(lang: Lang) -> usize {
    lang.pick(26, 11)
}

fn line(m: ColorMode, lang: Lang, label: &str, value: &str) -> String {
    kv(m, DETAIL, label, label_width(lang), value)
}

/// What `systemctl is-active` says, in words for a person (an unknown answer is shown as it is).
fn unit_word(state: &str, lang: Lang) -> String {
    match (state, lang) {
        (_, Lang::En) => state.to_owned(),
        ("active", _) => "aktiv".to_owned(),
        ("inactive", _) => "nicht aktiv".to_owned(),
        ("failed", _) => "ausgefallen".to_owned(),
        ("activating", _) => "startet".to_owned(),
        ("unknown", _) => "unbekannt".to_owned(),
        (other, _) => other.to_owned(),
    }
}

/// The state of the line to Wave, as the daemon wrote it, in words for a person.
fn tunnel_word(state: &str, lang: Lang) -> Option<&'static str> {
    match (state, lang) {
        ("connected", Lang::De) => Some("verbunden"),
        ("revoked", Lang::De) => Some("von Wave gesperrt"),
        ("connecting", Lang::De) => Some("verbindet"),
        ("reconnecting", Lang::De) => Some("verbindet neu"),
        ("checking", Lang::De) => Some("prüft noch einmal"),
        ("local", Lang::De) => Some("nur lokal"),
        ("connected", Lang::En) => Some("connected"),
        ("revoked", Lang::En) => Some("revoked by Wave"),
        _ => None,
    }
}

/// The kind of a network failure the daemon reports as the text of the system (an OS error such as "Connection refused (os error 111)", a
/// failed name lookup, a curl that cannot be started), said in German by its kind the way the checks of `doctor` say theirs. `None`: not
/// one of the known kinds, so the caller shows the text after the lead-in "Meldung des Dienstes:".
fn network_kind_de(detail: &str) -> Option<String> {
    let low = detail.to_lowercase();
    // `curl: ...` is the text of a curl that could not be started at all
    if let Some(why) = low.strip_prefix("curl: ") {
        let missing = why.contains("no such file")
            || why.contains("not found")
            || why.contains("cannot find");
        return Some(if missing {
            "curl ist nicht installiert (der Dienst braucht es für die Verbindung zu Wave)"
                .to_owned()
        } else {
            "curl lässt sich nicht starten".to_owned()
        });
    }
    let has = |needles: &[&str]| needles.iter().any(|n| low.contains(n));
    let kind = if has(&[
        "failed to lookup address",
        "name or service not known",
        "temporary failure in name resolution",
        "nodename nor servname",
        "could not resolve host",
        "no address associated with hostname",
        "name resolution",
        "dns error",
    ]) {
        "Name nicht gefunden (Namenssuche fehlgeschlagen)"
    } else if has(&["connection refused"]) {
        "Verbindung abgelehnt"
    } else if has(&["connection reset"]) {
        "Verbindung zurückgesetzt"
    } else if has(&[
        "connection aborted",
        "broken pipe",
        "unexpected end of file",
    ]) {
        "Verbindung abgebrochen"
    } else if has(&["timed out", "timeout"]) {
        "keine Antwort in der Zeit"
    } else if has(&["network is unreachable", "network unreachable"]) {
        "Netz nicht erreichbar"
    } else if has(&[
        "no route to host",
        "host is unreachable",
        "host unreachable",
    ]) {
        "Rechner nicht erreichbar"
    } else if has(&["permission denied", "operation not permitted"]) {
        "nicht erlaubt"
    } else if has(&["valid utf-8"]) {
        "die Antwort war kein gültiger Text"
    } else {
        return None;
    };
    Some(format!("keine Verbindung zu Wave: {kind}"))
}

/// What the daemon wrote into the state of the line (why it is not connected), said in German. The daemon writes English; its report format is
/// not touched, the words are mapped here by their pattern. `None`: not one of the known reasons, so the caller shows it after a German
/// lead-in instead of in the middle of a German sentence.
fn tunnel_reason_de(detail: &str) -> Option<String> {
    let code_only = |s: &str| {
        !s.is_empty()
            && s.chars().count() <= 40
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    };
    let known = match detail {
        "Wave cut this server off" => "Wave hat diesen Server abgekoppelt",
        "not connected: run `sudo stonewave connect`" => {
            "nicht verbunden: `sudo stonewave connect` verbindet ihn"
        }
        "no answer from the relay (is it reachable?)" => {
            "keine Antwort von Wave (ist es erreichbar?)"
        }
        "the answer was not from the relay" => "die Antwort kam nicht von Wave",
        "the line ended" => "die Leitung ist abgebrochen",
        "stopped" => "angehalten",
        "no answer" => "keine Antwort",
        "no status code" => "keine Statusangabe in der Antwort",
        "line too long" => "die Antwort war zu lang",
        "unknown_error" => "Wave meldet einen unbekannten Fehler",
        "Wave says it cut this server off; asking again on a new connection" => {
            "Wave meldet, es habe diesen Server abgekoppelt; der Dienst fragt auf einer neuen Verbindung noch einmal nach"
        }
        _ => "",
    };
    if !known.is_empty() {
        return Some(known.to_owned());
    }
    if let Some(code) = detail.strip_prefix("refused: ").filter(|c| code_only(c)) {
        return Some(format!("Wave hat die Verbindung abgelehnt (Code: {code})"));
    }
    if let Some(why) = detail.strip_prefix("bye: ").filter(|c| code_only(c)) {
        return Some(format!("Wave hat die Leitung beendet (Grund: {why})"));
    }
    if let Some(n) = detail
        .strip_prefix("HTTP ")
        .filter(|n| n.len() == 3 && n.chars().all(|c| c.is_ascii_digit()))
    {
        return Some(format!("Die Antwort war ein Fehler (HTTP {n})"));
    }
    if let Some(kind) = network_kind_de(detail) {
        return Some(kind);
    }
    None
}

/// The reason of the line in the reader's language. English is what the daemon wrote. German is mapped by [`tunnel_reason_de`]; what is
/// not known is shown after "Meldung des Dienstes:", so no sentence is half German and half English.
pub(crate) fn tunnel_reason(detail: &str, lang: Lang) -> String {
    match lang {
        Lang::En => detail.to_owned(),
        Lang::De => {
            tunnel_reason_de(detail).unwrap_or_else(|| format!("Meldung des Dienstes: {detail}"))
        }
    }
}

/// One warn or fail check of the daemon's health report, as one line. The daemon reports an id and an English sentence. German: the label
/// of the check and the sentence mapped by `doctor::detail_de`; a sentence that is not known comes after "Meldung des Dienstes:".
/// English: the id and the sentence as they were reported.
fn check_line(id: &str, detail: &str, lang: Lang) -> String {
    match lang {
        Lang::En => format!("{id}: {detail}"),
        Lang::De => {
            let label = crate::doctor::CHECKS
                .iter()
                .find(|c| c.0 == id)
                .map_or(id, |c| c.2);
            match crate::doctor::detail_de(id, detail) {
                Some(said) => format!("{label}: {said}"),
                None => format!("{label}: Meldung des Dienstes: {detail}"),
            }
        }
    }
}

/// [`check_line`] for a check of a Windows PC: the label and the sentence come from the list of a PC (`pc_doctor`), not from the Linux list.
pub(crate) fn check_line_pc(id: &str, detail: &str, lang: Lang) -> String {
    match lang {
        Lang::En => format!("{id}: {detail}"),
        Lang::De => {
            let label = crate::pc_doctor::label_de(id);
            match crate::pc_doctor::detail_de(id, detail) {
                Some(said) => format!("{label}: {said}"),
                None => format!("{label}: Meldung des Dienstes: {detail}"),
            }
        }
    }
}

/// The lines of `stonewave status` below the banner, for what was read ([`Inputs`]). Pure, so a test can read it in both languages.
pub fn render(m: ColorMode, i: &Inputs, lang: Lang) -> Vec<String> {
    let mut out = Vec::new();
    let state = match &i.state {
        Access::Found(v) => v,
        Access::Denied => {
            out.push(format!(
                "{INDENT}{}",
                m.fg(
                    pal::GREY,
                    lang.pick(
                        "Dafür brauchst du sudo: Der Zustand von Stonewave gehört einem eigenen Benutzer. Starte `sudo stonewave status`.",
                        "Needs sudo to read: the state of Stonewave is private to its own user. Run `sudo stonewave status`."
                    )
                )
            ));
            return out;
        }
        Access::Missing => {
            out.push(format!(
                "{INDENT}{}",
                m.fg(
                    pal::GREY,
                    lang.pick(
                        "Stonewave ist auf diesem Server nicht eingerichtet. `sudo stonewave connect` verbindet ihn mit Wave.",
                        "Not set up on this server. `sudo stonewave connect` connects it to Wave."
                    )
                )
            ));
            return out;
        }
    };
    match &i.identity {
        Some(id) => out.push(line(
            m,
            lang,
            "Server",
            &format!("{} · {}", id.name, id.company),
        )),
        None => out.push(line(
            m,
            lang,
            "Server",
            &m.fg(
                pal::GREY,
                lang.pick(
                    "nicht mit Wave verbunden (nur hier eingerichtet)",
                    "not connected to Wave (set up locally)",
                ),
            ),
        )),
    }
    if state["revoked"].as_bool() == Some(true) {
        out.push(line(
            m,
            lang,
            lang.pick("Zugang", "Access"),
            &m.fg(
                pal::AMBER,
                lang.pick(
                    "gesperrt · `sudo stonewave setup` öffnet ihn wieder",
                    "revoked · `sudo stonewave setup` opens it again",
                ),
            ),
        ));
    }
    if i.identity.is_some() {
        let text = match &i.tunnel {
            Some(t) => {
                let st = t["state"].as_str().unwrap_or("?");
                let detail = t["detail"].as_str().unwrap_or("");
                let when = age_of(i.now, t["ts"].as_u64().unwrap_or(0), lang);
                let word = tunnel_word(st, lang).unwrap_or(st);
                let colored = match st {
                    "connected" => m.fg_bold(pal::GREEN, word),
                    "revoked" => m.fg_bold(pal::RED, word),
                    _ => m.fg(pal::AMBER, word),
                };
                let extra = if detail.is_empty() {
                    when
                } else {
                    format!("{when} · {}", tunnel_reason(detail, lang))
                };
                format!("{colored}  {}", m.fg(pal::GREY, &extra))
            }
            None => m.fg(
                pal::GREY,
                lang.pick(
                    "der Stonewave-Dienst hat sich noch nicht gemeldet",
                    "the daemon has not reported yet",
                ),
            ),
        };
        out.push(line(m, lang, lang.pick("Leitung zu Wave", "Line"), &text));
    }
    // "trusted" means: the server accepts what this admin device signs, so the device may let agents in
    let trusted = match (i.trusted_devices, lang) {
        (0, Lang::De) => "kein Admin-Gerät eingetragen".to_owned(),
        (1, Lang::De) => "1 Admin-Gerät darf Zugänge freigeben".to_owned(),
        (n, Lang::De) => format!("{n} Admin-Geräte dürfen Zugänge freigeben"),
        (n, Lang::En) => format!("{n} admin device(s) trusted"),
    };
    out.push(line(
        m,
        lang,
        lang.pick("Zugang für Agenten (SSH)", "Agent SSH"),
        &match i.agent_port {
            Some(port) => format!(
                "{} · 127.0.0.1:{port} · {trusted}",
                unit_word(&i.agent_ssh, lang)
            ),
            None => lang
                .pick(
                    "ausgeschaltet (so eingerichtet)",
                    "switched off (set up this way)",
                )
                .to_owned(),
        },
    ));
    let health = lang.pick("Zustand", "Health");
    match &i.health {
        Some(h) => {
            let v = &h["health"];
            let n = |k: &str| v["metrics"][k].as_f64();
            let mut parts = Vec::new();
            if let (Some(f), Some(t)) = (n("disk_free_mb"), n("disk_total_mb")) {
                parts.push(match lang {
                    Lang::De => {
                        format!("Festplatte {:.0} von {:.0} GB frei", f / 1024.0, t / 1024.0)
                    }
                    Lang::En => format!("disk {:.0} of {:.0} GB free", f / 1024.0, t / 1024.0),
                });
            }
            if let (Some(f), Some(t)) = (n("mem_available_mb"), n("mem_total_mb")) {
                parts.push(match lang {
                    Lang::De => format!("Speicher {f:.0} von {t:.0} MB frei"),
                    Lang::En => format!("memory {f:.0} of {t:.0} MB free"),
                });
            }
            if let Some(l) = n("load1") {
                parts.push(format!("{} {l:.2}", lang.pick("Last", "load")));
            }
            let when = m.fg(
                pal::GREY,
                &age_of(i.now, h["ts"].as_u64().unwrap_or(0), lang),
            );
            out.push(line(
                m,
                lang,
                health,
                &format!("{}  {when}", parts.join(" · ")),
            ));
            if let Some(checks) = v["checks"].as_array() {
                for c in checks
                    .iter()
                    .filter(|c| matches!(c["level"].as_str(), Some("warn" | "fail")))
                {
                    // the id and the sentence are what the daemon reported; German says them by the table in `doctor`
                    let text = check_line(
                        c["id"].as_str().unwrap_or("?"),
                        c["detail"].as_str().unwrap_or(""),
                        lang,
                    );
                    out.push(format!(
                        "{DETAIL}{:w$}{}",
                        "",
                        m.fg(pal::AMBER, &text),
                        w = label_width(lang)
                    ));
                }
            }
        }
        None => out.push(line(
            m,
            lang,
            health,
            &m.fg(
                pal::GREY,
                lang.pick(
                    "noch kein Bericht (der Stonewave-Dienst schreibt jede Minute einen)",
                    "no report yet (the daemon writes one every minute)",
                ),
            ),
        )),
    }
    out
}

pub fn show(term: &mut Term, host: &Host, lang: Lang) -> Result<Outcome> {
    let m = term.mode();
    term.blank();
    term.line(&banner::compact(m, &host.name));
    term.blank();
    for l in render(m, &gather(), lang) {
        term.line(&l);
    }
    term.flush()?;
    Ok(Outcome::Done)
}

// ------------------------------------------------------------------ `status --json`

/// Metrics the health report may carry (the relay accepts exactly these).
const METRICS: [&str; 7] = [
    "disk_free_mb",
    "disk_total_mb",
    "mem_available_mb",
    "mem_total_mb",
    "load1",
    "uptime_s",
    "updates",
];

/// Everything the report is made from, read once. The report itself is a pure function of this.
#[derive(Debug, Clone)]
pub struct Inputs {
    pub now: u64,
    pub state: Access,
    pub identity: Option<Identity>,
    pub tunnel: Option<Value>,
    pub health: Option<Value>,
    pub trusted_devices: usize,
    /// The port of the agent sshd, as its configuration says; `None` where the server was set up without it.
    pub agent_port: Option<u16>,
    /// `systemctl is-active` of the agent sshd and of the daemon ("active", "inactive", "failed", ...).
    pub agent_ssh: String,
    pub daemon: String,
}

fn unit_state(unit: &str) -> String {
    let out = RealSys.run("systemctl", &["is-active", unit]).out;
    match tame(out.trim(), 20) {
        s if s.is_empty() => "unknown".to_owned(),
        s => s,
    }
}

pub fn gather() -> Inputs {
    let state = read_access(setup::STATE);
    let identity = Identity::parse(
        &std::fs::read_to_string(format!("{}/{IDENTITY_FILE}", setup::VAR_LIB)).unwrap_or_default(),
    );
    let set_up = matches!(state, Access::Found(_));
    let agent_ssh = if set_up {
        unit_state("stonewave-sshd")
    } else {
        String::new()
    };
    // closed means closed: a unit that still runs is shown as what it is
    let closed = std::path::Path::new(setup::NO_AGENT_SSH).exists() && agent_ssh != "active";
    Inputs {
        now: crate::daemon::now_secs(),
        identity,
        tunnel: read_json(crate::daemon::TUNNEL_FILE),
        health: read_json(crate::daemon::HEALTH_FILE),
        trusted_devices: std::fs::read_to_string(setup::TRUST)
            .map(|t| setup::read_trust(&t).len())
            .unwrap_or(0),
        agent_port: (!closed).then(|| {
            sshport::in_config(std::fs::read_to_string(setup::SSHD_CONFIG).ok().as_deref())
        }),
        agent_ssh,
        daemon: if set_up {
            unit_state("stonewaved")
        } else {
            String::new()
        },
        state,
    }
}

/// The health report, rebuilt field by field like the relay does: nothing unknown is passed on.
pub(crate) fn health_json(h: &Value, now: u64) -> Value {
    let v = &h["health"];
    let ts = h["ts"].as_u64().unwrap_or(0);
    let metrics: serde_json::Map<String, Value> = METRICS
        .iter()
        .map(|k| {
            let n = &v["metrics"][*k];
            (
                (*k).to_owned(),
                if n.is_number() {
                    n.clone()
                } else {
                    Value::Null
                },
            )
        })
        .collect();
    let units: serde_json::Map<String, Value> = ["stonewave-sshd", "sshd"]
        .iter()
        .filter_map(|k| {
            v["units"][*k]
                .as_bool()
                .map(|b| ((*k).to_owned(), Value::Bool(b)))
        })
        .collect();
    let checks: Vec<Value> = v["checks"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|c| {
            let level = c["level"]
                .as_str()
                .filter(|l| ["ok", "warn", "fail", "info"].contains(l))?;
            Some(json!({
                "id": tame(c["id"].as_str().unwrap_or("?"), 24),
                "level": level,
                "detail": tame(c["detail"].as_str().unwrap_or(""), 200),
            }))
        })
        .collect();
    json!({
        "ts": ts,
        "age_s": now.saturating_sub(ts),
        "version": tame(v["version"].as_str().unwrap_or(""), 24),
        "metrics": metrics,
        "units": units,
        "checks": checks,
    })
}

/// The one JSON object of `stonewave status --json`. Only what `status` shows (plus the daemon unit
/// state): never the server key, never tokens, never `server.json` as a whole.
pub fn report_json(i: &Inputs) -> Value {
    let base = |readable: bool, set_up: Value| {
        json!({
            "schema": SCHEMA,
            "applicable": true,
            "stonewave": crate::VERSION,
            "ts": i.now,
            "readable": readable,
            "set_up": set_up,
            "connected": false,
            "access_revoked": false,
            "server": null,
            "line": null,
            "daemon": null,
            "agent_ssh": null,
            "health": null,
        })
    };
    let state = match &i.state {
        Access::Denied => {
            let mut v = base(false, Value::Null);
            v["hint"] = json!(
                "cannot read /var/lib/stonewave as this user; run `sudo stonewave status --json`"
            );
            return v;
        }
        Access::Missing => return base(true, json!(false)),
        Access::Found(s) => s,
    };
    let mut v = base(true, json!(true));
    let revoked = state["revoked"].as_bool() == Some(true);
    v["access_revoked"] = json!(revoked);
    if let Some(id) = &i.identity {
        v["server"] = json!({ "name": tame(&id.name, 120), "company": tame(&id.company, 120) });
        if let Some(t) = &i.tunnel {
            let ts = t["ts"].as_u64().unwrap_or(0);
            v["line"] = json!({
                "state": tame(t["state"].as_str().unwrap_or("?"), 20),
                "detail": tame(t["detail"].as_str().unwrap_or(""), 200),
                "ts": ts,
                "age_s": i.now.saturating_sub(ts),
            });
        }
    }
    v["daemon"] = json!(i.daemon);
    v["agent_ssh"] = json!({
        "state": if i.agent_port.is_some() { i.agent_ssh.as_str() } else { "off" },
        "address": i.agent_port.map(|port| format!("127.0.0.1:{port}")),
        "trusted_devices": i.trusted_devices,
    });
    // "connected" must not rest on a stale file: the daemon has to be running too.
    v["connected"] =
        json!(!revoked && i.daemon == "active" && v["line"]["state"].as_str() == Some("connected"));
    v["health"] = i
        .health
        .as_ref()
        .map_or(Value::Null, |h| health_json(h, i.now));
    v
}

/// `stonewave status --json`: prints the report. Exit code 0 whenever a report could be made.
pub fn print_json() -> std::process::ExitCode {
    use std::io::Write;
    let text = report_json(&gather()).to_string();
    match writeln!(std::io::stdout().lock(), "{text}") {
        Ok(()) => std::process::ExitCode::SUCCESS,
        // The reader went away (`stonewave status --json | head`): nothing left to tell anyone.
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("stonewave: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REF: &str = "11111111-1111-4111-8111-111111111111.22222222-2222-4222-8222-222222222222";

    fn identity() -> Identity {
        Identity {
            server_ref: REF.into(),
            relay: "https://relay.example".into(),
            company: "acme".into(),
            name: "web-01".into(),
        }
    }

    fn inputs() -> Inputs {
        Inputs {
            now: 1_000_100,
            state: Access::Found(json!({ "revoked": false })),
            identity: Some(identity()),
            tunnel: Some(json!({ "state": "connected", "detail": "", "ts": 1_000_000u64 })),
            health: Some(json!({
                "ts": 1_000_040u64,
                "health": {
                    "ts": 1_000_040u64,
                    "version": "0.1.0",
                    "checks": [
                        { "id": "disk", "level": "warn", "detail": "only 2 GB left", "extra": 1 },
                        { "id": "ssh", "level": "bogus", "detail": "dropped" },
                    ],
                    "metrics": { "disk_free_mb": 2048, "load1": 0.5, "uptime_s": null, "secret": 1 },
                    "units": { "stonewave-sshd": true, "sshd": false, "other": true },
                    "something_else": "not passed on",
                },
            })),
            trusted_devices: 2,
            agent_port: Some(setup::AGENT_PORT),
            agent_ssh: "active".into(),
            daemon: "active".into(),
        }
    }

    #[test]
    fn every_state_carries_the_schema_of_status_and_it_is_not_the_health_schema() {
        assert_eq!(SCHEMA, "stonewave.status/1");
        assert_ne!(SCHEMA, crate::health_checks::SCHEMA);
        let mut missing = inputs();
        missing.state = Access::Missing;
        let mut denied = inputs();
        denied.state = Access::Denied;
        for i in [inputs(), missing, denied] {
            assert_eq!(report_json(&i)["schema"], SCHEMA);
        }
    }

    #[test]
    fn a_connected_server() {
        let v = report_json(&inputs());
        assert_eq!(v["readable"], true);
        assert_eq!(v["set_up"], true);
        assert_eq!(v["connected"], true);
        assert_eq!(v["access_revoked"], false);
        assert_eq!(v["server"], json!({ "name": "web-01", "company": "acme" }));
        assert_eq!(v["line"]["state"], "connected");
        assert_eq!(v["line"]["age_s"], 100);
        assert_eq!(v["daemon"], "active");
        assert_eq!(v["agent_ssh"]["state"], "active");
        assert_eq!(v["agent_ssh"]["address"], "127.0.0.1:2222");
        assert_eq!(v["agent_ssh"]["trusted_devices"], 2);
        assert_eq!(v["health"]["age_s"], 60);
        assert_eq!(v["health"]["metrics"]["disk_free_mb"], 2048);
        assert!(v["health"]["metrics"]["uptime_s"].is_null());
        assert!(
            v["health"]["metrics"]["updates"].is_null(),
            "missing is null"
        );
    }

    #[test]
    fn health_is_rebuilt_and_unknown_fields_are_dropped() {
        let h = report_json(&inputs())["health"].clone();
        let keys: Vec<&String> = h.as_object().unwrap().keys().collect();
        assert_eq!(keys.len(), 6, "{keys:?}");
        assert_eq!(
            h["checks"].as_array().unwrap().len(),
            1,
            "a check with an unknown level is dropped"
        );
        assert!(h["checks"][0].get("extra").is_none());
        assert!(h["metrics"].get("secret").is_none());
        assert_eq!(h["units"], json!({ "stonewave-sshd": true, "sshd": false }));
        assert!(!h.to_string().contains("not passed on"));
    }

    #[test]
    fn no_key_material_and_no_server_ref() {
        let mut i = inputs();
        i.tunnel = Some(json!({ "state": "reconnecting", "detail": "refused: x", "ts": 1u64 }));
        let text = report_json(&i).to_string();
        assert!(
            !text.contains(REF),
            "the server ref is not shown by status, so it is not here"
        );
        assert!(!text.contains("relay.example"));
        assert!(!text.to_lowercase().contains("seed"));
        assert!(!text.contains("server.key"));
    }

    #[test]
    fn not_set_up_is_a_report_not_an_error() {
        let mut i = inputs();
        i.state = Access::Missing;
        let v = report_json(&i);
        assert_eq!(v["readable"], true);
        assert_eq!(v["set_up"], false);
        assert_eq!(v["connected"], false);
        assert!(v["server"].is_null() && v["health"].is_null() && v["daemon"].is_null());
    }

    #[test]
    fn a_folder_we_may_not_read_is_not_called_not_set_up() {
        let mut i = inputs();
        i.state = Access::Denied;
        let v = report_json(&i);
        assert_eq!(v["readable"], false);
        assert!(v["set_up"].is_null());
        assert!(v["hint"].as_str().unwrap().contains("sudo"));
        assert_eq!(v["connected"], false);
    }

    #[test]
    fn a_stale_connected_file_with_a_dead_daemon_is_not_connected() {
        let mut i = inputs();
        i.daemon = "inactive".into();
        let v = report_json(&i);
        assert_eq!(v["connected"], false);
        assert_eq!(
            v["line"]["state"], "connected",
            "the file is shown as it is"
        );
        assert_eq!(v["daemon"], "inactive");
    }

    #[test]
    fn revoked_is_never_connected() {
        let mut i = inputs();
        i.state = Access::Found(json!({ "revoked": true }));
        i.tunnel = Some(
            json!({ "state": "revoked", "detail": "Wave cut this server off", "ts": 1_000_050u64 }),
        );
        let v = report_json(&i);
        assert_eq!(v["access_revoked"], true);
        assert_eq!(v["connected"], false);
        assert_eq!(v["line"]["state"], "revoked");
    }

    #[test]
    fn set_up_locally_without_wave_has_no_server_and_no_line() {
        let mut i = inputs();
        i.identity = None;
        let v = report_json(&i);
        assert!(v["server"].is_null() && v["line"].is_null());
        assert_eq!(v["connected"], false);
        assert_eq!(v["set_up"], true);
    }

    #[test]
    fn strange_text_is_tamed_and_the_output_is_one_line() {
        let mut i = inputs();
        i.tunnel = Some(json!({ "state": "x", "detail": "a\u{1b}[31mb\nc", "ts": 1u64 }));
        let text = report_json(&i).to_string();
        assert!(!text.contains('\u{1b}'));
        assert!(!text.contains('\n'), "one physical line");
        assert!(text.contains("a?[31mb?c"));
    }

    fn temp(name: &str) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("sw-status-{}-{name}", std::process::id()));
        let _ = std::fs::remove_file(&p);
        p
    }

    #[test]
    fn a_missing_file_is_not_set_up_and_a_readable_one_is_found() {
        let p = temp("a");
        assert_eq!(read_access(p.to_str().unwrap()), Access::Missing);
        std::fs::write(&p, r#"{"version":"1"}"#).unwrap();
        assert_eq!(
            read_access(p.to_str().unwrap()),
            Access::Found(serde_json::json!({"version": "1"}))
        );
        std::fs::write(&p, "not json").unwrap();
        assert_eq!(read_access(p.to_str().unwrap()), Access::Missing);
        let _ = std::fs::remove_file(&p);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_the_user_may_not_read_says_denied_not_missing() {
        use std::os::unix::fs::PermissionsExt;
        let p = temp("b");
        std::fs::write(&p, "{}").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o000)).unwrap();
        // root reads anything: then there is nothing to check here
        if std::fs::read_to_string(&p).is_err() {
            assert_eq!(read_access(p.to_str().unwrap()), Access::Denied);
        }
        let _ = std::fs::remove_file(&p);
    }

    fn screen(i: &Inputs, lang: Lang) -> String {
        render(ColorMode::None, i, lang).join(
            "
",
        ) + "
"
    }

    /// Words of the English screen; none is left in the German one (the daemon's own health sentences are data and not in these fixtures).
    const ENGLISH: [&str; 11] = [
        "Needs sudo",
        "Not set up",
        "not connected",
        "revoked",
        "connected  ",
        "daemon",
        " ago",
        "admin device",
        "free",
        "no report",
        "reported",
    ];

    fn variants() -> Vec<(&'static str, Inputs)> {
        let mut revoked = inputs();
        revoked.state = Access::Found(json!({ "revoked": true }));
        revoked.tunnel = Some(
            json!({ "state": "revoked", "detail": "Wave cut this server off", "ts": 1_000_050u64 }),
        );
        let mut retry = inputs();
        retry.tunnel =
            Some(json!({ "state": "reconnecting", "detail": "refused: x", "ts": 1_000_090u64 }));
        let mut local = inputs();
        local.identity = None;
        local.health = None;
        let mut quiet = inputs();
        quiet.tunnel = None;
        quiet.trusted_devices = 1;
        quiet.agent_ssh = "inactive".into();
        let mut denied = inputs();
        denied.state = Access::Denied;
        let mut missing = inputs();
        missing.state = Access::Missing;
        vec![
            ("connected", inputs()),
            ("revoked", revoked),
            ("reconnecting", retry),
            ("local", local),
            ("quiet", quiet),
            ("denied", denied),
            ("missing", missing),
        ]
    }

    #[test]
    fn the_screen_is_german_by_default_and_english_on_request() {
        for (name, i) in variants() {
            let de = screen(&i, Lang::De);
            let en = screen(&i, Lang::En);
            assert_ne!(de, en, "{name}");
            assert_eq!(de.lines().count(), en.lines().count(), "{name}");
            for w in ENGLISH {
                assert!(
                    !de.contains(w),
                    "{name}: `{w}` in the German screen
{de}"
                );
            }
            if name == "connected" || name == "revoked" {
                println!(
                    "--- status {name}, de
{de}--- status {name}, en
{en}"
                );
            }
        }
    }

    #[test]
    fn the_connected_screen_in_both_languages() {
        let de = screen(&inputs(), Lang::De);
        assert!(
            de.contains("Server                    web-01 · acme"),
            "{de}"
        );
        assert!(
            de.contains("Leitung zu Wave           verbunden  vor 1 Min."),
            "{de}"
        );
        assert!(
            de.contains("Zugang für Agenten (SSH)  aktiv · 127.0.0.1:2222 · 2 Admin-Geräte dürfen Zugänge freigeben"),
            "{de}"
        );
        assert!(
            de.contains("Zustand                  ")
                && de.contains("Last 0.50")
                && de.contains("vor 60 s"),
            "{de}"
        );
        let en = screen(&inputs(), Lang::En);
        assert!(en.contains("Line       connected  1 min ago"), "{en}");
        assert!(
            en.contains("active · 127.0.0.1:2222 · 2 admin device(s) trusted"),
            "{en}"
        );
        assert!(
            en.contains("Health     ") && en.contains("load 0.50") && en.contains("60 s ago"),
            "{en}"
        );
        // English shows what the daemon reported; German says a sentence it does not know after a lead-in, never in the middle of a sentence
        assert!(en.contains("disk: only 2 GB left"));
        assert!(
            de.contains("Festplatte: Meldung des Dienstes: only 2 GB left"),
            "{de}"
        );
    }

    #[test]
    fn the_two_sentences_the_daemon_writes_itself_are_said_in_german_the_rest_is_labelled() {
        let mut revoked = inputs();
        revoked.tunnel = Some(
            json!({ "state": "revoked", "detail": "Wave cut this server off", "ts": 1_000_050u64 }),
        );
        let de = screen(&revoked, Lang::De);
        assert!(
            de.contains("von Wave gesperrt") && de.contains("Wave hat diesen Server abgekoppelt"),
            "{de}"
        );
        let mut retry = inputs();
        retry.tunnel =
            Some(json!({ "state": "reconnecting", "detail": "refused: x", "ts": 1_000_090u64 }));
        let de = screen(&retry, Lang::De);
        assert!(
            de.contains("verbindet neu")
                && de.contains("Wave hat die Verbindung abgelehnt (Code: x)"),
            "{de}"
        );
        let en = screen(&retry, Lang::En);
        assert!(
            en.contains("reconnecting") && en.contains("10 s ago · refused: x"),
            "{en}"
        );
    }

    #[test]
    fn the_age_is_said_in_both_languages() {
        assert_eq!(age_of(1000, 940, Lang::De), "vor 60 s");
        assert_eq!(age_of(1000, 940, Lang::En), "60 s ago");
        assert_eq!(age_of(6_000, 1_000, Lang::De), "vor 83 Min.");
        assert_eq!(age_of(6_000, 1_000, Lang::En), "83 min ago");
        assert_eq!(age_of(100_000, 1_000, Lang::De), "vor 27 Std.");
        assert_eq!(age_of(100_000, 1_000, Lang::En), "27 h ago");
    }

    /// Every reason the daemon can write into the state of the line (see `tunnel.rs` and `daemon.rs`) is said in German, and the ones that
    /// carry a code say the code and nothing else of the daemon's English.
    #[test]
    fn every_known_reason_of_the_line_is_said_in_german() {
        for (en, de) in [
            (
                "Wave cut this server off",
                "Wave hat diesen Server abgekoppelt",
            ),
            (
                "not connected: run `sudo stonewave connect`",
                "nicht verbunden: `sudo stonewave connect` verbindet ihn",
            ),
            (
                "no answer from the relay (is it reachable?)",
                "keine Antwort von Wave (ist es erreichbar?)",
            ),
            (
                "the answer was not from the relay",
                "die Antwort kam nicht von Wave",
            ),
            ("the line ended", "die Leitung ist abgebrochen"),
            ("stopped", "angehalten"),
            ("no answer", "keine Antwort"),
            ("HTTP 503", "Die Antwort war ein Fehler (HTTP 503)"),
            (
                "refused: bad_token",
                "Wave hat die Verbindung abgelehnt (Code: bad_token)",
            ),
            (
                "bye: restart",
                "Wave hat die Leitung beendet (Grund: restart)",
            ),
        ] {
            assert_eq!(tunnel_reason(en, Lang::De), de, "{en}");
            assert_eq!(
                tunnel_reason(en, Lang::En),
                en,
                "English is what the daemon wrote"
            );
            assert!(!de.to_lowercase().contains("relay"), "{de}");
        }
        // unknown, or a reason that is a sentence and not a code: after a lead-in, in no German sentence
        for en in [
            "something nobody has seen (os error 999)",
            "refused: it did not like you",
            "HTTP 12x",
            "x",
        ] {
            assert_eq!(
                tunnel_reason(en, Lang::De),
                format!("Meldung des Dienstes: {en}")
            );
        }
    }

    /// Everything `tunnel.rs` can write as the state or the reason of the line has a German word, or is shown after the lead-in: the guard
    /// for the three that were missing (the state `checking`, the reason of the second look, and the network errors of the system).
    #[test]
    fn the_state_checking_and_the_network_errors_of_the_line_are_said_in_german() {
        assert_eq!(tunnel_word("checking", Lang::De), Some("prüft noch einmal"));
        assert_eq!(
            tunnel_word("checking", Lang::En),
            None,
            "English shows the state as the daemon wrote it"
        );
        for state in [
            "connected",
            "revoked",
            "connecting",
            "reconnecting",
            "local",
            "checking",
        ] {
            assert!(tunnel_word(state, Lang::De).is_some(), "{state}");
        }
        assert_eq!(
            tunnel_reason(
                "Wave says it cut this server off; asking again on a new connection",
                Lang::De
            ),
            "Wave meldet, es habe diesen Server abgekoppelt; der Dienst fragt auf einer neuen Verbindung noch einmal nach"
        );
        // what the system says, by kind (Linux io errors, curl that cannot start, a failed name lookup)
        for (en, de) in [
            (
                "Connection refused (os error 111)",
                "keine Verbindung zu Wave: Verbindung abgelehnt",
            ),
            (
                "Connection reset by peer (os error 104)",
                "keine Verbindung zu Wave: Verbindung zurückgesetzt",
            ),
            (
                "Broken pipe (os error 32)",
                "keine Verbindung zu Wave: Verbindung abgebrochen",
            ),
            (
                "Connection timed out (os error 110)",
                "keine Verbindung zu Wave: keine Antwort in der Zeit",
            ),
            (
                "Network is unreachable (os error 101)",
                "keine Verbindung zu Wave: Netz nicht erreichbar",
            ),
            (
                "No route to host (os error 113)",
                "keine Verbindung zu Wave: Rechner nicht erreichbar",
            ),
            (
                "failed to lookup address information: Name or service not known",
                "keine Verbindung zu Wave: Name nicht gefunden (Namenssuche fehlgeschlagen)",
            ),
            (
                "Temporary failure in name resolution",
                "keine Verbindung zu Wave: Name nicht gefunden (Namenssuche fehlgeschlagen)",
            ),
            (
                "Permission denied (os error 13)",
                "keine Verbindung zu Wave: nicht erlaubt",
            ),
            (
                "stream did not contain valid UTF-8",
                "keine Verbindung zu Wave: die Antwort war kein gültiger Text",
            ),
            (
                "curl: No such file or directory (os error 2)",
                "curl ist nicht installiert (der Dienst braucht es für die Verbindung zu Wave)",
            ),
            (
                "curl: Permission denied (os error 13)",
                "curl lässt sich nicht starten",
            ),
        ] {
            let said = tunnel_reason(en, Lang::De);
            assert_eq!(said, de, "{en}");
            assert!(!said.contains("os error"), "{said}");
            assert_eq!(tunnel_reason(en, Lang::En), en);
        }
        // a text of the system that is of no known kind is not guessed at and not mixed into a German sentence
        for en in [
            "Operation not supported (os error 95)",
            "something nobody has seen",
        ] {
            assert_eq!(
                tunnel_reason(en, Lang::De),
                format!("Meldung des Dienstes: {en}")
            );
        }
        // the HTTP error says what it is: an error as the answer, not that Wave answered
        assert_eq!(
            tunnel_reason("HTTP 502", Lang::De),
            "Die Antwort war ein Fehler (HTTP 502)"
        );
    }

    #[test]
    fn the_checks_of_the_health_report_are_said_by_label_and_german_sentence() {
        assert_eq!(
            check_line("disk", "only 300 MB free on /var", Lang::De),
            "Festplatte: nur 300 MB frei auf /var"
        );
        assert_eq!(
            check_line("disk", "only 300 MB free on /var", Lang::En),
            "disk: only 300 MB free on /var"
        );
        assert_eq!(
            check_line(
                "clock",
                "not synchronized · certificates depend on the time",
                Lang::De
            ),
            "Uhr: nicht synchron · Zertifikate hängen von der Uhrzeit ab"
        );
        assert_eq!(
            check_line(
                "outbound",
                "account reachable (23 ms) · relay r.example:443 not reachable (timed out): the daemon needs it",
                Lang::De
            ),
            "Verbindung zu Stonewave: Konto erreichbar (23 ms) · Leitung zu Wave r.example:443 nicht erreichbar (keine Antwort in der Zeit): der Stonewave-Dienst braucht es"
        );
        // an unknown sentence and an unknown id are not guessed at
        assert_eq!(
            check_line("disk", "only 2 GB left", Lang::De),
            "Festplatte: Meldung des Dienstes: only 2 GB left"
        );
        assert_eq!(
            check_line("future", "something", Lang::De),
            "future: Meldung des Dienstes: something"
        );
    }

    #[test]
    fn the_labels_are_plain_german_not_jargon() {
        let de = screen(&inputs(), Lang::De);
        for jargon in ["Relay", "Agent-SSH", "vertraut", "Leitung   "] {
            assert!(!de.contains(jargon), "{jargon}: {de}");
        }
        assert!(de.contains("Leitung zu Wave") && de.contains("Zugang für Agenten (SSH)"));
        let mut none = inputs();
        none.trusted_devices = 0;
        assert!(screen(&none, Lang::De).contains("kein Admin-Gerät eingetragen"));
        none.trusted_devices = 1;
        assert!(screen(&none, Lang::De).contains("1 Admin-Gerät darf Zugänge freigeben"));
    }
}
