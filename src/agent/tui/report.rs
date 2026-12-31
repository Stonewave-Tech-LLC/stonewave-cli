//! Results of the server area as a page in the style of the demo screens: one mark per check (✓ ● ○ ◆, ✗ for a failure), the label on the
//! left, what it found on the right.
//!
//! The menu starts `stonewave doctor --json`, `doctor --health --json` and `status --json` as separate processes and reads the one JSON
//! object each prints (`docs/json.md`); nothing is checked here a second time. A check that is not understood is shown as it is, never
//! guessed.

use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    /// ✓
    Ok,
    /// ● just so you know
    Info,
    /// ◆
    Warn,
    /// ✗
    Bad,
    /// ○ not checked
    Open,
    /// no mark: what helps with the row above
    Help,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub mark: Mark,
    pub label: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub title: String,
    pub rows: Vec<Row>,
    /// One plain sentence under the rows (the verdict).
    pub verdict: String,
    pub scroll: usize,
}

impl Report {
    pub fn count(&self, m: Mark) -> usize {
        self.rows.iter().filter(|r| r.mark == m).count()
    }
}

/// The JSON object in what a command printed (stdout and stderr are mixed): the first line that starts with `{`.
fn object(lines: &[String]) -> Option<Value> {
    lines
        .iter()
        .map(|l| l.trim())
        .filter(|l| l.starts_with('{'))
        .find_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(Value::is_object)
}

fn text(v: &Value) -> String {
    crate::agent::key::scrub(v.as_str().unwrap_or(""))
        .chars()
        .filter(|c| !c.is_control())
        .take(160)
        .collect()
}

/// German label of a check of `doctor` (the JSON has only the id).
fn doctor_label(id: &str) -> &str {
    match id {
        "os" => "System",
        "arch" => "Prozessor",
        "root" => "Root-Rechte",
        "systemd" => "systemd",
        "openssh" => "OpenSSH",
        "clock" => "Uhrzeit",
        "outbound" => "Verbindung nach außen",
        "disk" => "Speicherplatz",
        "firewall" => "Firewall",
        "existing" => "Stonewave",
        "reboot_required" => "Neustart",
        "account" => "Konto",
        "wave" => "Wave",
        "agent_claude_code" => "Claude Code",
        "agent_codex" => "Codex",
        "agent_grok" => "Grok Build",
        "wave_agents" => "Wave-Agenten",
        "cli_version" => "Version",
        "cli_path" => "PATH",
        // the checks of a Windows PC that Linux does not have (`pc_doctor.rs`)
        "curl" => "curl",
        "connected" => "Verbunden",
        "task" => "Hintergrundaufgabe",
        other => other,
    }
}

/// One check of `doctor --json` in German: its row and, for a yellow or red one, the row that says what helps.
fn doctor_rows(c: &Value, pc: bool) -> Vec<Row> {
    let id = c["id"].as_str().unwrap_or("?");
    let code = c["code"].as_str().unwrap_or("");
    let mark = match c["level"].as_str() {
        Some("ok") => Mark::Ok,
        Some("warn") => Mark::Warn,
        Some("fail") => Mark::Bad,
        _ if c["unknown"].as_bool() == Some(true) => Mark::Open,
        _ => Mark::Info,
    };
    let label = match id.strip_prefix("wave_agent:") {
        Some(name) => format!("Agent {}", text(&Value::from(name))),
        None => doctor_label(id).to_owned(),
    };
    // the JSON says the English sentence in both languages; the menu is German: from `code` and `facts`, else from the tables
    let german = crate::checkup::detail_for(code, &c["facts"])
        .map(|t| t.de)
        .or_else(|| {
            let en = c["detail"].as_str()?;
            if pc {
                crate::pc_doctor::detail_de(id, en)
            } else {
                crate::doctor::detail_de(id, en)
            }
        });
    let detail = german.map_or_else(|| text(&c["detail"]), |de| text(&Value::from(de)));
    let advice = matches!(mark, Mark::Warn | Mark::Bad)
        .then(|| crate::checkup::advice_for(code, &c["facts"]))
        .flatten();
    let Some(a) = advice else {
        return vec![Row {
            mark,
            label,
            detail,
        }];
    };
    vec![
        Row {
            mark,
            label,
            detail: a.problem.de,
        },
        Row {
            mark: Mark::Help,
            label: String::new(),
            detail: format!("→ {}", a.help.de),
        },
    ]
}

/// `stonewave doctor --json`.
pub fn doctor(lines: &[String]) -> Option<Report> {
    let v = object(lines)?;
    let checks = v["checks"].as_array()?;
    // a Windows PC (`"os": "windows"`): its own checks, said in German by the table of `pc_doctor`
    let pc = v["os"].as_str() == Some("windows");
    let mut rows: Vec<Row> = Vec::new();
    for c in checks {
        rows.extend(doctor_rows(c, pc));
    }
    if pc {
        let verdict = if v["passed"].as_bool() == Some(true) {
            if rows.iter().any(|r| r.mark == Mark::Warn) {
                "Dieser PC lässt sich mit Wave verbinden. Ein paar Dinge sind einen Blick wert."
            } else {
                "Dieser PC lässt sich mit Wave verbinden."
            }
        } else {
            "Dieser PC lässt sich so noch nicht verbinden: Behebe die Punkte mit ✗."
        };
        return Some(Report {
            title: "Prüfen: Lässt sich dieser PC verbinden?".into(),
            rows,
            verdict: verdict.into(),
            scroll: 0,
        });
    }
    let verdict = if v["passed"].as_bool() == Some(true) {
        if rows.iter().any(|r| r.mark == Mark::Warn) {
            "Dieser Server lässt sich einrichten. Ein paar Dinge sind einen Blick wert."
        } else {
            "Dieser Server lässt sich einrichten."
        }
    } else {
        "Dieser Server lässt sich so noch nicht einrichten: Behebe die Punkte mit ✗."
    };
    Some(Report {
        title: "Prüfen: Lässt sich dieser Server verbinden?".into(),
        rows,
        verdict: verdict.into(),
        scroll: 0,
    })
}

/// `stonewave doctor --health --json` (schema `stonewave.health/1`).
pub fn health(lines: &[String]) -> Option<Report> {
    let v = object(lines)?;
    if v["schema"].as_str() != Some("stonewave.health/1") {
        return None;
    }
    let checks = v["checks"].as_array()?;
    let rows: Vec<Row> = checks
        .iter()
        .map(|c| {
            let findings = c["findings"].as_array().map_or(&[][..], Vec::as_slice);
            let gaps = c["not_collected"].as_array().map_or(&[][..], Vec::as_slice);
            let worst = findings
                .iter()
                .filter_map(|f| f["severity"].as_str())
                .max_by_key(|s| match *s {
                    "critical" => 4,
                    "high" => 3,
                    "medium" => 2,
                    "low" => 1,
                    _ => 0,
                })
                .unwrap_or("");
            let not_checked = c["collection"].as_str() == Some("not_collected");
            let mark = match worst {
                "critical" | "high" => Mark::Bad,
                "medium" | "low" => Mark::Warn,
                "info" => Mark::Info,
                _ if not_checked => Mark::Open,
                _ if !gaps.is_empty() => Mark::Open,
                _ => Mark::Ok,
            };
            let detail = if let Some(f) = findings.first() {
                let more = findings.len() - 1;
                let first = text(&f["title"]);
                if more > 0 {
                    format!("{first} (+{more})")
                } else {
                    first
                }
            } else if let Some(g) = gaps.first() {
                let needs = g["needs"].as_str().filter(|n| !n.is_empty());
                match needs {
                    Some(n) => format!("nicht geprüft: {}", text(&Value::from(n))),
                    None => format!("nicht geprüft: {}", text(&g["reason"])),
                }
            } else {
                "in Ordnung".to_owned()
            };
            Row {
                mark,
                label: text(&c["title"]),
                detail,
            }
        })
        .collect();
    let root = v["root"].as_bool() == Some(true);
    let mut verdict = match (
        rows.iter().filter(|r| r.mark == Mark::Bad).count(),
        rows.iter().filter(|r| r.mark == Mark::Warn).count(),
    ) {
        (0, 0) => "Nichts Auffälliges gefunden.".to_owned(),
        (b, w) => format!(
            "{b} wichtige Befunde, {w} Hinweise. Der Befehl `stonewave server health` zeigt alles genauer."
        ),
    };
    if !root {
        verdict.push_str(" Ohne root sind nicht alle Prüfungen möglich (○).");
    }
    Some(Report {
        title: "Gesundheit dieses Servers".into(),
        rows,
        verdict,
        scroll: 0,
    })
}

/// The German words for what `server services --json` could not read (the JSON carries the English words).
fn gap_needs_de(needs: &str) -> String {
    match needs {
        "root" => "braucht root".to_owned(),
        n if n.contains("docker group") => "braucht root oder die Gruppe docker".to_owned(),
        n if n.starts_with("nothing") => "absichtlich nicht gelesen".to_owned(),
        "systemd" => "braucht systemd".to_owned(),
        n if n.contains("ss command") => "braucht den Befehl ss (iproute2)".to_owned(),
        n if n.contains("docker command") => "braucht den Befehl docker im PATH".to_owned(),
        n if n.contains("--format") => {
            "braucht ein Docker, das --format mit Tabulatoren versteht".to_owned()
        }
        n if n.contains("a look at") => {
            "ein Blick in die Rohausgabe des Befehls (`stonewave server services`)".to_owned()
        }
        n if n.contains("Docker daemon") => {
            "braucht einen laufenden Docker-Dienst, den dieser Benutzer erreicht".to_owned()
        }
        // an unknown English text is never shown in the German menu
        _ => "mehr dazu im Befehl `stonewave server services`".to_owned(),
    }
}

fn gap_what_de(what: &str) -> &str {
    match what {
        "docker" => "Docker",
        "ports of services" => "Ports der Dienste",
        "ports of containers" => "Ports der Container",
        "listening ports" => "lauschende Ports",
        "systemd units" => "systemd-Dienste",
        "installed but stopped services" => "gestoppte Dienste",
        "containers" => "Container",
        "units" => "systemd-Dienste",
        "services" => "Dienste",
        "units of services" => "Einheiten der Dienste",
        other => other,
    }
}

/// `stonewave server services --json` (schema `stonewave.services/1`): what runs on this server. Read only; what could not be read is
/// shown as `○`, never as "nothing there".
pub fn services(lines: &[String]) -> Option<Report> {
    let v = object(lines)?;
    if v["schema"].as_str() != Some("stonewave.services/1") {
        return None;
    }
    let items = v["items"].as_array()?;
    let gaps = v["not_collected"].as_array().map_or(&[][..], Vec::as_slice);
    let mut rows: Vec<Row> = items
        .iter()
        .map(|i| {
            let (mark, state) = match i["state"].as_str() {
                Some("running") => (Mark::Ok, "läuft"),
                Some("failed") => (Mark::Bad, "fehlerhaft"),
                _ => (Mark::Info, "gestoppt"),
            };
            let mut detail = vec![state.to_owned()];
            if let Some(version) = i["version"].as_str() {
                detail.push(text(&Value::from(version)));
            }
            let ports: Vec<String> = i["ports"]
                .as_array()
                .map_or(&[][..], Vec::as_slice)
                .iter()
                .map(|p| {
                    let out = if p["scope"].as_str() == Some("public") {
                        " (außen)"
                    } else {
                        ""
                    };
                    format!("{}{out}", p["port"].as_u64().unwrap_or(0))
                })
                .collect();
            if !ports.is_empty() {
                detail.push(format!("Ports {}", ports.join(", ")));
            }
            Row {
                mark,
                label: text(&i["name"]),
                detail: detail.join(" · "),
            }
        })
        .collect();
    for g in gaps {
        rows.push(Row {
            mark: Mark::Open,
            label: gap_what_de(g["what"].as_str().unwrap_or("?")).to_owned(),
            detail: format!(
                "nicht gelesen: {}",
                gap_needs_de(g["needs"].as_str().unwrap_or(""))
            ),
        });
    }
    let verdict = match (items.len(), gaps.len()) {
        (0, 0) => "Keiner der bekannten Dienste wurde gefunden.".to_owned(),
        (0, _) => {
            "Nichts erkannt, aber nicht alles war lesbar (○): Das heißt nicht, dass nichts läuft."
                .to_owned()
        }
        (n, 0) => format!("{n} Dienste erkannt."),
        (n, _) => format!("{n} Dienste erkannt. Was nicht lesbar war (○), steht dabei."),
    };
    Some(Report {
        title: "Dienste auf diesem Server".into(),
        rows,
        verdict,
        scroll: 0,
    })
}

/// How long ago, in plain German.
fn days_ago(days: u64) -> String {
    match days {
        0 => "heute".to_owned(),
        1 => "gestern".to_owned(),
        d => format!("vor {d} Tagen"),
    }
}

/// `stonewave server updates --json` (schema `stonewave.updates/1`). The page shows what waits and what an administrator would type; the
/// menu installs nothing.
pub fn updates(lines: &[String]) -> Option<Report> {
    let v = object(lines)?;
    if v["schema"].as_str() != Some("stonewave.updates/1") {
        return None;
    }
    let row = |mark, label: &str, detail: String| Row {
        mark,
        label: label.into(),
        detail,
    };
    if v["os"].as_str() == Some("windows") {
        return Some(pc_updates(&v));
    }
    let u = &v["updates"]["data"];
    let mut rows = Vec::new();
    match (u["security"].as_u64(), u["total"].as_u64()) {
        (Some(sec), Some(total)) => {
            rows.push(if sec == 0 {
                row(Mark::Ok, "Sicherheits-Updates", "keine offen".into())
            } else {
                let names: Vec<String> = u["security_packages"]
                    .as_array()
                    .map(|a| a.iter().take(3).map(text).collect())
                    .unwrap_or_default();
                let more = if sec > 3 { " …" } else { "" };
                row(
                    Mark::Bad,
                    "Sicherheits-Updates",
                    format!("{sec} offen: {}{more}", names.join(", ")),
                )
            });
            rows.push(if total > sec {
                row(Mark::Info, "Weitere Updates", format!("{}", total - sec))
            } else {
                row(Mark::Ok, "Weitere Updates", "keine".into())
            });
        }
        _ => rows.push(row(Mark::Open, "Updates", "nicht geprüft".into())),
    }
    rows.push(match u["lists_age_days"].as_u64() {
        Some(d) if d > 7 => row(
            Mark::Warn,
            "Paketlisten",
            format!("zuletzt {} (zu alt)", days_ago(d)),
        ),
        Some(d) => row(Mark::Ok, "Paketlisten", format!("zuletzt {}", days_ago(d))),
        None => row(Mark::Open, "Paketlisten", "Alter nicht geprüft".into()),
    });
    let r = &v["reboot"]["data"];
    rows.push(match r["required"].as_bool() {
        Some(true) => {
            let pk: Vec<String> = r["packages"]
                .as_array()
                .map(|a| a.iter().take(3).map(text).collect())
                .unwrap_or_default();
            let what = if pk.is_empty() {
                String::new()
            } else {
                format!(" ({})", pk.join(", "))
            };
            row(Mark::Warn, "Neustart", format!("nötig{what}"))
        }
        Some(false) => row(Mark::Ok, "Neustart", "nicht nötig".into()),
        None => row(Mark::Open, "Neustart", "nicht geprüft".into()),
    });
    let cmds = v["commands"].as_array().map_or(&[][..], Vec::as_slice);
    for c in cmds {
        rows.push(row(
            Mark::Info,
            "Befehl für den Admin",
            format!("{}  ({})", text(&c["command"]), text(&c["why_de"])),
        ));
    }
    let verdict = if cmds.is_empty() {
        "Nichts zu tun. Das Menü spielt nie Updates ein.".to_owned()
    } else {
        "Das Menü spielt nichts ein. Die Befehle oben führt ein Administrator aus.".to_owned()
    };
    Some(Report {
        title: "Updates dieses Servers".into(),
        rows,
        verdict,
        scroll: 0,
    })
}

/// `server updates --json` of a Windows PC: whether a restart is needed. The pending updates are not read (Windows Update looks after
/// them), and the page says so instead of showing "not checked" rows of a Linux server.
fn pc_updates(v: &Value) -> Report {
    let row = |mark, label: &str, detail: &str| Row {
        mark,
        label: label.into(),
        detail: detail.into(),
    };
    let rows = vec![
        row(
            Mark::Open,
            "Windows-Updates",
            "nicht gelesen: Windows Update kümmert sich darum",
        ),
        match v["reboot"]["data"]["required"].as_bool() {
            Some(true) => row(Mark::Warn, "Neustart nötig", "ja"),
            Some(false) => row(Mark::Ok, "Neustart nötig", "nein"),
            None => row(Mark::Open, "Neustart nötig", "nicht geprüft"),
        },
    ];
    let verdict = match v["reboot"]["data"]["required"].as_bool() {
        Some(true) => {
            "Starte Windows neu, wenn es dir passt, und speichere vorher deine Arbeit. Updates findest du in den Einstellungen unter Windows Update. Das Menü spielt nichts ein."
        }
        _ => {
            "Updates findest du in den Einstellungen unter Windows Update. Das Menü spielt nichts ein."
        }
    };
    Report {
        title: "Updates dieses PCs".into(),
        rows,
        verdict: verdict.into(),
        scroll: 0,
    }
}

/// `server logs --json` of a Windows PC: the lines of the files of the PC (newest first within each file), or one sentence when there is
/// no file yet. The journal source is "not collected" there and is not shown.
fn pc_logs(v: &Value, errors: bool, since: &str, title: String) -> Report {
    let files: Vec<&Value> = v["sources"]
        .as_array()
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .filter(|s| s["kind"].as_str() == Some("file"))
        .collect();
    let mut rows = Vec::new();
    let mut waiting = 0;
    for src in &files {
        let id = text(&src["id"]);
        if src["readable"].as_bool() != Some(true) {
            rows.push(Row {
                mark: Mark::Open,
                label: id,
                detail: "nicht lesbar".into(),
            });
            continue;
        }
        if src["note"].is_string() {
            waiting += 1;
            continue;
        }
        let mark = if errors { Mark::Warn } else { Mark::Info };
        for l in src["lines"]
            .as_array()
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .rev()
            .filter_map(Value::as_str)
        {
            let mut r = pc_log_row(l, mark);
            if r.label.is_empty() {
                r.label = id.clone();
            }
            rows.push(r);
        }
    }
    let verdict = if !files.is_empty() && waiting == files.len() {
        rows.push(Row {
            mark: Mark::Open,
            label: "Logs".into(),
            detail: "noch keine Datei".into(),
        });
        "Auf diesem PC gibt es noch keine Logs. Sie entstehen, sobald der PC verbunden ist und die Hintergrundaufgabe läuft.".to_owned()
    } else if rows.is_empty() {
        rows.push(Row {
            mark: Mark::Ok,
            label: "Logs".into(),
            detail: if errors {
                format!("keine Fehler in den letzten {since}")
            } else {
                format!("keine Einträge in den letzten {since}")
            },
        });
        "Alles ruhig.".to_owned()
    } else {
        format!(
            "{} Zeilen. Im Terminal zeigt `stonewave server logs{}` dasselbe, auch für `stonewaved` oder `audit` einzeln.",
            rows.len(),
            if errors { " --errors" } else { "" }
        )
    };
    Report {
        title,
        rows,
        verdict,
        scroll: 0,
    }
}

/// One line of a file of a PC as a time and the rest: `2026-12-03T10:02:11Z text` of the background task, or a JSON line of the audit log
/// (`{"ts":…,"event":…,"result":…,"detail":…}`) as its event, result and detail.
fn pc_log_row(line: &str, mark: Mark) -> Row {
    let clean: String = crate::agent::key::scrub(line)
        .chars()
        .filter(|c| !c.is_control())
        .take(300)
        .collect();
    if let Ok(v) = serde_json::from_str::<Value>(&clean)
        && v["event"].is_string()
    {
        let detail = text(&v["detail"]);
        return Row {
            mark,
            label: String::new(),
            detail: format!(
                "{} · {}{}",
                text(&v["event"]),
                text(&v["result"]),
                if detail.is_empty() {
                    String::new()
                } else {
                    format!(" · {detail}")
                }
            ),
        };
    }
    match clean.split_once(' ') {
        Some((ts, rest)) if ts.len() >= 19 && ts.as_bytes()[10] == b'T' => Row {
            mark,
            label: ts[11..19].to_owned(),
            detail: rest.to_owned(),
        },
        _ => Row {
            mark,
            label: String::new(),
            detail: clean,
        },
    }
}

/// One journal line (`2026-12-03T10:02:11+0000 host unit[1]: text`) as a time and the rest.
fn log_row(line: &str, mark: Mark) -> Row {
    let clean: String = crate::agent::key::scrub(line)
        .chars()
        .filter(|c| !c.is_control())
        .take(300)
        .collect();
    let mut it = clean.splitn(3, ' ');
    let (a, _host, rest) = (it.next(), it.next(), it.next());
    match (a, rest) {
        (Some(ts), Some(rest)) if ts.len() >= 19 && ts.as_bytes()[10] == b'T' => Row {
            mark,
            label: ts[11..19].to_owned(),
            detail: rest.to_owned(),
        },
        _ => Row {
            mark,
            label: String::new(),
            detail: clean,
        },
    }
}

/// `stonewave server logs --errors --since 1h --json` (schema `stonewave.logs/1`): the newest line first. A journal this user may not
/// read is one sentence, not an error.
pub fn logs(lines: &[String]) -> Option<Report> {
    let v = object(lines)?;
    if v["schema"].as_str() != Some("stonewave.logs/1") {
        return None;
    }
    let src = v["sources"].as_array()?.first()?;
    let errors = v["errors_only"].as_bool() == Some(true);
    let since = text(&v["since"]);
    let title = format!(
        "Logs · {} · neueste zuerst · letzte {since}",
        if errors { "Fehler" } else { "alle Zeilen" }
    );
    if v["os"].as_str() == Some("windows") {
        return Some(pc_logs(&v, errors, &since, title));
    }
    if src["readable"].as_bool() != Some(true) {
        let why = text(&src["reason"]);
        return Some(Report {
            title,
            rows: vec![Row {
                mark: Mark::Open,
                label: "Journal".into(),
                detail: "nicht lesbar".into(),
            }],
            verdict: format!("{why} Mit `sudo stonewave server logs` geht es als root."),
            scroll: 0,
        });
    }
    let mark = if errors { Mark::Warn } else { Mark::Info };
    let mut rows: Vec<Row> = src["lines"]
        .as_array()
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .rev()
        .filter_map(Value::as_str)
        .map(|l| log_row(l, mark))
        .collect();
    let verdict = if rows.is_empty() {
        rows.push(Row {
            mark: Mark::Ok,
            label: "Journal".into(),
            detail: if errors {
                format!("keine Fehler in den letzten {since}")
            } else {
                format!("keine Einträge in den letzten {since}")
            },
        });
        "Alles ruhig.".to_owned()
    } else {
        format!(
            "{} Zeilen. Im Terminal zeigt `stonewave server logs{}` dasselbe, auch für einen einzelnen Dienst.",
            rows.len(),
            if errors { " --errors" } else { "" }
        )
    };
    Some(Report {
        title,
        rows,
        verdict,
        scroll: 0,
    })
}

/// `stonewave status --json`.
pub fn status(lines: &[String]) -> Option<Report> {
    let v = object(lines)?;
    v.get("readable")?;
    if v["os"].as_str() == Some("windows") {
        return Some(pc_status(&v));
    }
    let b = |k: &str| v[k].as_bool() == Some(true);
    let mut rows = Vec::new();
    let row = |mark, label: &str, detail: &str| Row {
        mark,
        label: label.into(),
        detail: detail.into(),
    };
    if !b("readable") {
        rows.push(row(
            Mark::Bad,
            "Zustand",
            "nicht lesbar: Dafür braucht es root",
        ));
        return Some(Report {
            title: "Zustand der Leitung".into(),
            rows,
            verdict: "Starte `sudo stonewave server status`.".into(),
            scroll: 0,
        });
    }
    if v["set_up"].as_bool() != Some(true) {
        rows.push(row(
            Mark::Open,
            "Eingerichtet",
            "nein (noch nicht eingerichtet)",
        ));
        return Some(Report {
            title: "Zustand der Leitung".into(),
            rows,
            verdict: "Unter „Server“ → „Einrichten“ richtest du ihn ein.".into(),
            scroll: 0,
        });
    }
    rows.push(row(Mark::Ok, "Eingerichtet", "ja"));
    let line = &v["line"];
    let state = line["state"].as_str().unwrap_or("");
    rows.push(if b("connected") {
        row(Mark::Ok, "Leitung zu Wave", "verbunden")
    } else if line.is_null() {
        row(Mark::Open, "Leitung zu Wave", "noch keine Meldung")
    } else {
        Row {
            mark: Mark::Warn,
            label: "Leitung zu Wave".into(),
            detail: format!("nicht verbunden ({})", text(&Value::from(state))),
        }
    });
    rows.push(if b("access_revoked") {
        row(Mark::Warn, "Zugang für Agenten", "gesperrt")
    } else {
        row(Mark::Ok, "Zugang für Agenten", "freigegeben")
    });
    let daemon = v["daemon"].as_str().unwrap_or("");
    rows.push(Row {
        mark: if daemon == "active" {
            Mark::Ok
        } else {
            Mark::Warn
        },
        label: "Dienst".into(),
        detail: if daemon == "active" {
            "läuft".into()
        } else {
            format!("läuft nicht ({})", text(&Value::from(daemon)))
        },
    });
    let ssh = v["agent_ssh"]["state"].as_str().unwrap_or("");
    let devices = v["agent_ssh"]["trusted_devices"].as_u64().unwrap_or(0);
    rows.push(Row {
        mark: if ssh == "active" || ssh == "off" {
            Mark::Ok
        } else {
            Mark::Warn
        },
        label: "Agent-SSH".into(),
        detail: format!(
            "{} · {}",
            match ssh {
                "active" => "läuft",
                "off" => "ausgeschaltet (so eingerichtet)",
                _ => "läuft nicht",
            },
            if devices == 1 {
                "1 vertrautes Gerät".to_owned()
            } else {
                format!("{devices} vertraute Geräte")
            }
        ),
    });
    rows.push(if v["health"].is_null() {
        row(Mark::Open, "Gesundheitsbericht", "noch keiner")
    } else {
        row(Mark::Ok, "Gesundheitsbericht", "liegt vor")
    });
    Some(Report {
        title: "Zustand der Leitung".into(),
        rows,
        verdict: if b("connected") {
            "Die Leitung zu Wave steht.".into()
        } else {
            "Die Leitung zu Wave steht gerade nicht.".into()
        },
        scroll: 0,
    })
}

/// `stonewave status --json` of a Windows PC (`"os": "windows"`, see `pc_status.rs`): the connection, the line, the background task and the
/// last report. The sentences the daemon wrote in English are said in German here.
fn pc_status(v: &Value) -> Report {
    use crate::lang::Lang;
    let b = |k: &str| v[k].as_bool() == Some(true);
    let mut rows = Vec::new();
    let row = |mark, label: &str, detail: &str| Row {
        mark,
        label: label.into(),
        detail: detail.into(),
    };
    let title = "Zustand dieses PCs";
    if !b("readable") {
        rows.push(row(
            Mark::Bad,
            "Zustand",
            "nicht lesbar: der Profilordner dieses PCs ist nicht bekannt",
        ));
        return Report {
            title: title.into(),
            rows,
            verdict: "Starte `stonewave status` im Terminal.".into(),
            scroll: 0,
        };
    }
    if v["set_up"].as_bool() != Some(true) {
        rows.push(row(Mark::Open, "Verbunden", "nein (noch nicht verbunden)"));
        return Report {
            title: title.into(),
            rows,
            verdict: "Unter „Server“ → „Verbinden“ verbindest du diesen PC.".into(),
            scroll: 0,
        };
    }
    let who = format!(
        "{} · {}",
        text(&v["server"]["name"]),
        text(&v["server"]["company"])
    );
    rows.push(row(Mark::Ok, "PC", &who));
    let line = &v["line"];
    rows.push(if b("connected") {
        row(Mark::Ok, "Leitung zu Wave", "verbunden")
    } else if b("access_revoked") {
        row(
            Mark::Warn,
            "Leitung zu Wave",
            "von Wave getrennt · `stonewave connect` verbindet den PC wieder",
        )
    } else if line.is_null() {
        row(Mark::Open, "Leitung zu Wave", "noch keine Meldung")
    } else {
        let why = line["detail"].as_str().unwrap_or("");
        let why = if why.is_empty() {
            // no reason written: the state in German words, never the raw English one
            let state = line["state"].as_str().unwrap_or("");
            if state == "connected" {
                "seit einer Weile keine Meldung".to_owned()
            } else {
                crate::pc_status::state_word(state, Lang::De).to_owned()
            }
        } else {
            text(&Value::from(crate::pc_status::reason(why, Lang::De)))
        };
        Row {
            mark: Mark::Warn,
            label: "Leitung zu Wave".into(),
            detail: format!("nicht verbunden ({why})"),
        }
    });
    rows.push(match v["task"]["state"].as_str() {
        Some("running") => row(Mark::Ok, "Hintergrundaufgabe", "läuft"),
        Some("not_running") => row(
            Mark::Warn,
            "Hintergrundaufgabe",
            "da, läuft aber nicht (sie startet bei der Anmeldung in Windows)",
        ),
        Some("missing") => row(
            Mark::Warn,
            "Hintergrundaufgabe",
            "fehlt · `stonewave connect` richtet sie neu ein",
        ),
        _ => row(Mark::Open, "Hintergrundaufgabe", "unbekannt"),
    });
    let health = &v["health"];
    if health.is_null() {
        rows.push(row(Mark::Open, "Letzter Bericht", "noch keiner"));
    } else {
        let age = crate::status::age_of(health["age_s"].as_u64().unwrap_or(0), 0, Lang::De);
        // an old report is no good news: the same freshness rule as the screen of `status`
        let old = health["age_s"].as_u64().unwrap_or(0) > crate::pc_doctor::FRESH_S;
        rows.push(if old {
            row(
                Mark::Warn,
                "Letzter Bericht",
                &format!("{age} · schon länger her, der PC meldet sich nur, solange du in Windows angemeldet bist"),
            )
        } else {
            row(Mark::Ok, "Letzter Bericht", &age)
        });
        for c in health["checks"].as_array().map_or(&[][..], Vec::as_slice) {
            let mark = match c["level"].as_str() {
                Some("warn") => Mark::Warn,
                Some("fail") => Mark::Bad,
                _ => continue,
            };
            let id = c["id"].as_str().unwrap_or("?");
            let en = c["detail"].as_str().unwrap_or("");
            let de = crate::pc_doctor::detail_de(id, en)
                .unwrap_or_else(|| format!("Meldung des Dienstes: {en}"));
            rows.push(Row {
                mark,
                label: crate::pc_doctor::label_de(id).into(),
                detail: text(&Value::from(de)),
            });
        }
    }
    Report {
        title: title.into(),
        rows,
        verdict: if b("connected") {
            "Dieser PC ist online in Wave.".into()
        } else {
            "Dieser PC ist gerade nicht online in Wave.".into()
        },
        scroll: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pc_json(line: &str, age: u64, connected: bool) -> Vec<String> {
        vec![format!(
            r#"{{"os":"windows","readable":true,"set_up":true,"connected":{connected},"access_revoked":false,"server":{{"name":"p","company":"c"}},"line":{line},"task":{{"state":"running"}},"health":{{"age_s":{age},"checks":[]}}}}"#
        )]
    }

    fn detail(r: &Report, label: &str) -> (Mark, String) {
        let row = r.rows.iter().find(|r| r.label == label).unwrap();
        (row.mark, row.detail.clone())
    }

    #[test]
    fn a_pc_line_without_a_reason_is_said_in_german_never_with_a_raw_state() {
        for (state, want) in [
            ("connecting", "verbindet"),
            ("reconnecting", "verbindet neu"),
            ("checking", "prüft noch einmal"),
            ("local", "nicht verbunden"),
            ("stopped", "angehalten"),
            ("connected", "seit einer Weile keine Meldung"),
            ("whatever", "unbekannter Zustand"),
        ] {
            let line = format!(r#"{{"state":"{state}","detail":"","ts":1,"age_s":5}}"#);
            let r = status(&pc_json(&line, 20, false)).unwrap();
            let (mark, d) = detail(&r, "Leitung zu Wave");
            assert_eq!(mark, Mark::Warn);
            assert_eq!(d, format!("nicht verbunden ({want})"), "{state}");
            for raw in ["connecting", "reconnecting", "checking", "whatever"] {
                assert!(!d.contains(raw) || raw == want, "{d}");
            }
        }
    }

    #[test]
    fn an_old_report_of_a_pc_is_a_warning_and_a_fresh_one_is_ok() {
        let line = r#"{"state":"connected","detail":"","ts":1,"age_s":5}"#;
        let fresh = status(&pc_json(line, 150, true)).unwrap();
        assert_eq!(detail(&fresh, "Letzter Bericht").0, Mark::Ok);
        let old = status(&pc_json(line, 151, true)).unwrap();
        let (mark, d) = detail(&old, "Letzter Bericht");
        assert_eq!(mark, Mark::Warn);
        assert!(
            d.starts_with("vor 2 Min.") && d.contains("schon länger her"),
            "{d}"
        );
    }

    fn l(s: &str) -> Vec<String> {
        vec![s.to_owned()]
    }

    #[test]
    fn doctor_rows_get_marks_and_german_labels() {
        let r = doctor(&l(r#"{"host":"x","passed":false,"checks":[{"id":"os","level":"ok","detail":"Linux"},{"id":"disk","level":"warn","detail":"knapp"},{"id":"openssh","level":"fail","detail":"alt"},{"id":"clock","level":"info","detail":"ok"}]}"#)).unwrap();
        let marks: Vec<Mark> = r.rows.iter().map(|r| r.mark).collect();
        assert_eq!(marks, [Mark::Ok, Mark::Warn, Mark::Bad, Mark::Info]);
        assert_eq!(r.rows[1].label, "Speicherplatz");
        assert!(r.verdict.contains("noch nicht"));
    }

    #[test]
    fn something_that_is_not_the_object_is_not_a_report() {
        assert!(doctor(&l("stonewave: boom")).is_none());
        assert!(health(&l(r#"{"schema":"other/1","checks":[]}"#)).is_none());
        assert!(status(&l("{}")).is_none());
    }

    #[test]
    fn health_marks_findings_gaps_and_clean_checks() {
        let json = r#"{"schema":"stonewave.health/1","root":false,"checks":[
          {"id":"a","title":"Dienste","collection":"collected","findings":[],"not_collected":[]},
          {"id":"b","title":"Updates","collection":"collected","findings":[{"severity":"medium","title":"3 Updates"},{"severity":"low","title":"x"}],"not_collected":[]},
          {"id":"c","title":"Platten","collection":"not_collected","findings":[],"not_collected":[{"what":"smart","reason":"no root","needs":"root"}]},
          {"id":"d","title":"Ports","collection":"collected","findings":[{"severity":"high","title":"offen"}],"not_collected":[]}]}"#
            .replace('\n', "");
        let r = health(&l(&json)).unwrap();
        let marks: Vec<Mark> = r.rows.iter().map(|r| r.mark).collect();
        assert_eq!(marks, [Mark::Ok, Mark::Warn, Mark::Open, Mark::Bad]);
        assert_eq!(r.rows[1].detail, "3 Updates (+1)");
        assert!(r.rows[2].detail.contains("nicht geprüft"));
        assert!(r.verdict.contains("root"));
    }

    #[test]
    fn status_says_when_it_cannot_be_read_or_nothing_is_set_up() {
        let r = status(&l(r#"{"readable":false,"set_up":null}"#)).unwrap();
        assert_eq!(r.rows[0].mark, Mark::Bad);
        let r = status(&l(r#"{"readable":true,"set_up":false}"#)).unwrap();
        assert_eq!(r.rows[0].mark, Mark::Open);
        let r = status(&l(r#"{"readable":true,"set_up":true,"connected":true,"access_revoked":false,"line":{"state":"connected"},"daemon":"active","agent_ssh":{"state":"active","trusted_devices":1},"health":null}"#)).unwrap();
        assert_eq!(r.count(Mark::Ok), 5);
        assert_eq!(r.count(Mark::Open), 1);
        assert!(
            r.rows
                .iter()
                .any(|x| x.detail.ends_with("1 vertrautes Gerät"))
        );
    }

    #[test]
    fn updates_page_shows_what_waits_and_the_admin_commands() {
        let json = r#"{"schema":"stonewave.updates/1","installs_nothing":true,
          "updates":{"collection":"collected","data":{"total":5,"security":2,"security_packages":["openssl","curl"],"lists_age_days":10}},
          "reboot":{"collection":"collected","data":{"required":true,"packages":["linux-image"]}},
          "commands":[{"command":"sudo apt-get upgrade","why_de":"Spielt ein."}]}"#
            .replace('\n', "");
        let r = updates(&l(&json)).unwrap();
        let marks: Vec<Mark> = r.rows.iter().map(|r| r.mark).collect();
        assert_eq!(
            marks,
            [Mark::Bad, Mark::Info, Mark::Warn, Mark::Warn, Mark::Info]
        );
        assert_eq!(r.rows[0].detail, "2 offen: openssl, curl");
        assert_eq!(r.rows[2].detail, "zuletzt vor 10 Tagen (zu alt)");
        assert!(r.rows[3].detail.starts_with("nötig (linux-image"));
        assert!(r.rows[4].detail.starts_with("sudo apt-get upgrade"));
        assert!(r.verdict.contains("spielt nichts ein"));
        let nothing = r#"{"schema":"stonewave.updates/1","updates":{"data":{"total":null,"security":null,"lists_age_days":null}},"reboot":{"data":{"required":null}},"commands":[]}"#;
        let r = updates(&l(nothing)).unwrap();
        assert_eq!(r.count(Mark::Open), 3);
        assert!(r.verdict.contains("Nichts zu tun"));
        assert!(updates(&l(r#"{"schema":"stonewave.health/1"}"#)).is_none());
    }

    #[test]
    fn logs_page_shows_newest_first_or_one_sentence_why_not() {
        let json = r#"{"schema":"stonewave.logs/1","since":"1h","errors_only":true,"sources":[{"readable":true,"lines":["2026-12-03T10:00:01+0000 h a[1]: old","2026-12-03T10:02:11+0000 h b[2]: new \u001b[31m"]}]}"#;
        let r = logs(&l(json)).unwrap();
        assert_eq!(r.rows[0].label, "10:02:11");
        assert!(r.rows[0].detail.starts_with("b[2]: new"));
        assert!(!r.rows[0].detail.contains('\u{1b}'));
        assert_eq!(r.rows[1].label, "10:00:01");
        assert_eq!(r.rows[0].mark, Mark::Warn);
        let none = r#"{"schema":"stonewave.logs/1","since":"1h","errors_only":true,"sources":[{"readable":true,"lines":[]}]}"#;
        let r = logs(&l(none)).unwrap();
        assert_eq!(r.rows[0].mark, Mark::Ok);
        assert!(r.rows[0].detail.contains("keine Fehler"));
        let denied = r#"{"schema":"stonewave.logs/1","since":"1h","errors_only":true,"sources":[{"readable":false,"reason":"Dieser Benutzer darf das Journal nicht lesen."}]}"#;
        let r = logs(&l(denied)).unwrap();
        assert_eq!(r.rows[0].mark, Mark::Open);
        assert!(
            r.verdict.contains("darf das Journal nicht lesen")
                && r.verdict.contains("sudo stonewave server logs")
        );
        assert!(logs(&l("stonewave: boom")).is_none());
    }
}
