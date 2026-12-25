//! `stonewave agent status | rotate | disconnect | run`: everything after the connect.

use std::path::Path;

use serde_json::{Value, json};

use super::Ctx;
use super::dirs::Dirs;
use super::engine::{self, Engine, Unregistered};
use super::key::{self, Acl, Key, ReadError, read_key_file, scrub};
use super::reach::{self, Said};
use super::state::{self, State};
use super::station;
use super::timefmt;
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
        if !crate::connect::is_agent_slug(w) {
            return Err(lang.pick(
                format!(
                    "`{}` ist kein Agentenname (Kleinbuchstaben, Ziffern und Bindestriche)",
                    scrub(w)
                ),
                format!(
                    "`{}` is not an agent name (lower case letters, digits and dashes)",
                    scrub(w)
                ),
            ));
        }
        return Ok(w.to_owned());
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
    let entry = engine.and_then(|e| engine::entry_present(e, dirs));
    let entry_text = match entry {
        Some(true) => "present",
        Some(false) => "missing",
        None => "unknown",
    };
    let entry_line = match entry {
        Some(true) => lang.pick("da", "present"),
        Some(false) => lang.pick("fehlt", "missing"),
        None => lang.pick("unbekannt", "unknown"),
    };
    let (service_line, service_json) = service_text(st, ctx.exec, lang);

    // Wave itself
    let mut remote_json = json!({"reachable": false, "error": null, "status": null});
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
                    remote_line = if e.is_unauthorized() {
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
    if entry == Some(false) {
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
        (label("Wave-Eintrag", "Wave entry"), entry_line.to_owned()),
        (label("Weck-Dienst", "Wake"), service_line.to_owned()),
        ("Wave".to_owned(), remote_line),
    ];
    Report {
        json,
        lines,
        warnings: shown_warnings,
    }
}

/// "1 Tag", "5 Tagen" (after "in").
pub(super) fn days_de(d: i64) -> String {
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
            "Zuerst widerruft Wave den Schlüssel, dann werden die Dateien, der Eintrag `wave` und der Weck-Dienst gelöscht, die `agent connect` angelegt hat.",
            "Wave revokes the key first, then the files, the `wave` entry and the wake service made by `agent connect` are removed.",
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
    if let Some(entry) = &st.mcp_entry {
        match Engine::parse(&entry.kind) {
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
    ui.flush()?;
    Ok(Outcome::Done)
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

/// Another connected agent here that set up a program's `wave` entry for another Wave than the one at `mcp_url`. A program has one
/// such entry, and where it points is not read here: then `run` starts nothing. A command that names a coding agent is checked
/// against that agent's entry, any other (a script may start one) against all.
fn entry_for_another_wave(
    dirs: &Dirs,
    agent: &str,
    mcp_url: &str,
    cmd: &[String],
) -> Option<String> {
    let named: Vec<&str> = cmd
        .iter()
        .filter_map(|word| {
            let file = word.rsplit(['/', '\\']).next()?.to_ascii_lowercase();
            let stem = file.split('.').next()?;
            engine::ALL
                .into_iter()
                .find(|e| e.program() == Some(stem))
                .map(Engine::name)
        })
        .collect();
    state::list(&dirs.config)
        .into_iter()
        .filter(|(name, _)| name != agent)
        .find_map(|(name, path)| {
            let other = State::load(&path).ok()?;
            let kind = other.mcp_entry?.kind;
            let used = named.is_empty() || named.contains(&kind.as_str());
            (used && !crate::connect::same_url(&other.mcp_url, mcp_url)).then_some(name)
        })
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
    if let Some(other) = entry_for_another_wave(dirs, &name, &bound.mcp_url, cmd) {
        return Err(lang.pick(
            format!("nichts gestartet: {other} hat den Eintrag `wave` eines Programms für eine andere Wave-Adresse eingerichtet, der Schlüssel von {name} könnte dorthin gehen. Wird {other} nicht mehr gebraucht: `stonewave agent disconnect --agent {other}`, dann `stonewave agent connect` noch einmal. `agent call` und `inbox` gehen mit `--agent {name}`."),
            format!("nothing was started: {other} set up the `wave` entry of a program for another Wave address, so the key of {name} could go there. If {other} is no longer needed: `stonewave agent disconnect --agent {other}`, then `stonewave agent connect` again. `agent call` and `inbox` work with `--agent {name}`."),
        ));
    }
    let key = bound.key;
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
        // another agent set up a program's `wave` entry: it matters where its Wave is another one and the command may use it
        let other = |wave: &str, kind: &str| {
            let mut st = sample("agent-b");
            st.wave_url = wave.to_owned();
            st.mcp_url = format!("{wave}/mcp");
            st.mcp_entry = Some(super::super::state::EntryRec {
                kind: kind.to_owned(),
                name: "wave".to_owned(),
                file: None,
            });
            st.save(&dirs.state_file("agent-b")).unwrap();
        };
        let run = |first: &str| {
            let cmd = vec![first.to_owned()];
            plan_run(
                &dirs,
                &fake,
                Some("agent-a"),
                &cmd,
                env(None),
                None,
                Lang::En,
            )
        };
        other("https://elsewhere.test", "claude-code");
        for first in ["claude", "/opt/bin/claude", "/opt/start.sh"] {
            let e = run(first).unwrap_err();
            assert!(e.starts_with("nothing was started: agent-b"), "{e}");
        }
        other("https://elsewhere.test", "codex");
        assert!(run("claude").is_ok());
        other(&recorded, "claude-code");
        assert!(run("claude").is_ok() && run("/opt/start.sh").is_ok());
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
