//! The `services` frame of the daemon: the report of `server services` ([`crate::services`]), made to fit what Wave accepts.
//!
//! Wave refuses the **whole** report when one value is off (a character, a length, a count, a key), and the daemon then waits a
//! day before it tries again. So nothing goes out that has not been made to fit here: what does not fit is shortened or left out,
//! and what was left out of a list is said under `not_collected`, so that a cut list is never taken for a complete one. Nothing is
//! read here; the input is what `server services` found. The rules are written down in `docs/relay-protocol.md`.

use std::collections::BTreeSet;

use serde_json::{Value, json};

use crate::services::{Item, Report, SCHEMA, Scope};

const MAX_ITEMS: usize = 64;
const MAX_UNITS: usize = 8;
const MAX_PORTS: usize = 16;
const MAX_NOT_COLLECTED: usize = 16;
/// All of `not_collected`, counted the way Wave stores it (see [`stored_bytes`]).
const MAX_NOT_COLLECTED_BYTES: usize = 8000;

/// What may follow the first letter or digit of each kind of value, besides letters and digits.
const ID_MARKS: &str = "._:@-";
const NAME_MARKS: &str = " ._:@+()/-";
const VERSION_MARKS: &str = ".+~:_-";
const UNIT_MARKS: &str = "@:._-";
const WHAT_MARKS: &str = "_.:-";

const SEE_THE_SERVER: &str = "`stonewave server services` on the server shows more";

/// Starts with an ASCII letter or digit, goes on with those and `marks`, and is at most `max` characters long.
fn fits(s: &str, max: usize, marks: &str) -> bool {
    s.len() <= max
        && s.starts_with(|c: char| c.is_ascii_alphanumeric())
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || marks.contains(c))
}

/// The label for people: what may not be in it is left out, and it is cut to 80 characters. It is not the key of the service, so
/// cutting it loses nothing that is matched on.
fn name(i: &Item) -> String {
    let n: String = i
        .name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || NAME_MARKS.contains(*c))
        .skip_while(|c| !c.is_ascii_alphanumeric())
        .take(80)
        .collect();
    if n.is_empty() {
        i.kind.as_str().to_owned()
    } else {
        n
    }
}

/// `compose:<project>/<service>` has a `/`, which a unit of the frame may not have: it is written `compose:<project>:<service>`.
/// Neither part can hold a `:` or a `/`, so nothing is lost. `None`: the name cannot be sent.
fn unit(u: &str) -> Option<String> {
    let u = match u.strip_prefix("compose:") {
        Some(rest) => format!("compose:{}", rest.replace('/', ":")),
        None => u.to_owned(),
    };
    fits(&u, 100, UNIT_MARKS).then_some(u)
}

/// At most `max` of the units the frame may carry, and how many were left out.
fn units(all: &[String]) -> (Vec<String>, usize) {
    let mut out: Vec<String> = Vec::new();
    let mut left_out = 0;
    for u in all {
        match unit(u) {
            Some(u) if out.contains(&u) => {}
            Some(u) if out.len() < MAX_UNITS => out.push(u),
            _ => left_out += 1,
        }
    }
    (out, left_out)
}

/// At most 16 ports and how many were left out. Those open to the outside are kept first.
fn ports(i: &Item) -> (Vec<Value>, usize) {
    let mut all: Vec<(u16, Scope)> = i
        .ports
        .iter()
        .filter(|(port, _)| **port > 0)
        .map(|(port, scope)| (*port, *scope))
        .collect();
    let left_out = all.len().saturating_sub(MAX_PORTS);
    all.sort_by_key(|(port, scope)| (*scope != Scope::Public, *port));
    all.truncate(MAX_PORTS);
    all.sort_by_key(|(port, _)| *port);
    let out = all
        .into_iter()
        .map(|(port, scope)| json!({ "port": port, "scope": scope.as_str() }))
        .collect();
    (out, left_out)
}

/// The items that go into the frame. When they do not all fit, the server's own services stay, then the Kamal apps, then the single
/// containers; the choice is the same from run to run, so that a service does not come and go.
fn choose(all: &[Item]) -> Vec<&Item> {
    let rank = |i: &Item| match i.id.split_once(':') {
        Some(("systemd", _)) => 0,
        Some(("kamal", _)) => 1,
        _ => 2,
    };
    // an id is never shortened: it is what a service is known by
    // a container made a moment ago may be one that is gone in a moment: Wave would keep it as a service of its own
    let mut out: Vec<&Item> = all
        .iter()
        .filter(|i| !i.brief && fits(&i.id, 100, ID_MARKS))
        .collect();
    out.sort_by(|a, b| (rank(a), &a.id).cmp(&(rank(b), &b.id)));
    out.dedup_by(|a, b| a.id == b.id);
    out.truncate(MAX_ITEMS);
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// Free text: at most `max` UTF-16 units (what Wave counts), never empty, no control characters.
fn text(s: &str, max: usize) -> String {
    let mut used = 0;
    let out: String = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take_while(|c| {
            used += c.len_utf16();
            used <= max
        })
        .collect();
    if out.is_empty() {
        "not given".to_owned()
    } else {
        out
    }
}

/// The short key of an entry of `not_collected`: the words of `server services` with `_` for the spaces.
fn what(s: &str) -> String {
    let key: String = s
        .chars()
        .map(|c| {
            if c == ' ' {
                '_'
            } else {
                c.to_ascii_lowercase()
            }
        })
        .filter(|c| c.is_ascii_alphanumeric() || WHAT_MARKS.contains(*c))
        .skip_while(|c| !c.is_ascii_alphanumeric())
        .take(40)
        .collect();
    if key.is_empty() {
        "other".to_owned()
    } else {
        key
    }
}

fn entry(w: &str, reason: &str, needs: &str) -> Value {
    json!({ "what": what(w), "reason": text(reason, 200), "needs": text(needs, 120) })
}

/// The bytes of `not_collected` as Wave stores it: compact JSON, plus one blank after every `:` and `,` of the list.
fn stored_bytes(list: &[Value]) -> usize {
    if list.is_empty() {
        2
    } else {
        Value::from(list.to_vec()).to_string().len() + 6 * list.len() - 1
    }
}

/// The list within its two limits. What does not fit is replaced by one entry that says so.
fn bounded(mut list: Vec<Value>) -> Vec<Value> {
    let ok =
        |l: &[Value]| l.len() <= MAX_NOT_COLLECTED && stored_bytes(l) <= MAX_NOT_COLLECTED_BYTES;
    if ok(&list) {
        return list;
    }
    let total = list.len();
    loop {
        list.pop();
        let mut out = list.clone();
        out.push(entry(
            "not_collected",
            &format!(
                "{} more entries are not listed here: this list is not complete",
                total - list.len()
            ),
            SEE_THE_SERVER,
        ));
        // the one entry alone always fits, so this ends
        if ok(&out) || list.is_empty() {
            return out;
        }
    }
}

/// The `v` of the frame: exactly the keys `schema`, `ts` (unix seconds, as in the health report), `items` and `not_collected`.
pub fn value(ts: u64, r: &Report) -> Value {
    let chosen = choose(&r.items);
    let (mut units_out, mut ports_out) = (0, 0);
    let items: Vec<Value> = chosen
        .iter()
        .map(|i| {
            let (units, fewer_units) = units(&i.units);
            let (ports, fewer_ports) = ports(i);
            units_out += fewer_units;
            ports_out += fewer_ports;
            json!({
                "kind": i.kind.as_str(),
                "id": i.id,
                "name": name(i),
                "version": i.version.as_deref().filter(|v| fits(v, 40, VERSION_MARKS)),
                "state": i.state.as_str(),
                "units": units,
                "ports": ports,
            })
        })
        .collect();

    // what was cut here comes first: it is the last thing to fall off a list that is too long
    let mut gaps = Vec::new();
    // one that waits to be older is not missing from the list: it is not yet a service
    let items_out = r.items.iter().filter(|i| !i.brief).count() - chosen.len();
    if items_out > 0 {
        gaps.push(entry(
            "services",
            &format!(
                "{items_out} services are not in this report (at most {MAX_ITEMS}, each with an id of at most 100 characters): the list is not complete"
            ),
            SEE_THE_SERVER,
        ));
    }
    if units_out > 0 {
        gaps.push(entry(
            "units_of_services",
            &format!(
                "{units_out} units of services are not in this report (at most {MAX_UNITS} per service, each at most 100 characters)"
            ),
            SEE_THE_SERVER,
        ));
    }
    if ports_out > 0 {
        gaps.push(entry(
            "ports_of_services",
            &format!(
                "{ports_out} ports are not in this report (at most {MAX_PORTS} per service): the list is not complete"
            ),
            SEE_THE_SERVER,
        ));
    }
    gaps.extend(r.gaps.iter().map(|g| entry(g.what, &g.reason, g.needs)));

    json!({
        "schema": SCHEMA,
        "ts": ts,
        "items": items,
        "not_collected": bounded(gaps),
    })
}

/// Looks in a row that are held back because they see less than the last one passed on (or no service list at all). A report
/// replaces what Wave knows, so one command that fails once would tell it that services are gone. What stays that way is passed on
/// after these looks, with the reason under `not_collected`: about 15 minutes at the daemon's one look a minute.
pub const BLIND_LOOKS_HELD: u32 = 15;

/// Which looks of the daemon are passed on to Wave.
#[derive(Default)]
pub struct Settled {
    held: u32,
    /// What the last report passed on could not look at. `None`: none was passed on yet.
    not_seen: Option<BTreeSet<&'static str>>,
    /// The ids Wave was told about since the daemon started.
    told: BTreeSet<String>,
}

impl Settled {
    /// The frame of a look, nothing for a look that is held back. A container that is young (see [`Item::brief`]) is in it when
    /// Wave was told that name before: it is a service Wave knows, made anew, and it must not seem to be gone.
    pub fn frame(&mut self, ts: u64, mut r: Report) -> Option<Value> {
        if !self.passes(&r) {
            return None;
        }
        for i in &mut r.items {
            i.brief &= !self.told.contains(&i.id);
        }
        let v = value(ts, &r);
        let ids = v["items"].as_array().into_iter().flatten();
        self.told
            .extend(ids.filter_map(|i| i["id"].as_str().map(str::to_owned)));
        Some(v)
    }

    pub fn passes(&mut self, r: &Report) -> bool {
        let not_seen: BTreeSet<&'static str> = r.gaps.iter().map(|g| g.what).collect();
        let sees_less = !r.systemd_read
            || self
                .not_seen
                .as_ref()
                .is_some_and(|before| !not_seen.is_subset(before));
        if sees_less && self.held < BLIND_LOOKS_HELD {
            self.held += 1;
            return false;
        }
        self.held = 0;
        self.not_seen = Some(not_seen);
        true
    }
}

#[cfg(test)]
pub(crate) mod tests;
