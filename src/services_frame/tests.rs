use std::collections::{BTreeMap, BTreeSet};

use super::*;
use crate::services::{Gap, Kind, State, to_json};

// ---------------------------------------------------------------- what Wave accepts

/// The rules Wave applies to the `v` of a `services` frame, written down here on their own (not with the helpers of the code under
/// test): one value that is off and the whole report is refused.
pub(crate) fn accepts(v: &Value) -> Result<(), String> {
    fn keys(v: &Value, want: &[&str]) -> Result<(), String> {
        let got: BTreeSet<&str> = v
            .as_object()
            .ok_or("not an object")?
            .keys()
            .map(String::as_str)
            .collect();
        (got == want.iter().copied().collect())
            .then_some(())
            .ok_or(format!("keys {got:?}, not {want:?}"))
    }
    // `^[first][first + marks]{0,max-1}$`
    fn word(v: &Value, max: usize, first: fn(char) -> bool, marks: &str) -> Result<(), String> {
        let s = v.as_str().ok_or(format!("not a text: {v}"))?;
        let mut chars = s.chars();
        let ok = chars.next().is_some_and(first)
            && chars.all(|c| c.is_ascii_alphanumeric() || marks.contains(c))
            && s.chars().count() <= max;
        ok.then_some(()).ok_or(format!("not allowed: {s:?}"))
    }
    fn list(v: &Value, max: usize) -> Result<&Vec<Value>, String> {
        let l = v.as_array().ok_or("not a list")?;
        (l.len() <= max)
            .then_some(l)
            .ok_or(format!("{} entries, at most {max}", l.len()))
    }
    let letter_or_digit: fn(char) -> bool = |c| c.is_ascii_alphanumeric();
    let small: fn(char) -> bool = |c| c.is_ascii_lowercase() || c.is_ascii_digit();

    keys(v, &["schema", "ts", "items", "not_collected"])?;
    if v["schema"] != "stonewave.services/1" {
        return Err("schema".into());
    }
    if v["ts"].as_u64().is_none_or(|t| t > (1 << 53) - 1) {
        return Err(format!("ts {}", v["ts"]));
    }
    let mut ids = BTreeSet::new();
    for i in list(&v["items"], 64)? {
        keys(
            i,
            &["kind", "id", "name", "version", "state", "units", "ports"],
        )?;
        let kinds = [
            "stalwart",
            "nginx",
            "caddy",
            "kamal_app",
            "deploy_service",
            "forgejo",
            "postgres",
            "docker",
        ];
        if !i["kind"].as_str().is_some_and(|k| kinds.contains(&k)) {
            return Err(format!("kind {}", i["kind"]));
        }
        if !["running", "stopped", "failed"]
            .iter()
            .any(|s| i["state"] == *s)
        {
            return Err(format!("state {}", i["state"]));
        }
        word(&i["id"], 100, letter_or_digit, "._:@-")?;
        if !ids.insert(i["id"].to_string()) {
            return Err(format!("id twice: {}", i["id"]));
        }
        word(&i["name"], 80, letter_or_digit, " ._:@+()/-")?;
        if !i["version"].is_null() {
            word(&i["version"], 40, letter_or_digit, ".+~:_-")?;
        }
        for u in list(&i["units"], 8)? {
            word(u, 100, letter_or_digit, "@:._-")?;
        }
        for p in list(&i["ports"], 16)? {
            keys(p, &["port", "scope"])?;
            if p["port"].as_u64().is_none_or(|n| !(1..=65535).contains(&n)) {
                return Err(format!("port {}", p["port"]));
            }
            if p["scope"] != "local" && p["scope"] != "public" {
                return Err(format!("scope {}", p["scope"]));
            }
        }
    }
    let gaps = list(&v["not_collected"], 16)?;
    for g in gaps {
        keys(g, &["what", "reason", "needs"])?;
        word(&g["what"], 40, small, "_.:-")?;
        for (key, max) in [("reason", 200), ("needs", 120)] {
            let n = g[key].as_str().ok_or("not a text")?.encode_utf16().count();
            if !(1..=max).contains(&n) {
                return Err(format!("{key} has {n} characters"));
            }
        }
    }
    // as the database prints it: a blank after every `:` and `,`
    let printed = if gaps.is_empty() {
        2
    } else {
        v["not_collected"].to_string().len() + 3 * gaps.len() + 2 * gaps.len() + gaps.len() - 1
    };
    if printed > 8000 {
        return Err(format!("not_collected takes {printed} bytes"));
    }
    Ok(())
}

// ---------------------------------------------------------------- made-up reports

fn item(id: &str, name: &str) -> Item {
    Item {
        kind: Kind::Postgres,
        id: id.to_owned(),
        name: name.to_owned(),
        version: None,
        state: State::Running,
        units: Vec::new(),
        ports: BTreeMap::new(),
        brief: false,
    }
}

#[test]
fn a_container_made_a_moment_ago_is_not_sent_and_no_gap_says_so() {
    let young = Item {
        brief: true,
        ..item("container:job-1", "postgres:16")
    };
    let r = report(vec![item("container:db", "postgres:16"), young], vec![]);
    let v = value(1, &r);
    let ids: Vec<&str> = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["container:db"]);
    assert_eq!(v["not_collected"], serde_json::json!([]));
}

#[test]
fn a_young_container_wave_was_told_about_stays_in_the_report() {
    let ids = |v: Value| -> Vec<String> {
        let items = v["items"].as_array().unwrap();
        items
            .iter()
            .map(|i| i["id"].as_str().unwrap().to_owned())
            .collect()
    };
    let at = |name: &str, brief: bool| Item {
        brief,
        ..item(name, "postgres:16")
    };
    let mut settled = Settled::default();
    let mut frame = |items: Vec<Item>| ids(settled.frame(1, report(items, vec![])).unwrap());
    assert_eq!(frame(vec![at("container:db", false)]), ["container:db"]);
    // made anew under its name, also after a look that fell between the old and the new one
    assert_eq!(frame(vec![at("container:db", true)]), ["container:db"]);
    assert!(frame(vec![]).is_empty());
    assert_eq!(
        frame(vec![at("container:db", true), at("container:new", true)]),
        ["container:db"]
    );
    assert_eq!(frame(vec![at("container:new", false)]), ["container:new"]);
}

fn gap(what: &'static str, reason: String) -> Gap {
    Gap {
        what,
        what_de: "x",
        reason: reason.into(),
        reason_de: "x".into(),
        needs: "root",
        needs_de: "root",
    }
}

fn report(items: Vec<Item>, gaps: Vec<Gap>) -> Report {
    Report {
        items,
        gaps,
        systemd_read: true,
    }
}

fn whats(v: &Value) -> Vec<&str> {
    v["not_collected"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["what"].as_str().unwrap())
        .collect()
}

/// What `server services` finds on an ordinary server: a compose container and gaps whose names are words.
fn ordinary() -> Report {
    let mut git = item("container:git-1", "forgejo/forgejo:7");
    git.kind = Kind::Forgejo;
    git.units = vec!["compose:gitstack/server".into(), "container:git-1".into()];
    let mut web = item("systemd:caddy.service", "caddy");
    web.kind = Kind::Caddy;
    web.version = Some("2.7.6".into());
    web.units = vec!["caddy.service".into()];
    web.ports = [(443, Scope::Public), (2019, Scope::Local)].into();
    report(
        vec![git, web],
        vec![
            gap("ports of services", "ss cannot name the process".into()),
            gap("installed but stopped services", "no list".into()),
        ],
    )
}

// ---------------------------------------------------------------- the tests

#[test]
fn an_ordinary_report_arrives_whole() {
    let v = value(1_800_000_000, &ordinary());
    accepts(&v).unwrap();
    assert_eq!(v["ts"], 1_800_000_000u64);
    assert_eq!(v["items"].as_array().unwrap().len(), 2);
    assert_eq!(
        v["items"][0]["units"],
        json!(["compose:gitstack:server", "container:git-1"])
    );
    assert_eq!(v["items"][1]["version"], "2.7.6");
    assert_eq!(
        v["items"][1]["ports"],
        json!([{"port": 443, "scope": "public"}, {"port": 2019, "scope": "local"}])
    );
    assert_eq!(
        whats(&v),
        ["ports_of_services", "installed_but_stopped_services"],
        "nothing was cut, so nothing is added"
    );
    // the same report as `server services --json` prints it would be refused: that is why it is made to fit
    let printed = to_json(1_800_000_000, &ordinary());
    assert!(accepts(&printed).is_err());
}

#[test]
fn every_value_that_does_not_fit_is_shortened_or_left_out_and_the_rest_still_goes() {
    let long = "a".repeat(120);
    // ids that are too long or not plain: the item is left out, an id is never shortened
    let too_long = item(&format!("container:{long}"), "postgres:16");
    let spaces = item("container:a b", "postgres:16");
    // a long name is cut; one with nothing usable gets the name of its kind
    let long_name = item("container:n1", &format!("_{long}"));
    let no_name = item("container:n2", "___");
    let mut odd = item("container:odd", "postgres:16");
    odd.version = Some("1 2; rm".into());
    odd.units = vec![
        format!("container:{long}"),
        "compose:p/s".into(),
        "has space".into(),
        "compose:p/s".into(),
    ];
    odd.ports = [(0, Scope::Public), (5432, Scope::Local)].into();
    let good = item("container:good", "postgres:16");
    let v = value(
        1,
        &report(
            vec![too_long, spaces, long_name, no_name, odd, good],
            vec![],
        ),
    );
    accepts(&v).unwrap();
    let ids: Vec<&str> = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        [
            "container:good",
            "container:n1",
            "container:n2",
            "container:odd"
        ]
    );
    assert_eq!(v["items"][1]["name"], "a".repeat(80));
    assert_eq!(v["items"][2]["name"], "postgres");
    let odd = &v["items"][3];
    assert!(odd["version"].is_null());
    assert_eq!(odd["units"], json!(["compose:p:s"]));
    assert_eq!(odd["ports"], json!([{"port": 5432, "scope": "local"}]));
    assert_eq!(whats(&v), ["services", "units_of_services"]);
    assert!(
        v["not_collected"][0]["reason"]
            .as_str()
            .unwrap()
            .starts_with("2 services are not in this report")
    );
}

#[test]
fn cut_lists_are_said_to_be_cut_and_the_server_s_own_services_stay() {
    let mut items: Vec<Item> = (0..100)
        .map(|n| item(&format!("container:db-{n:03}"), "postgres:16"))
        .collect();
    let mut caddy = item("systemd:caddy.service", "caddy");
    caddy.units = (0..20).map(|n| format!("unit-{n:02}.service")).collect();
    // thirty ports, the public ones high up: they are the ones that stay
    caddy.ports = (1..=20)
        .map(|p| (p, Scope::Local))
        .chain((100..110).map(|p| (p, Scope::Public)))
        .collect();
    items.push(caddy);
    let gaps = vec![gap("ports of containers", "not read".into())];
    let r = report(items, gaps);
    let v = value(1, &r);
    accepts(&v).unwrap();
    let list = v["items"].as_array().unwrap();
    assert_eq!(list.len(), 64);
    let caddy = list
        .iter()
        .find(|i| i["id"] == "systemd:caddy.service")
        .expect("the server's own service is not the one that is cut");
    assert_eq!(caddy["units"].as_array().unwrap().len(), 8);
    let ports: Vec<u64> = caddy["ports"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["port"].as_u64().unwrap())
        .collect();
    assert_eq!(ports.len(), 16);
    assert!((100..110).all(|p| ports.contains(&p)), "{ports:?}");
    assert_eq!(
        whats(&v),
        [
            "services",
            "units_of_services",
            "ports_of_services",
            "ports_of_containers"
        ]
    );
    assert_eq!(value(1, &r), v, "the same choice from run to run");
}

#[test]
fn not_collected_stays_within_its_count_and_its_bytes_and_says_when_it_is_cut() {
    // too many entries
    let many = (0..30)
        .map(|n| gap("containers", format!("row {n}")))
        .collect();
    let v = value(1, &report(vec![], many));
    accepts(&v).unwrap();
    assert_eq!(v["not_collected"].as_array().unwrap().len(), 16);
    assert_eq!(
        v["not_collected"][15]["reason"],
        "15 more entries are not listed here: this list is not complete"
    );
    // few enough entries and characters, but too many bytes: three for each of these, two for a quote
    for filler in ["€", "\"", "\\"] {
        let wide = (0..16).map(|_| gap("docker", filler.repeat(300))).collect();
        let v = value(1, &report(vec![], wide));
        accepts(&v).unwrap_or_else(|e| panic!("{filler}: {e}"));
        let last = v["not_collected"].as_array().unwrap().last().unwrap();
        if filler == "€" {
            assert_eq!(last["what"], "not_collected", "cut, and said");
        }
    }
    // characters outside the basic plane count twice, and are not cut in half
    let v = value(1, &report(vec![], vec![gap("docker", "🐳".repeat(150))]));
    accepts(&v).unwrap();
    assert_eq!(v["not_collected"][0]["reason"], "🐳".repeat(100));
    // control characters and an empty text
    let v = value(
        1,
        &report(
            vec![],
            vec![gap("Ü!", "a\nb\u{7}".into()), gap("", String::new())],
        ),
    );
    accepts(&v).unwrap();
    assert_eq!(v["not_collected"][0]["reason"], "a b ");
    assert_eq!(whats(&v), ["other", "other"]);
}

#[test]
fn the_largest_report_is_far_below_what_one_request_may_carry() {
    let items: Vec<Item> = (0..64)
        .map(|n| {
            let mut i = item(
                &format!("systemd:{n:02}{}", "i".repeat(90)),
                &"n".repeat(80),
            );
            i.version = Some("1".repeat(40));
            i.units = (0..8).map(|u| format!("{u}{}", "u".repeat(99))).collect();
            i.ports = (65000..65016).map(|p| (p, Scope::Public)).collect();
            i
        })
        .collect();
    let gaps = (0..16).map(|_| gap("docker", "€".repeat(200))).collect();
    let v = value(u64::from(u32::MAX), &report(items, gaps));
    accepts(&v).unwrap();
    assert_eq!(v["items"].as_array().unwrap().len(), 64);
    assert!(v.to_string().len() < 160 * 1024, "{}", v.to_string().len());
}

#[test]
fn a_look_that_sees_less_than_the_last_one_waits() {
    let whole = |gaps: Vec<Gap>| {
        let mut r = report(Vec::new(), gaps);
        r.systemd_read = true;
        r
    };
    let always = || vec![gap("ports", "needs root".into())];
    let failed = || {
        vec![
            gap("ports", "needs root".into()),
            gap("docker", "failed".into()),
        ]
    };
    let mut settled = Settled::default();
    // a gap that was there from the start holds nothing back
    assert!(settled.passes(&whole(always())));
    assert!(settled.passes(&whole(always())));
    // one command that fails once
    assert!(!settled.passes(&whole(failed())));
    assert!(settled.passes(&whole(always())));
    // it stays that way: passed on after the held looks, and from then on
    for _ in 0..BLIND_LOOKS_HELD {
        assert!(!settled.passes(&whole(failed())));
    }
    assert!(settled.passes(&whole(failed())));
    assert!(settled.passes(&whole(failed())));
    // no service list at all is held back too, also as the first look
    let mut blind = report(Vec::new(), vec![gap("systemd units", "failed".into())]);
    blind.systemd_read = false;
    let mut fresh = Settled::default();
    for _ in 0..BLIND_LOOKS_HELD {
        assert!(!fresh.passes(&blind));
    }
    assert!(fresh.passes(&blind));
}
