//! `stonewave agent status | rotate | disconnect | run`: everything after the connect.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::Ctx;
use super::dirs::Dirs;
use super::engine::{self, Engine, Entry, Unregistered};
use super::key::{self, Acl, Key, ReadError, read_key_file, scrub};
use super::reach::{self, Said};
use super::sessions::Sessions;
use super::state::{self, State};
use super::station;
use super::station_run::{self, StationState};
use super::timefmt;
use super::tui::profile::{self, Profile};
use super::ui::Ui;
use super::wave::{self, WaveError};
use crate::flow::Outcome;
use crate::lang::Lang;
use crate::term::Result;

/// The schema name of `agent status --json`.
pub const SCHEMA: &str = "stonewave.agent-status/1";

/// A key that runs out within this many days is called out.
pub const WARN_DAYS: i64 = 14;

/// Which agent is meant: the one named, or the only one there is.
pub fn pick_agent(
    dirs: &Dirs,
    wanted: Option<&str>,
    by_key: bool,
    lang: Lang,
) -> std::result::Result<String, String> {
    if let Some(w) = wanted {
        return named_agent(dirs, w, lang);
    }
    let names: Vec<String> = if by_key {
        state::list_keys(&dirs.config)
    } else {
        state::list(&dirs.config).into_iter().map(|x| x.0).collect()
    };
    match names.as_slice() {
        [] => Err(lang
            .pick(
                "auf diesem Computer ist kein Agent verbunden; `stonewave agent connect` verbindet einen",
                "no agent is connected on this machine; `stonewave agent connect` connects one",
            )
            .to_owned()),
        [one] => Ok(one.clone()),
        many => Err(lang.pick(
            format!(
                "hier sind mehrere Agenten verbunden ({}); sag mit --agent <Name>, welchen du meinst",
                many.join(", ")
            ),
            format!(
                "several agents are connected here ({}); say which one with --agent <name>",
                many.join(", ")
            ),
        )),
    }
}

/// `--agent` takes the short name (`demo-bot`) or the name Wave shows (`Demo Bot`). The short name of an agent on this computer wins;
/// a shown name counts only when exactly one connected agent has it. A short name nothing is known about is taken as it is (an agent whose
/// key is only in the environment).
fn named_agent(dirs: &Dirs, wanted: &str, lang: Lang) -> std::result::Result<String, String> {
    let short = crate::connect::is_agent_slug(wanted);
    if short && (dirs.key_file(wanted).exists() || dirs.state_file(wanted).exists()) {
        return Ok(wanted.to_owned());
    }
    let connected: Vec<(String, String)> = state::list(&dirs.config)
        .into_iter()
        .filter_map(|(key, path)| Some((key, State::load(&path).ok()?.agent_name)))
        .collect();
    let lower = wanted.trim().to_lowercase();
    let same: Vec<&str> = connected
        .iter()
        .filter(|(_, name)| name.trim().to_lowercase() == lower)
        .map(|(key, _)| key.as_str())
        .collect();
    match same.as_slice() {
        [one] => Ok((*one).to_owned()),
        [] if short => Ok(wanted.to_owned()),
        [] => {
            let known: Vec<String> = connected
                .iter()
                .map(|(key, name)| format!("{} ({key})", scrub(name)))
                .collect();
            let known = known.join(", ");
            Err(lang.pick(
                format!(
                    "`{}` ist weder der Kurzname noch der angezeigte Name eines Agenten, der hier verbunden ist{}",
                    scrub(wanted),
                    if known.is_empty() {
                        String::new()
                    } else {
                        format!(" (verbunden: {known})")
                    }
                ),
                format!(
                    "`{}` is neither the short name nor the shown name of an agent connected here{}",
                    scrub(wanted),
                    if known.is_empty() {
                        String::new()
                    } else {
                        format!(" (connected: {known})")
                    }
                ),
            ))
        }
        many => Err(lang.pick(
            format!(
                "mehrere Agenten heißen `{}` ({}); nimm den Kurznamen",
                scrub(wanted),
                many.join(", ")
            ),
            format!(
                "several agents are called `{}` ({}); use the short name",
                scrub(wanted),
                many.join(", ")
            ),
        )),
    }
}

fn load_state(dirs: &Dirs, agent: &str, lang: Lang) -> std::result::Result<State, String> {
    let path = dirs.state_file(agent);
    if !path.exists() {
        let key_hint = if dirs.key_file(agent).exists() {
            lang.pick(
                format!(
                    " (die Schlüsseldatei {} ist da; lösche sie von Hand und bitte einen Wave-Admin, den Agenten zu stoppen)",
                    dirs.key_file(agent).display()
                ),
                format!(
                    " (the key file {} is there; delete it by hand and ask a Wave admin to stop the agent)",
                    dirs.key_file(agent).display()
                ),
            )
        } else {
            String::new()
        };
        return Err(lang.pick(
            format!(
                "`{agent}` ist hier nicht verbunden: {} gibt es nicht{key_hint}",
                path.display()
            ),
            format!(
                "`{agent}` is not connected here: {} does not exist{key_hint}",
                path.display()
            ),
        ));
    }
    State::load(&path).map_err(|e| {
        lang.pick(
            format!("{e}. Ohne lesbaren Eintrag wird nichts gesendet; verbinde den Agenten mit `stonewave agent connect` neu"),
            format!("{e}. Without a readable record nothing is sent; connect the agent again with `stonewave agent connect`"),
        )
    })
}

// ------------------------------------------------------------------ the one `wave` entry

/// Another connected agent that set up the `wave` entry of this program for another MCP address than `mcp_url`.
pub(super) fn recorded_elsewhere(
    dirs: &Dirs,
    engine: Engine,
    agent: &str,
    mcp_url: &str,
) -> Option<String> {
    let file = (engine == Engine::Codex).then(|| super::dirs::text(&dirs.codex_config()));
    state::list(&dirs.config)
        .into_iter()
        .filter(|(name, _)| name != agent)
        .find_map(|(name, path)| {
            let other = State::load(&path).ok()?;
            let entry = other.mcp_entry?;
            (entry.kind == engine.name()
                && entry.file == file
                && !engine::same_address(&other.mcp_url, mcp_url))
            .then_some(name)
        })
}

/// Another connected agent whose Wave is at this MCP address.
pub(super) fn connected_at(dirs: &Dirs, agent: &str, mcp_url: &str) -> Option<String> {
    state::list(&dirs.config)
        .into_iter()
        .filter(|(name, _)| name != agent)
        .find_map(|(name, path)| {
            let other = State::load(&path).ok()?;
            engine::same_address(&other.mcp_url, mcp_url).then_some(name)
        })
}

/// Where the program's `wave` entry would send the key of an agent whose Wave is at `mcp_url`.
#[derive(Debug, PartialEq, Eq)]
enum Wired {
    Here,
    /// To another address (none: it cannot be read, but another agent here set the entry up for one).
    Elsewhere(Option<String>),
    Missing,
    Unknown,
}

fn wired(dirs: &Dirs, engine: Engine, agent: &str, mcp_url: &str) -> Wired {
    let another = || recorded_elsewhere(dirs, engine, agent, mcp_url).is_some();
    match engine::entry(engine, dirs) {
        Entry::At(url) if engine::same_address(&url, mcp_url) => Wired::Here,
        Entry::At(url) => Wired::Elsewhere(Some(url)),
        Entry::Absent => Wired::Missing,
        Entry::Unreadable | Entry::Unknown if another() => Wired::Elsewhere(None),
        Entry::Unreadable => Wired::Here,
        Entry::Unknown => Wired::Unknown,
    }
}

/// An address out of the engine's file, fit for one line of the screen.
fn shown(url: &str) -> String {
    scrub(
        &url.chars()
            .filter(|c| !c.is_control())
            .take(200)
            .collect::<String>(),
    )
}

/// What to do about an entry that points at `url`, not at the Wave of this agent (which is at `mcp_url`).
fn how_to_rewire(
    dirs: &Dirs,
    engine: Engine,
    agent: &str,
    mcp_url: &str,
    url: Option<&str>,
    lang: Lang,
) -> String {
    let other = url
        .and_then(|u| connected_at(dirs, agent, u))
        .or_else(|| recorded_elsewhere(dirs, engine, agent, mcp_url));
    match other {
        Some(other) => lang.pick(
            format!("`stonewave agent call` und `inbox` gehen mit `--agent {agent}`. Wird die Verbindung {other} nicht mehr gebraucht: `stonewave agent disconnect --agent {other}`, dann `stonewave agent connect` noch einmal."),
            format!("`stonewave agent call` and `inbox` work with `--agent {agent}`. If the connection {other} is no longer needed: `stonewave agent disconnect --agent {other}`, then `stonewave agent connect` again."),
        ),
        None => lang.pick(
            "`stonewave agent connect` richtet den Eintrag neu ein.".to_owned(),
            "`stonewave agent connect` sets the entry up again.".to_owned(),
        ),
    }
}

// ------------------------------------------------------------------ status

fn service_text(st: &State, ctx_exec: &dyn super::exec::Exec, lang: Lang) -> (&'static str, Value) {
    match &st.service {
        None => (
            lang.pick("nicht eingerichtet", "not installed"),
            json!({"installed": false, "active": null, "kind": null}),
        ),
        Some(rec) => {
            let s = station::status(rec, ctx_exec);
            let text = match (s.installed, s.active) {
                (false, _) => lang.pick(
                    "vermerkt, aber die Datei ist weg",
                    "recorded, but its file is gone",
                ),
                (true, Some(true)) if rec.kind == "schtasks" => {
                    lang.pick("startet beim Anmelden", "scheduled at logon")
                }
                (true, Some(true)) => lang.pick("läuft", "running"),
                (true, Some(false)) => {
                    lang.pick("eingerichtet, läuft nicht", "installed, not running")
                }
                (true, None) => lang.pick(
                    "eingerichtet (Zustand unbekannt)",
                    "installed (state unknown)",
                ),
            };
            (
                text,
                json!({"installed": s.installed, "active": s.active, "kind": rec.kind, "name": rec.name}),
            )
        }
    }
}

pub struct Report {
    pub json: Value,
    pub lines: Vec<(String, String)>,
    pub warnings: Vec<String>,
    /// Wave answered and does not take this key (revoked or expired).
    pub refused: bool,
}

/// Collects everything `status` shows. Never fails: what cannot be found is reported as missing or unknown. The lines and `warnings` are in
/// the language of `ctx`; the JSON is the same in both (its warnings are English).
pub fn report(ctx: &Ctx<'_>, st: &State, said: Said<'_>) -> Report {
    let dirs = ctx.dirs;
    let lang = ctx.lang;
    let key_path = dirs.key_file(&st.agent);
    let key = read_key_file(&key_path);
    // (what the screen says, what the JSON says)
    let mut warnings: Vec<(String, String)> = Vec::new();
    let private = key::is_private(&key_path);
    let key_json = json!({
        "path": super::dirs::text(&key_path),
        "exists": !matches!(key, Err(ReadError::Missing)),
        "readable": key.is_ok(),
        "mode": key::mode_text(&key_path),
        "private": private,
    });
    let key_line = match (&key, private) {
        (Err(e), _) => e.text(lang),
        (Ok(_), Some(false)) => {
            warnings.push((
                format!(
                    "Die Schlüsseldatei {} können andere Benutzer lesen; führe `chmod 600` darauf aus",
                    key_path.display()
                ),
                format!(
                    "the key file {} can be read by other users; run `chmod 600` on it",
                    key_path.display()
                ),
            ));
            lang.pick(
                format!("{} · andere können sie lesen!", key_path.display()),
                format!("{} · readable by others!", key_path.display()),
            )
        }
        (Ok(_), _) => lang.pick(
            format!("{} · nur du kannst sie lesen", key_path.display()),
            format!("{} · only you can read it", key_path.display()),
        ),
    };
    let engine = Engine::parse(&st.engine);
    let entry = engine
        .filter(|e| *e != Engine::Other)
        .map_or(Wired::Unknown, |e| wired(dirs, e, &st.agent, &st.mcp_url));
    let (entry_text, entry_line) = match &entry {
        Wired::Here => ("present", lang.pick("da", "present").to_owned()),
        Wired::Elsewhere(url) => {
            let to = url
                .as_deref()
                .map_or_else(String::new, |u| format!(": {}", shown(u)));
            (
                "other_address",
                lang.pick(
                    format!("zeigt nicht auf das Wave dieses Agenten{to}"),
                    format!("not for this agent's Wave{to}"),
                ),
            )
        }
        Wired::Missing => ("missing", lang.pick("fehlt", "missing").to_owned()),
        Wired::Unknown => ("unknown", lang.pick("unbekannt", "unknown").to_owned()),
    };
    let (service_line, mut service_json) = service_text(st, ctx.exec, lang);
    let mut service_line = service_line.to_owned();
    // a service that runs may still read nothing
    let outage = if service_json["active"].as_bool() == Some(true) {
        // the script names its state file after the id in the key
        let id = key
            .as_ref()
            .ok()
            .and_then(|k| k.expose().strip_prefix("wak_")?.get(..36))
            .unwrap_or(&st.agent_id);
        station::inbox_outage(
            &station::watch_state_file(&dirs.home, &st.mcp_url, id),
            st.wake_log.as_deref().map(Path::new),
        )
    } else {
        None
    };
    service_json["inbox_failing"] = json!(outage.is_some());
    service_json["inbox_error"] = json!(outage.clone().flatten());
    if let Some(why) = &outage {
        service_line.push_str(lang.pick(
            " · Eingänge zuletzt nicht lesbar",
            " · the last read of the inbox failed",
        ));
        if let Some(why) = why {
            service_line.push_str(&format!(" ({why})"));
        }
        warnings.push((
            "Der Weck-Dienst konnte die Eingänge zuletzt nicht lesen; solange das so ist, kommt nichts an"
                .to_owned(),
            "the wake service could not read the inbox on its last try; no news arrives until it can"
                .to_owned(),
        ));
    }

    // Wave itself
    let mut remote_json = json!({"reachable": false, "error": null, "status": null});
    let mut refused = false;
    let remote_line: String;
    let mut expires = st.key_expires_at.clone();
    let bound = key
        .as_ref()
        .ok()
        .map(|k| reach::reach(Some(dirs), k.clone(), Some(&st.agent), said));
    match bound {
        Some(Ok(to)) => {
            let http = (ctx.http_for)(&to.wave);
            match wave::status(&*http, &to.wave, &to.key) {
                Ok(r) => {
                    expires = r.key_expires_at.clone();
                    let session = r
                        .last_session
                        .as_deref()
                        .map_or(String::new(), |s| format!(" · {s}"));
                    remote_line = lang.pick(
                        format!(
                            "erreichbar · zuletzt gesehen {}{session}",
                            r.last_seen_at.as_deref().unwrap_or("nie")
                        ),
                        format!(
                            "reachable · last seen {}{session}",
                            r.last_seen_at.as_deref().unwrap_or("never")
                        ),
                    );
                    remote_json = json!({
                        "reachable": true, "error": null,
                        "status": {
                            "agent": {"id": r.agent.id, "key": r.agent.key, "name": r.agent.name},
                            "team": {"key": r.team.key, "name": r.team.name},
                            "company": r.company, "engine": r.engine,
                            "key_expires_at": r.key_expires_at,
                            "last_seen_at": r.last_seen_at, "last_session": r.last_session,
                        }
                    });
                }
                Err(e) => {
                    refused = e.is_unauthorized();
                    remote_line = if refused {
                        warnings.push((
                            "Wave nimmt diesen Schlüssel nicht mehr an (widerrufen oder abgelaufen); `stonewave agent connect` macht einen neuen".to_owned(),
                            "Wave no longer accepts this key (revoked or expired); `stonewave agent connect` makes a new one".to_owned(),
                        ));
                        lang.pick("Wave hat den Schlüssel abgelehnt", "Wave refused the key")
                            .to_owned()
                    } else {
                        lang.pick(
                            format!("nicht erreichbar: {}", e.text(lang)),
                            format!("not reachable: {e}"),
                        )
                    };
                    remote_json =
                        json!({"reachable": false, "error": e.to_string(), "status": null});
                }
            }
        }
        None => {
            remote_line = lang
                .pick(
                    "nicht gefragt (kein lesbarer Schlüssel)",
                    "not asked (no readable key)",
                )
                .to_owned();
        }
        Some(Err(why)) => {
            remote_line = why.text(lang);
            remote_json = json!({"reachable": false, "error": why.text(Lang::En), "status": null});
        }
    }
    let days = timefmt::days_until(&expires, timefmt::now_secs());
    let expires_line = match days {
        Some(d) if d < 0 => {
            warnings.push((
                "Der Schlüssel ist abgelaufen; `stonewave agent connect` holt einen neuen"
                    .to_owned(),
                "the key has expired; run `stonewave agent connect` for a new one".to_owned(),
            ));
            lang.pick(
                format!("{} · abgelaufen", timefmt::date_of(&expires)),
                format!("{} · expired", timefmt::date_of(&expires)),
            )
        }
        Some(d) => {
            if d <= WARN_DAYS {
                warnings.push((
                    format!(
                        "Der Schlüssel läuft in {} ab; führe vorher `stonewave agent connect` noch einmal aus (`rotate` verlängert ihn nicht)",
                        days_de(d)
                    ),
                    format!(
                        "the key runs out in {d} days; run `stonewave agent connect` again before then (`rotate` does not extend it)"
                    ),
                ));
            }
            lang.pick(
                format!("{} · in {}", timefmt::date_of(&expires), days_de(d)),
                format!("{} · in {d} days", timefmt::date_of(&expires)),
            )
        }
        None => timefmt::date_of(&expires),
    };
    if let (Wired::Elsewhere(url), Some(e)) = (&entry, engine) {
        let how = |l| how_to_rewire(dirs, e, &st.agent, &st.mcp_url, url.as_deref(), l);
        warnings.push((
            format!(
                "Der Eintrag `wave` in {} zeigt nicht auf das Wave dieses Agenten ({}); `agent run` startet es mit diesem Schlüssel nicht. {}",
                e.label(),
                st.mcp_url,
                how(Lang::De)
            ),
            format!(
                "the `wave` entry in {} is not for this agent's Wave ({}); `agent run` will not start it with this key. {}",
                e.label(),
                st.mcp_url,
                how(Lang::En)
            ),
        ));
    }
    if entry == Wired::Missing {
        warnings.push((
            format!(
                "Der Eintrag `wave` fehlt in {}; `stonewave agent connect` trägt ihn wieder ein",
                engine.map_or("dem Agenten-Programm", Engine::label)
            ),
            format!(
                "the `wave` entry is missing in {}; `stonewave agent connect` adds it again",
                engine.map_or("the engine", Engine::label)
            ),
        ));
    }
    if st.service.is_some() && service_json["active"].as_bool() == Some(false) {
        warnings.push((
            "Der Weck-Dienst läuft nicht".to_owned(),
            "the wake service is not running".to_owned(),
        ));
    }
    // what the JSON says never depends on the language
    let json_warnings: Vec<&str> = warnings.iter().map(|w| w.1.as_str()).collect();
    let shown_warnings: Vec<String> = warnings
        .iter()
        .map(|w| lang.pick(w.0.clone(), w.1.clone()))
        .collect();
    let json = json!({
        "schema": SCHEMA,
        "stonewave": crate::VERSION,
        "connected": true,
        "agent": {"key": st.agent, "name": st.agent_name, "id": st.agent_id},
        "team": {"key": st.team, "name": st.team_name},
        "company": st.company,
        "engine": st.engine,
        "wave_url": st.wave_url,
        "mcp_url": st.mcp_url,
        "created": st.created,
        "key_expires_at": expires,
        "key_days_left": days,
        "local": {
            "state_file": super::dirs::text(&dirs.state_file(&st.agent)),
            "key_file": key_json,
            "engine_entry": entry_text,
            "service": service_json,
            "wake_log": st.wake_log,
        },
        "remote": remote_json,
        "warnings": json_warnings,
    });
    let label = |de: &str, en: &str| lang.pick(de, en).to_owned();
    let lines = vec![
        (
            "Agent".to_owned(),
            format!("{} ({})", st.agent_name, st.agent),
        ),
        (
            "Team".to_owned(),
            format!("{} · {}", st.team_name, st.company),
        ),
        (label("Programm", "Engine"), st.engine.clone()),
        (label("Schlüsseldatei", "Key file"), key_line),
        (label("Schlüssel bis", "Key ends"), expires_line),
        (label("Wave-Eintrag", "Wave entry"), entry_line),
        (label("Weck-Dienst", "Wake"), service_line),
        ("Wave".to_owned(), remote_line),
    ];
    Report {
        json,
        lines,
        warnings: shown_warnings,
        refused,
    }
}

/// "1 Tag", "5 Tagen" (after "in").
pub(crate) fn days_de(d: i64) -> String {
    if d == 1 {
        "1 Tag".to_owned()
    } else {
        format!("{d} Tagen")
    }
}

pub fn status(
    ctx: &Ctx<'_>,
    ui: &mut dyn Ui,
    agent: Option<&str>,
    said: Said<'_>,
) -> Result<Outcome> {
    let lang = ctx.lang;
    let name = match pick_agent(ctx.dirs, agent, false, lang) {
        Ok(n) => n,
        Err(m) => {
            ui.note(&format!(
                "{}: {m}.",
                lang.pick("Nicht verbunden", "Not connected")
            ));
            ui.flush()?;
            // a report could be made: it says "nothing here"
            return Ok(Outcome::Done);
        }
    };
    let st = match load_state(ctx.dirs, &name, lang) {
        Ok(s) => s,
        Err(m) => {
            ui.fail(&m);
            ui.flush()?;
            return Ok(Outcome::Done);
        }
    };
    let r = report(ctx, &st, said);
    ui.heading(&format!(
        "{} {}",
        lang.pick("Wave-Agent", "Wave agent"),
        st.agent_name
    ));
    for (k, v) in &r.lines {
        ui.kv(k, v);
    }
    for w in &r.warnings {
        ui.warn(w);
    }
    ui.flush()?;
    Ok(Outcome::Done)
}

/// `status --json`: one object on one line. No secrets.
pub fn status_json(ctx: &Ctx<'_>, agent: Option<&str>, said: Said<'_>) -> String {
    let none = |why: String| {
        json!({"schema": SCHEMA, "stonewave": crate::VERSION, "connected": false, "reason": scrub(&why)}).to_string()
    };
    // the JSON never depends on the language: its `reason` is the English sentence
    let name = match pick_agent(ctx.dirs, agent, false, Lang::En) {
        Ok(n) => n,
        Err(m) => return none(m),
    };
    match load_state(ctx.dirs, &name, Lang::En) {
        Ok(st) => report(ctx, &st, said).json.to_string(),
        Err(m) => none(m),
    }
}

// ------------------------------------------------------------------ rotate

pub fn rotate(
    ctx: &Ctx<'_>,
    ui: &mut dyn Ui,
    agent: Option<&str>,
    said: Said<'_>,
) -> Result<Outcome> {
    let lang = ctx.lang;
    let cannot = lang.pick("Rotieren geht nicht", "Cannot rotate");
    let acl = Acl {
        exec: ctx.exec,
        user: &ctx.dirs.win_user,
    };
    let name = match pick_agent(ctx.dirs, agent, false, lang) {
        Ok(n) => n,
        Err(m) => return fail(ui, cannot, &m),
    };
    let mut st = match load_state(ctx.dirs, &name, lang) {
        Ok(s) => s,
        Err(m) => return fail(ui, cannot, &m),
    };
    let key_path = ctx.dirs.key_file(&name);
    let old = match read_key_file(&key_path) {
        Ok(k) => k,
        Err(e) => {
            return fail(
                ui,
                cannot,
                &format!("{} ({})", e.text(lang), key_path.display()),
            );
        }
    };
    let to = match reach::reach(Some(ctx.dirs), old, Some(&name), said) {
        Ok(to) => to,
        Err(why) => return fail(ui, cannot, &why.text(lang)),
    };
    // Wave revokes the old key with this call, so the new one must be writable: look first
    // the folder is 0700 again whatever it was, and the new file will be 0600
    if let Err(e) = key::ensure_private_dir(&ctx.dirs.config, &acl) {
        return fail(ui, cannot, &format!("{}: {e}", ctx.dirs.config.display()));
    }
    if let Err(e) = key::check_writable(&ctx.dirs.config) {
        return fail(
            ui,
            cannot,
            &lang.pick(
                format!(
                    "In {} kann nicht geschrieben werden: {e}",
                    ctx.dirs.config.display()
                ),
                format!("{} is not writable: {e}", ctx.dirs.config.display()),
            ),
        );
    }
    let http = (ctx.http_for)(&to.wave);
    let (new, expires) = match wave::rotate(&*http, &to.wave, &to.key) {
        Ok(x) => x,
        Err(e) => {
            let extra = if e.is_unauthorized() {
                lang.pick(
                    "Der Schlüssel gilt nicht mehr; `stonewave agent connect` macht einen neuen.",
                    "The key is not valid any more; `stonewave agent connect` makes a new one.",
                )
            } else {
                lang.pick("Nichts wurde geändert.", "Nothing was changed.")
            };
            return fail(
                ui,
                lang.pick(
                    "Wave hat den Schlüssel nicht ersetzt",
                    "Wave did not rotate the key",
                ),
                &format!("{}. {extra}", e.text(lang)),
            );
        }
    };
    match key::write_private_file(&key_path, new.expose().as_bytes(), &acl) {
        Ok(None) => {}
        Ok(Some(w)) => ui.warn(&w),
        Err(e) => {
            ui.fail(lang.pick(
                "Wave hat einen neuen Schlüssel gemacht, aber er ließ sich nicht speichern",
                "Wave made a new key, but it could not be saved",
            ));
            ui.note(&format!("{}: {e}", key_path.display()));
            ui.note(lang.pick(
                "Der alte Schlüssel ist schon widerrufen. `stonewave agent connect` holt einen Schlüssel, der geht.",
                "The old key is already revoked. Run `stonewave agent connect` to get a working key.",
            ));
            ui.flush()?;
            return Ok(Outcome::Failed);
        }
    }
    let same_expiry = st.key_expires_at == expires;
    st.key_expires_at = expires.clone();
    if let Err(e) = st.save(&ctx.dirs.state_file(&name)) {
        ui.warn(&lang.pick(
            format!("Die Zustandsdatei ließ sich nicht aktualisieren: {e}"),
            format!("Could not update the state file: {e}"),
        ));
    }
    ui.ok(
        lang.pick("Schlüssel ersetzt", "Key rotated"),
        &lang.pick(
            format!(
                "neuer Schlüssel, {} Ablaufdatum {} · in {}",
                if same_expiry { "gleiches" } else { "neues" },
                timefmt::date_of(&expires),
                key_path.display()
            ),
            format!(
                "new key, {} expiry {} · in {}",
                if same_expiry { "same" } else { "new" },
                timefmt::date_of(&expires),
                key_path.display()
            ),
        ),
    );
    ui.note(lang.pick(
        "Rotieren ersetzt einen Schlüssel, den du für bekannt geworden hältst; es verlängert nichts. Nach dem Ablaufdatum führst du `stonewave agent connect` noch einmal aus.",
        "Rotating replaces a key you fear is exposed; it does not extend the binding. After the expiry date run `stonewave agent connect` again.",
    ));
    let mut all_well = true;
    if let Some(rec) = &st.service {
        match station::restart(rec, ctx.exec, lang) {
            Ok(notes) => {
                for n in &notes {
                    ui.note(n);
                }
                ui.ok(
                    lang.pick("Weck-Dienst", "Wake service"),
                    lang.pick(
                        "mit dem neuen Schlüssel neu gestartet",
                        "restarted with the new key",
                    ),
                );
            }
            Err(e) => {
                all_well = false;
                ui.warn(&lang.pick(
                    format!("Der Weck-Dienst ließ sich nicht neu starten: {e}. Starte ihn von Hand neu; er hat noch den alten Schlüssel."),
                    format!("The wake service could not be restarted: {e}. Restart it by hand; it still has the old key."),
                ));
            }
        }
    }
    ui.note(lang.pick(
        "Sitzungen, die schon laufen, behalten den alten Schlüssel in ihrer Umgebung: starte sie mit `stonewave agent run` neu.",
        "Sessions that are already running keep the old key in their environment: restart them with `stonewave agent run`.",
    ));
    ui.flush()?;
    Ok(if all_well {
        Outcome::Done
    } else {
        Outcome::Failed
    })
}

fn fail(ui: &mut dyn Ui, what: &str, detail: &str) -> Result<Outcome> {
    ui.fail(what);
    ui.note(detail);
    ui.flush()?;
    Ok(Outcome::Failed)
}

// ------------------------------------------------------------------ disconnect

pub struct DisconnectOpts<'a> {
    pub agent: Option<&'a str>,
    /// What was said about Wave's address besides the record.
    pub said: Said<'a>,
    pub yes: bool,
    pub keep_remote: bool,
}

pub fn disconnect(ctx: &Ctx<'_>, ui: &mut dyn Ui, o: &DisconnectOpts<'_>) -> Result<Outcome> {
    let lang = ctx.lang;
    let cannot = lang.pick("Trennen geht nicht", "Cannot disconnect");
    let name = match pick_agent(ctx.dirs, o.agent, false, lang) {
        Ok(n) => n,
        Err(m) => return fail(ui, cannot, &m),
    };
    let st = match load_state(ctx.dirs, &name, lang) {
        Ok(s) => s,
        Err(m) => return fail(ui, cannot, &m),
    };
    // a running station would lose its key and files under its feet. Its lock is held until the end, so none starts meanwhile.
    let files = station_run::paths(ctx.dirs, &name);
    let running = lang.pick(
        "Eine Station dieses Agenten läuft noch. Beende sie zuerst (Strg-C, oder stoppe ihren Dienst) und trenne dann noch einmal. Nichts wurde geändert.",
        "A station of this agent is still running. Stop it first (Ctrl-C, or stop its service), then disconnect again. Nothing was changed.",
    );
    if station_run::station_running(&files.lock) {
        return fail(ui, cannot, running);
    }
    let _lock = if ctx.dirs.state.is_dir() {
        match station_run::Lock::acquire(&files.lock) {
            Ok(l) => Some(l),
            Err(m) => return fail(ui, cannot, &m),
        }
    } else {
        None
    };
    if let Some(pid) = station_run::previous_wake_running(&files.child) {
        return fail(ui, cannot, &format!("{running} (PID {pid})"));
    }
    ui.heading(&lang.pick(
        format!("{} von {} trennen?", st.agent_name, st.company),
        format!("Disconnect {} from {}?", st.agent_name, st.company),
    ));
    ui.note(if o.keep_remote {
        lang.pick(
            "Wave erfährt es NICHT: Der Schlüssel gilt dort weiter, bis jemand ihn widerruft.",
            "Wave is NOT told: the key stays valid there until someone revokes it.",
        )
    } else {
        lang.pick(
            "Zuerst widerruft Wave den Schlüssel, dann werden die Dateien, der Eintrag `wave` und der Weck-Dienst gelöscht, die `agent connect` angelegt hat, und die Dateien der Station dieses Agenten.",
            "Wave revokes the key first, then the files, the `wave` entry and the wake service made by `agent connect` are removed, and the files of this agent's station.",
        )
    });
    if !o.yes {
        if !ui.can_ask() {
            ui.note(lang.pick(
                "Niemand da, den man fragen kann: mit --yes geht es trotzdem.",
                "Nobody to ask: run with --yes to do it.",
            ));
            ui.flush()?;
            return Ok(Outcome::Declined);
        }
        if !ui.ask(lang.pick("Trennen?", "Disconnect?"))? {
            ui.note(lang.pick("Nichts wurde geändert.", "Nothing was changed."));
            ui.flush()?;
            return Ok(Outcome::Declined);
        }
    }

    let key_path = ctx.dirs.key_file(&name);
    // ---- Wave first: with the key gone from this machine nobody could revoke it any more
    if o.keep_remote {
        ui.warn(lang.pick(
            "Der Schlüssel wurde in Wave nicht widerrufen und gilt dort weiter. Widerrufe ihn in der Wave-App, oder führe `disconnect` mit Verbindung noch einmal aus.",
            "The key was not revoked in Wave and still works there. Revoke it in the Wave app, or run `disconnect` again with a connection.",
        ));
    } else {
        let cannot_tell = lang.pick(
            "Wave kann den Schlüssel nicht widerrufen",
            "Cannot tell Wave to revoke the key",
        );
        match read_key_file(&key_path) {
            Err(e) => {
                return fail(
                    ui,
                    cannot_tell,
                    &lang.pick(
                        format!(
                            "{}. Mit --keep-remote räumst du trotzdem hier auf; ein Wave-Admin muss den Agenten dann stoppen.",
                            e.text(lang)
                        ),
                        format!(
                            "{e}. Use --keep-remote to clean up here anyway, and have a Wave admin stop the agent."
                        ),
                    ),
                );
            }
            Ok(k) => {
                let to = match reach::reach(Some(ctx.dirs), k, Some(&name), o.said) {
                    Ok(to) => to,
                    Err(why) => {
                        let hint = lang.pick(
                            "Nichts wurde gelöscht. Mit --keep-remote räumst du nur hier auf.",
                            "Nothing was removed. Use --keep-remote to clean up here only.",
                        );
                        return fail(ui, cannot_tell, &format!("{} {hint}", why.text(lang)));
                    }
                };
                let http = (ctx.http_for)(&to.wave);
                let revoked = lang.pick("Schlüssel in Wave widerrufen", "Key revoked in Wave");
                match wave::revoke(&*http, &to.wave, &to.key) {
                    Ok(n) => ui.ok(
                        revoked,
                        &lang.pick(format!("{n} Schlüssel"), format!("{n} key(s)")),
                    ),
                    Err(e) if e.is_unauthorized() => {
                        ui.ok(
                            revoked,
                            lang.pick("er galt schon nicht mehr", "it was not valid any more"),
                        );
                    }
                    Err(e) => {
                        let hint = match &e {
                            WaveError::Network(_) => lang.pick(
                                "Keine Verbindung: nichts wurde gelöscht. Versuche es mit Verbindung noch einmal, oder räume mit --keep-remote nur hier auf.",
                                "No connection: nothing was removed. Try again with a connection, or use --keep-remote to clean up here only.",
                            ),
                            _ => lang.pick(
                                "Nichts wurde gelöscht. Mit --keep-remote räumst du nur hier auf.",
                                "Nothing was removed. Use --keep-remote to clean up here only.",
                            ),
                        };
                        return fail(
                            ui,
                            lang.pick(
                                "Wave hat den Schlüssel nicht widerrufen",
                                "Wave did not revoke the key",
                            ),
                            &format!("{}. {hint}", e.text(lang)),
                        );
                    }
                }
            }
        }
    }

    // ---- exactly what was recorded
    let mut problems = 0;
    // the entry `wave` is one per program: it stays while another agent on this computer uses it
    let also_uses = st.mcp_entry.as_ref().and_then(|entry| {
        state::list(&ctx.dirs.config)
            .into_iter()
            .filter(|(n, _)| *n != name)
            .find_map(|(n, p)| {
                let other = State::load(&p).ok()?.mcp_entry?;
                (other.kind == entry.kind).then_some(n)
            })
    });
    if let Some(entry) = &st.mcp_entry {
        match Engine::parse(&entry.kind) {
            Some(e) if also_uses.is_some() => {
                let other = also_uses.as_deref().unwrap_or_default();
                ui.ok(
                    lang.pick("Eintrag im Programm", "Engine entry"),
                    &lang.pick(
                        format!(
                            "`wave` bleibt in {}: auch der Agent {other} nutzt ihn",
                            e.label()
                        ),
                        format!("`wave` stays in {}: agent {other} uses it too", e.label()),
                    ),
                );
            }
            // it was made to point somewhere else since: it is not this connection's any more
            Some(e) if matches!(engine::entry(e, ctx.dirs), Entry::At(u) if !engine::same_address(&u, &st.mcp_url)) =>
            {
                ui.ok(
                    lang.pick("Eintrag im Programm", "Engine entry"),
                    &lang.pick(
                        format!(
                            "`wave` in {} zeigt inzwischen auf eine andere Adresse und bleibt",
                            e.label()
                        ),
                        format!(
                            "`wave` in {} points at another address by now and stays",
                            e.label()
                        ),
                    ),
                );
            }
            Some(e) => {
                let program = e.program().and_then(|p| ctx.exec.which(p));
                match engine::unregister(e, ctx.exec, program.as_deref(), ctx.dirs) {
                    Ok(Unregistered::Removed) => ui.ok(
                        lang.pick("Eintrag im Programm", "Engine entry"),
                        &lang.pick(
                            format!("`wave` aus {} entfernt", e.label()),
                            format!("`wave` removed from {}", e.label()),
                        ),
                    ),
                    Ok(Unregistered::NotThere) => ui.ok(
                        lang.pick("Eintrag im Programm", "Engine entry"),
                        &lang.pick(
                            format!("`wave` war schon nicht mehr in {}", e.label()),
                            format!("`wave` was not in {} any more", e.label()),
                        ),
                    ),
                    Err(m) => {
                        problems += 1;
                        ui.fail(&lang.pick(
                            format!("`wave` ließ sich nicht aus {} entfernen", e.label()),
                            format!("Could not remove `wave` from {}", e.label()),
                        ));
                        ui.note(&m);
                    }
                }
            }
            None => ui.warn(&lang.pick(
                format!(
                    "Unbekanntes Programm `{}` in der Zustandsdatei; sein Eintrag blieb unberührt.",
                    scrub(&entry.kind)
                ),
                format!(
                    "Unknown engine `{}` in the state file; its entry was left alone.",
                    scrub(&entry.kind)
                ),
            )),
        }
    }
    if let Some(rec) = &st.service {
        let r = station::uninstall(rec, ctx.exec, lang);
        for n in &r.notes {
            ui.note(n);
        }
        for p in &r.problems {
            problems += 1;
            ui.fail(p);
        }
        if r.problems.is_empty() {
            ui.ok(
                lang.pick("Weck-Dienst", "Wake service"),
                lang.pick("gestoppt und entfernt", "stopped and removed"),
            );
        }
    }
    if let Some(log) = &st.wake_log {
        match key::remove_if_there(Path::new(log)) {
            Ok(_) => ui.ok(
                lang.pick("Weck-Protokoll", "Wake log"),
                lang.pick("entfernt", "removed"),
            ),
            Err(e) => {
                problems += 1;
                ui.fail(&lang.pick(
                    format!("{log} ließ sich nicht entfernen: {e}"),
                    format!("Could not remove {log}: {e}"),
                ));
            }
        }
    }
    match key::remove_if_there(&key_path) {
        Ok(true) => ui.ok(
            lang.pick("Schlüsseldatei", "Key file"),
            lang.pick("entfernt", "removed"),
        ),
        Ok(false) => ui.ok(
            lang.pick("Schlüsseldatei", "Key file"),
            lang.pick("war nicht da", "was not there"),
        ),
        Err(e) => {
            problems += 1;
            ui.fail(&lang.pick(
                format!("{} ließ sich nicht entfernen: {e}", key_path.display()),
                format!("Could not remove {}: {e}", key_path.display()),
            ));
        }
    }
    // the wake script is shared: it goes with the last agent
    if let Some(script) = &st.script {
        let others = state::list(&ctx.dirs.config)
            .into_iter()
            .filter(|(n, _)| *n != name)
            .filter_map(|(_, p)| State::load(&p).ok())
            .any(|s| s.script.is_some());
        if !others {
            let _ = key::remove_if_there(Path::new(script));
        }
    }
    if problems > 0 {
        ui.warn(&lang.pick(
            format!(
                "{} Die Zustandsdatei bleibt, damit `stonewave agent disconnect` noch einmal laufen kann.",
                if problems == 1 {
                    "Eine Sache ließ sich nicht entfernen.".to_owned()
                } else {
                    format!("{problems} Sachen ließen sich nicht entfernen.")
                }
            ),
            format!(
                "{} The state file stays, so `stonewave agent disconnect` can be run again.",
                if problems == 1 {
                    "1 thing could not be removed.".to_owned()
                } else {
                    format!("{problems} things could not be removed.")
                }
            ),
        ));
        ui.flush()?;
        return Ok(Outcome::Failed);
    }
    // what a station kept about this agent. Where it worked is read before those files go.
    let left = StationLeft::find(ctx.dirs, &name, &files);
    let station_files = [
        files.state.clone(),
        files.sessions.clone(),
        files.mcp.clone(),
        files.runs_log.clone(),
        files.paused.clone(),
        files.child.clone(),
        ctx.dirs.state.join(format!("{name}.station.log")),
        Profile::path(ctx.dirs, &name),
    ];
    let mut removed = false;
    for f in &station_files {
        match key::remove_if_there(f) {
            Ok(was_there) => removed |= was_there,
            Err(e) => {
                ui.fail(&lang.pick(
                    format!("{} ließ sich nicht entfernen: {e}", f.display()),
                    format!("Could not remove {}: {e}", f.display()),
                ));
                ui.flush()?;
                return Ok(Outcome::Failed);
            }
        }
    }
    if removed {
        ui.ok(
            lang.pick("Dateien der Station", "Station files"),
            lang.pick("entfernt", "removed"),
        );
    }
    if let Err(e) = key::remove_if_there(&ctx.dirs.state_file(&name)) {
        ui.fail(&lang.pick(
            format!("Die Zustandsdatei ließ sich nicht entfernen: {e}"),
            format!("Could not remove the state file: {e}"),
        ));
        ui.flush()?;
        return Ok(Outcome::Failed);
    }
    ui.blank();
    ui.heading(lang.pick("Getrennt", "Disconnected"));
    for (other, folder) in &left.shared {
        ui.note(&lang.pick(
            format!(
                "Behalten: {} nutzt auch der Agent {other}.",
                folder.display()
            ),
            format!("Kept: {} is also used by agent {other}.", folder.display()),
        ));
    }
    let all_well = offer_to_remove(ui, o.yes, lang, &left.empty)?;
    name_kept(
        ui,
        lang.pick(
            "Bleibt liegen, mit allem, was darin ist (der Arbeitsordner):",
            "Stays, with everything in it (the working folder):",
        ),
        &left.stays,
    );
    name_kept(
        ui,
        lang.pick(
            "Die Sitzungen von Claude Code dazu bleiben liegen (was gesprochen wurde):",
            "Claude Code's session history for it stays (what was said):",
        ),
        &left.history,
    );
    ui.flush()?;
    Ok(if all_well {
        Outcome::Done
    } else {
        Outcome::Failed
    })
}

/// Names what `disconnect` does not touch, so the person can remove it themselves.
fn name_kept(ui: &mut dyn Ui, what: &str, folders: &[PathBuf]) {
    if folders.is_empty() {
        return;
    }
    ui.blank();
    ui.note(what);
    for f in folders {
        ui.note(&super::dirs::text(f));
    }
}

/// Offers the empty folders the station made (deepest first). They stay unless the person says yes; with `--yes`, or with nobody to ask, they
/// are only named. `remove_dir` refuses a folder with anything in it, so nothing that was written meanwhile can go with them.
fn offer_to_remove(ui: &mut dyn Ui, yes: bool, lang: Lang, empty: &[PathBuf]) -> Result<bool> {
    if empty.is_empty() {
        return Ok(true);
    }
    name_kept(
        ui,
        lang.pick(
            "Leere Ordner, die die Station angelegt hat:",
            "Empty folders the station made:",
        ),
        empty,
    );
    if yes || !ui.can_ask() || !ui.ask(lang.pick("Diese auch löschen?", "Delete these too?"))? {
        ui.note(lang.pick(
            "Behalten. Du kannst sie selbst löschen.",
            "Kept. You can delete them yourself.",
        ));
        return Ok(true);
    }
    let mut all_well = true;
    for f in empty {
        match std::fs::remove_dir(f) {
            Ok(()) => ui.ok(lang.pick("Gelöscht", "Deleted"), &super::dirs::text(f)),
            Err(e) => {
                all_well = false;
                ui.fail(&lang.pick(
                    format!("{} ließ sich nicht entfernen: {e}", f.display()),
                    format!("Could not remove {}: {e}", f.display()),
                ));
            }
        }
    }
    Ok(all_well)
}

/// What a station of an agent leaves outside this program's own files.
#[derive(Debug, Default)]
struct StationLeft {
    /// Folders the station made that hold nothing but each other, deepest first: all that may be removed.
    empty: Vec<PathBuf>,
    /// Working folders of this agent alone that stay.
    stays: Vec<PathBuf>,
    /// Claude Code's session history of the room folders inside them: only named.
    history: Vec<PathBuf>,
    /// Folders another agent uses too: `(that agent, the folder)`.
    shared: Vec<(String, PathBuf)>,
}

/// The working folders a station of `agent` uses or has used: the ones it noted, the one the menu set up, and the usual one.
fn workdirs_of(dirs: &Dirs, agent: &str, state_file: &Path) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = StationState::load(state_file)
        .workdirs
        .iter()
        .map(PathBuf::from)
        .collect();
    all.extend(Profile::load(dirs, agent).map(|p| PathBuf::from(p.workdir)));
    all.push(dirs.home.join("wave-agents").join(agent));
    all
}

/// The name Claude Code gives the history folder of a working directory: everything that is not a letter or a digit becomes `-`.
fn history_name(cwd: &str) -> String {
    cwd.encode_utf16()
        .map(|u| match char::from_u32(u32::from(u)) {
            Some(c) if c.is_ascii_alphanumeric() => c,
            _ => '-',
        })
        .collect()
}

impl StationLeft {
    fn find(dirs: &Dirs, agent: &str, files: &station_run::Paths) -> StationLeft {
        // the folders of the other agents on this computer: what is theirs too is never offered
        let mut others: Vec<String> = state::list_keys(&dirs.config);
        others.extend(state::list(&dirs.config).into_iter().map(|x| x.0));
        others.extend(profile::list(dirs).into_iter().map(|p| p.agent));
        // an agent whose key comes from the environment may have left nothing but what its station noted
        if let Ok(rd) = std::fs::read_dir(&dirs.state) {
            others.extend(rd.flatten().filter_map(|e| {
                let file = e.file_name().into_string().ok()?;
                let agent = file.strip_suffix(".station.json")?;
                crate::connect::is_agent_slug(agent).then(|| agent.to_owned())
            }));
        }
        others.sort();
        others.dedup();
        others.retain(|o| o != agent);
        let theirs: Vec<(String, PathBuf)> = others
            .iter()
            .flat_map(|o| {
                workdirs_of(dirs, o, &station_run::paths(dirs, o).state)
                    .into_iter()
                    .map(move |w| (o.clone(), w))
            })
            .collect();

        let mut left = StationLeft::default();
        let rooms = Sessions::load(&files.sessions).rooms;
        let made: Vec<PathBuf> = StationState::load(&files.state)
            .made
            .iter()
            .map(PathBuf::from)
            .collect();
        let mut seen: Vec<PathBuf> = Vec::new();
        for work in workdirs_of(dirs, agent, &files.state) {
            // only a place a station would work in: never the home folder, a root or a folder with keys or logins
            if seen.contains(&work) || station_run::check_workdir_place(&work, dirs, None).is_err()
            {
                continue;
            }
            seen.push(work.clone());
            // a link is never taken for a folder of the station
            let exists = real_folder(&work);
            let here = station_run::real(&work);
            let overlaps = |w: &Path| {
                let w = station_run::real(w);
                station_run::starts_with_place(&w, &here)
                    || station_run::starts_with_place(&here, &w)
            };
            if let Some((other, _)) = theirs.iter().find(|(_, w)| overlaps(w)) {
                if exists {
                    left.shared.push((other.clone(), work));
                }
                continue;
            }
            // the rooms the station has used here
            let around = work.join("rooms");
            let mut ids: BTreeSet<String> = rooms.keys().cloned().collect();
            ids.extend(
                made.iter()
                    .filter(|m| m.parent() == Some(around.as_path()))
                    .filter_map(|m| m.file_name()?.to_str().map(str::to_owned)),
            );
            ids.retain(|id| profile::plain_id(id));
            for id in &ids {
                let room = around.join(id);
                // Claude Code names the folder after the place as the system says it (links followed)
                let real = std::fs::canonicalize(&room).ok().map(|p| {
                    let t = super::dirs::text(&p);
                    PathBuf::from(t.strip_prefix(r"\\?\").unwrap_or(&t))
                });
                for place in std::iter::once(room).chain(real) {
                    let history = dirs
                        .claude_home
                        .join("projects")
                        .join(history_name(&super::dirs::text(&place)));
                    if history.is_dir() && !left.history.contains(&history) {
                        left.history.push(history);
                    }
                }
            }
            if !exists {
                continue;
            }
            left.empty.extend(empty_made(&work, &made));
            if !left.empty.contains(&work) {
                left.stays.push(work);
            }
        }
        left
    }
}

/// A folder that is really one: not a link, not a junction.
fn real_folder(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir())
}

/// Of the folders the station made in `work` (or `work` itself), those that hold nothing but each other, deepest first. A folder reached
/// through a link does not count.
fn empty_made(work: &Path, made: &[PathBuf]) -> Vec<PathBuf> {
    let plain = |dir: &Path| {
        let Ok(rest) = dir.strip_prefix(work) else {
            return false;
        };
        let mut at = work.to_path_buf();
        real_folder(&at)
            && rest.components().all(|c| {
                at.push(c);
                matches!(c, std::path::Component::Normal(_)) && real_folder(&at)
            })
    };
    let mut candidates: Vec<&PathBuf> = made.iter().filter(|d| plain(d)).collect();
    candidates.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
    let mut empty: Vec<PathBuf> = Vec::new();
    for dir in candidates {
        let nothing_else = std::fs::read_dir(dir)
            .is_ok_and(|mut entries| entries.all(|e| e.is_ok_and(|e| empty.contains(&e.path()))));
        if nothing_else && !empty.contains(dir) {
            empty.push(dir.clone());
        }
    }
    empty
}

// ------------------------------------------------------------------ run

/// What `agent run` needs: the key and the program to start. The key goes into the child's environment and nowhere else.
#[derive(Debug)]
pub struct RunPlan {
    pub program: std::path::PathBuf,
    pub args: Vec<String>,
    pub key: Key,
    pub warning: Option<String>,
}

pub fn plan_run(
    dirs: &Dirs,
    exec: &dyn super::exec::Exec,
    agent: Option<&str>,
    cmd: &[String],
    said: Said<'_>,
    mcp_env: Option<&str>,
    lang: Lang,
) -> std::result::Result<RunPlan, String> {
    let name = pick_agent(dirs, agent, true, lang)?;
    let Some((first, rest)) = cmd.split_first() else {
        return Err(lang
            .pick(
                "kein Befehl angegeben: `stonewave agent run [--agent <Name>] -- <Befehl> [Argumente]`",
                "no command given: `stonewave agent run [--agent <name>] -- <command> [arguments]`",
            )
            .to_owned());
    };
    let key_path = dirs.key_file(&name);
    let key = read_key_file(&key_path)
        .map_err(|e| format!("{} ({})", e.text(lang), key_path.display()))?;
    let program = if first.contains(['/', '\\']) {
        std::path::PathBuf::from(first)
    } else {
        exec.which(first).ok_or_else(|| {
            lang.pick(
                format!("`{}` wurde auf deinem PATH nicht gefunden", scrub(first)),
                format!("`{}` was not found on your PATH", scrub(first)),
            )
        })?
    };
    // the program gets the key only where the address it belongs to is recorded
    let bound = reach::reach(Some(dirs), key, Some(&name), said).map_err(|why| why.text(lang))?;
    // the program inherits WAVE_MCP_URL, and whatever reads it would take the key there
    if let Some(url) = mcp_env.filter(|v| !v.is_empty())
        && !crate::connect::url_goes_to(url, &bound.wave)
    {
        let why = reach::Refused::Differs {
            by: "WAVE_MCP_URL",
            said: url.to_owned(),
            recorded: bound.wave.base().to_owned(),
        };
        return Err(why.text(lang));
    }
    let key = bound.key;
    let st = State::load(&dirs.state_file(&name)).map_err(|e| scrub(&e))?;
    // a command that names no coding agent (a script, a wrapper) may start any of them
    let unnamed = named(cmd).is_empty();
    let engines = if unnamed {
        super::engine::ALL.to_vec()
    } else {
        started(cmd, Some(&st))
    };
    for engine in engines {
        if let Some(why) = misdirected(dirs, engine, &name, &st, lang) {
            return Err(why);
        }
    }
    if unnamed && let Some(other) = set_up_for_another_wave(dirs, &name, &st.mcp_url) {
        return Err(lang.pick(
            format!("nichts gestartet: {other} hat den Eintrag `wave` eines Programms für eine andere Wave-Adresse eingerichtet, der Schlüssel von {name} könnte dorthin gehen. Wird {other} nicht mehr gebraucht: `stonewave agent disconnect --agent {other}`, dann `stonewave agent connect` noch einmal. `agent call` und `inbox` gehen mit `--agent {name}`."),
            format!("nothing was started: {other} set up the `wave` entry of a program for another Wave address, so the key of {name} could go there. If {other} is no longer needed: `stonewave agent disconnect --agent {other}`, then `stonewave agent connect` again. `agent call` and `inbox` work with `--agent {name}`."),
        ));
    }
    let warning = (key::is_private(&key_path) == Some(false)).then(|| {
        lang.pick(
            format!(
                "die Schlüsseldatei {} können andere Benutzer lesen; führe `chmod 600` darauf aus",
                key_path.display()
            ),
            format!(
                "the key file {} can be read by other users; run `chmod 600` on it",
                key_path.display()
            ),
        )
    });
    Ok(RunPlan {
        program,
        args: rest.to_vec(),
        key,
        warning,
    })
}

/// The coding agents the command starts, as far as its words say; one that names none (a script, a wrapper) may start the one the
/// agent was connected for.
fn started(cmd: &[String], st: Option<&State>) -> Vec<Engine> {
    let named = named(cmd);
    if !named.is_empty() {
        return named;
    }
    st.and_then(|s| Engine::parse(&s.engine))
        .filter(|e| *e != Engine::Other)
        .into_iter()
        .collect()
}

/// The coding agents named by the words of a command.
fn named(cmd: &[String]) -> Vec<Engine> {
    cmd.iter()
        .filter_map(|word| {
            let file = word.rsplit(['/', '\\']).next()?.to_ascii_lowercase();
            let stem = match file.rsplit_once('.') {
                Some((stem, "exe" | "cmd" | "bat" | "ps1")) => stem,
                _ => &file,
            };
            super::engine::ALL
                .into_iter()
                .find(|e| e.program() == Some(stem))
        })
        .collect()
}

/// Another connected agent here that set up the `wave` entry of any coding agent for another Wave than the one at `mcp_url`, where
/// that entry is not read to point at `mcp_url` now.
fn set_up_for_another_wave(dirs: &Dirs, agent: &str, mcp_url: &str) -> Option<String> {
    state::list(&dirs.config)
        .into_iter()
        .filter(|(name, _)| name != agent)
        .find_map(|(name, path)| {
            let other = State::load(&path).ok()?;
            let entry = other.mcp_entry?;
            if engine::same_address(&other.mcp_url, mcp_url) {
                return None;
            }
            // an older record says nothing where that very entry can be read and points here
            let here = Engine::parse(&entry.kind).is_some_and(|e| {
                entry.file == (e == Engine::Codex).then(|| super::dirs::text(&dirs.codex_config()))
                    && matches!(engine::entry(e, dirs), Entry::At(url) if engine::same_address(&url, mcp_url))
            });
            (!here).then_some(name)
        })
}

/// Why `run` must not start this program: its `wave` entry would take the key to a Wave that is not the key's.
fn misdirected(dirs: &Dirs, engine: Engine, agent: &str, st: &State, lang: Lang) -> Option<String> {
    let label = engine.label();
    let Wired::Elsewhere(url) = wired(dirs, engine, agent, &st.mcp_url) else {
        return None;
    };
    let mine = &st.mcp_url;
    let how = how_to_rewire(dirs, engine, agent, mine, url.as_deref(), lang);
    Some(match url.as_deref().map(shown) {
        Some(url) => lang.pick(
            format!("nichts gestartet: Der Eintrag `wave` in {label} zeigt auf {url}, der Agent {agent} ist aber mit {mine} verbunden; sein Schlüssel ginge an das falsche Wave. {how}"),
            format!("nothing was started: the `wave` entry in {label} points at {url}, but agent {agent} is connected to {mine}, so its key would go to the wrong Wave. {how}"),
        ),
        None => lang.pick(
            format!("nichts gestartet: Wohin der Eintrag `wave` in {label} zeigt, lässt sich nicht lesen, und ein anderer Agent hat ihn für eine andere Wave-Adresse eingerichtet; der Schlüssel von {agent} könnte an das falsche Wave gehen. {how}"),
            format!("nothing was started: where the `wave` entry in {label} points cannot be read, and another agent set it up for another Wave address, so the key of {agent} could go to the wrong Wave. {how}"),
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::super::exec::fake::Fake;
    use super::super::key::testdir::TempDir;
    use super::super::state::sample;
    use super::*;

    #[test]
    fn pick_agent_rules() {
        let t = TempDir::new("pick");
        let dirs = Dirs::under(t.path());
        std::fs::create_dir_all(&dirs.config).unwrap();
        assert!(
            pick_agent(&dirs, None, false, Lang::En)
                .unwrap_err()
                .contains("no agent")
        );
        sample("agent-a").save(&dirs.state_file("agent-a")).unwrap();
        assert_eq!(pick_agent(&dirs, None, false, Lang::En).unwrap(), "agent-a");
        sample("agent-b").save(&dirs.state_file("agent-b")).unwrap();
        let e = pick_agent(&dirs, None, false, Lang::En).unwrap_err();
        assert!(
            e.contains("agent-a, agent-b") && e.contains("--agent"),
            "{e}"
        );
        assert_eq!(
            pick_agent(&dirs, Some("agent-b"), false, Lang::En).unwrap(),
            "agent-b"
        );
        assert!(pick_agent(&dirs, Some("../x"), false, Lang::En).is_err());
    }

    #[test]
    fn an_agent_is_also_found_by_the_name_wave_shows() {
        let t = TempDir::new("pickname");
        let dirs = Dirs::under(t.path());
        std::fs::create_dir_all(&dirs.config).unwrap();
        let named = |key: &str, name: &str| {
            let mut s = sample(key);
            s.agent_name = name.into();
            s.save(&dirs.state_file(key)).unwrap();
        };
        named("demo-bot", "Demo Bot");
        let pick = |w: &str| pick_agent(&dirs, Some(w), true, Lang::En);
        assert_eq!(pick("Demo Bot").unwrap(), "demo-bot");
        assert_eq!(pick("demo bot").unwrap(), "demo-bot");
        assert_eq!(pick("demo-bot").unwrap(), "demo-bot");
        // an agent this computer knows nothing about (its key is only in the environment)
        assert_eq!(pick("other").unwrap(), "other");
        let e = pick("Nobody Here").unwrap_err();
        assert!(e.contains("Demo Bot (demo-bot)"), "{e}");
        named("demo-two", "Demo Bot");
        let e = pick("Demo Bot").unwrap_err();
        assert!(e.contains("demo-bot, demo-two"), "{e}");
    }

    #[test]
    fn with_one_connected_agent_the_station_needs_no_flag() {
        let t = TempDir::new("pickone");
        let dirs = Dirs::under(t.path());
        std::fs::create_dir_all(&dirs.config).unwrap();
        std::fs::write(dirs.key_file("demo-bot"), "made up").unwrap();
        assert_eq!(pick_agent(&dirs, None, true, Lang::En).unwrap(), "demo-bot");
    }

    #[test]
    fn run_plan_reads_the_key_and_resolves_the_program() {
        let t = TempDir::new("plan");
        let dirs = Dirs::under(t.path());
        std::fs::create_dir_all(&dirs.config).unwrap();
        let fake = Fake::new(&["claude"]);
        let cmd = vec!["claude".to_owned(), "--resume".to_owned()];
        assert!(
            plan_run(&dirs, &fake, None, &cmd, Default::default(), None, Lang::En)
                .unwrap_err()
                .contains("no agent")
        );
        let key = "wak_0a1b2c3d-0000-4000-8000-000000000001_s3cretS3cretS3cret";
        std::fs::write(dirs.key_file("agent-a"), format!("{key}\n")).unwrap();
        // a key file alone does not say where its Wave is: nothing is started with it
        let e = plan_run(&dirs, &fake, None, &cmd, Default::default(), None, Lang::En).unwrap_err();
        assert!(e.contains("no connection record"), "{e}");
        sample("agent-a").save(&dirs.state_file("agent-a")).unwrap();
        let plan = plan_run(&dirs, &fake, None, &cmd, Default::default(), None, Lang::En).unwrap();
        assert_eq!(plan.key.expose(), key);
        assert_eq!(plan.args, vec!["--resume"]);
        assert_eq!(plan.program, std::path::PathBuf::from("/fake/bin/claude"));
        // what was said about Wave's address, or is inherited by the program, may only name the recorded one
        let recorded = sample("agent-a").wave_url;
        let own = format!("{recorded}/mcp");
        let ask = |said: Said<'_>, mcp: Option<&str>| {
            plan_run(&dirs, &fake, None, &cmd, said, mcp, Lang::En)
        };
        let env = |env| Said { flag: None, env };
        assert!(ask(env(Some(recorded.as_str())), Some(own.as_str())).is_ok());
        for (said, mcp, by) in [
            (
                env(Some("https://elsewhere.test")),
                None,
                "STONEWAVE_WAVE_URL",
            ),
            (
                env(None),
                Some("https://elsewhere.test/mcp"),
                "WAVE_MCP_URL",
            ),
            (env(None), Some("nonsense"), "WAVE_MCP_URL"),
        ] {
            let e = ask(said, mcp).unwrap_err();
            assert!(e.starts_with("nothing was sent") && e.contains(by), "{e}");
        }
        // a second agent set up a program's `wave` entry: a command that names no coding agent may start that program
        let second = |wave: &str| {
            let mut st = sample("agent-b");
            st.wave_url = wave.to_owned();
            st.mcp_url = format!("{wave}/mcp");
            st.mcp_entry = Some(super::super::state::EntryRec {
                kind: "codex".to_owned(),
                name: "wave".to_owned(),
                file: Some(super::super::dirs::text(&dirs.codex_config())),
            });
            st.save(&dirs.state_file("agent-b")).unwrap();
        };
        let start = |first: &str| {
            let fake = Fake::new(&[first]);
            let cmd = vec![first.to_owned()];
            let said = Default::default();
            plan_run(&dirs, &fake, Some("agent-a"), &cmd, said, None, Lang::En)
        };
        second("https://elsewhere.test");
        for first in ["/opt/start.sh", "start-agent"] {
            let e = start(first).unwrap_err();
            assert!(e.starts_with("nothing was started: agent-b"), "{e}");
        }
        // one that names its coding agent is judged by where that agent's entry points
        assert!(start("claude").is_ok());
        second(&recorded);
        assert!(start("/opt/start.sh").is_ok());
        // what a program's entry says counts too, whether or not there is a record of it
        std::fs::create_dir_all(&dirs.codex_home).unwrap();
        let points_at = |url: &str| {
            let text = format!("[mcp_servers.wave]\nurl = \"{url}\"\n");
            std::fs::write(dirs.codex_config(), text).unwrap();
        };
        points_at("https://elsewhere.test/mcp");
        let e = start("/opt/start.sh").unwrap_err();
        assert!(
            e.starts_with("nothing was started: the `wave` entry"),
            "{e}"
        );
        assert!(start("claude").is_ok());
        // and an older record says nothing where that entry now points here
        second("https://elsewhere.test");
        points_at(&sample("agent-a").mcp_url);
        assert!(start("/opt/start.sh").is_ok());
        assert!(
            plan_run(&dirs, &fake, None, &[], Default::default(), None, Lang::En)
                .unwrap_err()
                .contains("no command")
        );
        assert!(
            plan_run(
                &dirs,
                &fake,
                None,
                &["nope".to_owned()],
                Default::default(),
                None,
                Lang::En
            )
            .unwrap_err()
            .contains("not found")
        );
        let e = plan_run(
            &dirs,
            &fake,
            Some("agent-zzz"),
            &cmd,
            Default::default(),
            None,
            Lang::En,
        )
        .unwrap_err();
        assert!(e.contains("key file is missing"), "{e}");
        assert!(!format!("{:?}", plan.key).contains("s3cret"));
    }
}
