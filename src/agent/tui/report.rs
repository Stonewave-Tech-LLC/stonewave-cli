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
        other => other,
    }
}

/// `stonewave doctor --json`.
pub fn doctor(lines: &[String]) -> Option<Report> {
    let v = object(lines)?;
    let checks = v["checks"].as_array()?;
    let rows: Vec<Row> = checks
        .iter()
        .map(|c| Row {
            mark: match c["level"].as_str() {
                Some("ok") => Mark::Ok,
                Some("warn") => Mark::Warn,
                Some("fail") => Mark::Bad,
                _ => Mark::Info,
            },
            label: doctor_label(c["id"].as_str().unwrap_or("?")).to_owned(),
            detail: text(&c["detail"]),
        })
        .collect();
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

/// `stonewave status --json`.
pub fn status(lines: &[String]) -> Option<Report> {
    let v = object(lines)?;
    v.get("readable")?;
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
        mark: if ssh == "active" {
            Mark::Ok
        } else {
            Mark::Warn
        },
        label: "Agent-SSH".into(),
        detail: format!(
            "{} · {}",
            if ssh == "active" {
                "läuft"
            } else {
                "läuft nicht"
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
