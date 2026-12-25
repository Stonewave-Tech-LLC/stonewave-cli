//! `stonewave server services`: what runs on this Linux server? Deterministic, read only, no model.
//!
//! It answers one question for the people (and for Wave, later): which of a small, fixed list of products are here, are they running,
//! and which ports do they hold. The products are the [`Kind`]s: Stalwart, nginx, Caddy, Kamal apps, Forgejo, PostgreSQL and Docker
//! itself (`deploy_service` is reserved in the enum and has no recognition rule yet). The output is a stable schema ([`SCHEMA`]).
//!
//! The rules are small and fixed, one per kind, and they only look at four sources:
//!
//! * the names and states of systemd units (`systemctl list-units`, `list-unit-files`);
//! * the listening ports of `ss -ltnH`, and, only when this program runs as root, `ss -ltnpH` to map a port to the process behind it;
//! * the version, only from one fixed version command per product (`caddy version`, `nginx -v`, ...);
//! * Docker, only through **one** command, `docker ps -a --format <template>`, with a fixed template that names exactly these fields: the
//!   container name, the image, the state and the labels `service`, `role`, `destination` (Kamal), `com.docker.compose.project` and
//!   `com.docker.compose.service`, and how long ago the container was made. Images are reported without their registry host.
//!
//! `health_checks.rs` deliberately does not call Docker. **This module is the one place that does**, and only in the way described above:
//! never `docker inspect`, never environment values, mounts, other labels, config file contents, log lines, user or mailbox names, or the
//! paths of configs. It never runs a command with input taken from the machine: every command and argument is a constant of this file.
//!
//! What cannot be read (no access to the Docker socket, no root for `ss -p`, no systemd) is never reported as "nothing there": it is listed
//! under `not_collected` with the reason and what is needed (`needs`), the same honesty rule as `doctor --health`.
//!
//! Everything goes through [`Probe`], so every rule is tested against made-up servers.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use crate::doctor::{Probe, parse_euid};
use crate::lang::Lang;

/// At most this many items are listed, and at most this many `units` per item; what is cut is said under `not_collected`.
const MAX_ITEMS: usize = 200;
const MAX_UNITS: usize = 20;

/// The schema name of the JSON. Changes that break readers get a new number.
pub const SCHEMA: &str = "stonewave.services/1";

/// The kinds of services this program knows. The names are fixed: a reader on the other side matches on them.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Kind {
    Stalwart,
    Nginx,
    Caddy,
    KamalApp,
    /// Reserved in the list; no rule recognises it yet.
    #[allow(dead_code)]
    DeployService,
    Forgejo,
    Postgres,
    Docker,
}

impl Kind {
    /// Every kind, in the order of the schema's list.
    const ALL: [Kind; 8] = [
        Kind::Stalwart,
        Kind::Nginx,
        Kind::Caddy,
        Kind::KamalApp,
        Kind::DeployService,
        Kind::Forgejo,
        Kind::Postgres,
        Kind::Docker,
    ];

    /// The kind of this JSON name.
    pub fn parse(name: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.as_str() == name)
    }

    /// The name in the JSON.
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Stalwart => "stalwart",
            Kind::Nginx => "nginx",
            Kind::Caddy => "caddy",
            Kind::KamalApp => "kamal_app",
            Kind::DeployService => "deploy_service",
            Kind::Forgejo => "forgejo",
            Kind::Postgres => "postgres",
            Kind::Docker => "docker",
        }
    }

    fn label(self, lang: Lang) -> &'static str {
        match (self, lang) {
            (Kind::Stalwart, Lang::De) => "Mailserver (Stalwart)",
            (Kind::Stalwart, Lang::En) => "Mail server (Stalwart)",
            (Kind::Nginx, Lang::De) => "Webserver (nginx)",
            (Kind::Nginx, Lang::En) => "Web server (nginx)",
            (Kind::Caddy, Lang::De) => "Webserver (Caddy)",
            (Kind::Caddy, Lang::En) => "Web server (Caddy)",
            (Kind::KamalApp, Lang::De) => "Kamal-App",
            (Kind::KamalApp, Lang::En) => "Kamal app",
            (Kind::DeployService, Lang::De) => "Deploy-Dienst",
            (Kind::DeployService, Lang::En) => "Deploy service",
            (Kind::Forgejo, Lang::De) => "Git (Forgejo)",
            (Kind::Forgejo, Lang::En) => "Git (Forgejo)",
            (Kind::Postgres, Lang::De) => "Datenbank (PostgreSQL)",
            (Kind::Postgres, Lang::En) => "Database (PostgreSQL)",
            (Kind::Docker, _) => "Docker",
        }
    }

    /// The names of the processes `ss -p` shows for this kind (only for kinds that run as a systemd service).
    fn processes(self) -> &'static [&'static str] {
        match self {
            Kind::Stalwart => &["stalwart-mail", "stalwart"],
            Kind::Nginx => &["nginx"],
            Kind::Caddy => &["caddy"],
            Kind::Forgejo => &["forgejo"],
            Kind::Postgres => &["postgres", "postmaster"],
            Kind::Docker => &["dockerd"],
            Kind::KamalApp | Kind::DeployService => &[],
        }
    }

    /// The fixed version commands of the product, tried in this order until one gives a version (empty: no version is read).
    /// Stalwart 1.0 installs its binary as `stalwart`, older releases as `stalwart-mail`.
    fn version_commands(self) -> &'static [(&'static str, &'static [&'static str])] {
        match self {
            Kind::Stalwart => &[
                ("stalwart", &["--version"]),
                ("stalwart-mail", &["--version"]),
            ],
            Kind::Nginx => &[("nginx", &["-v"])],
            Kind::Caddy => &[("caddy", &["version"])],
            Kind::Forgejo => &[("forgejo", &["--version"])],
            // `psql --version` would be the version of the client, not of the running server: no version is read
            Kind::Postgres => &[],
            Kind::Docker => &[("docker", &["--version"])],
            Kind::KamalApp | Kind::DeployService => &[],
        }
    }
}

/// How a service is doing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Running,
    Stopped,
    Failed,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Running => "running",
            State::Stopped => "stopped",
            State::Failed => "failed",
        }
    }

    fn label(self, lang: Lang) -> &'static str {
        match (self, lang) {
            (State::Running, Lang::De) => "läuft",
            (State::Running, Lang::En) => "running",
            (State::Stopped, Lang::De) => "gestoppt",
            (State::Stopped, Lang::En) => "stopped",
            (State::Failed, Lang::De) => "fehlerhaft",
            (State::Failed, Lang::En) => "failed",
        }
    }
}

/// Whether a port is open only on this machine or beyond it. `Local` sorts before `Public`, and a port that has both is `Public`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Scope {
    Local,
    Public,
}

impl Scope {
    pub fn as_str(self) -> &'static str {
        match self {
            Scope::Local => "local",
            Scope::Public => "public",
        }
    }

    fn label(self, lang: Lang) -> &'static str {
        match (self, lang) {
            (Scope::Local, Lang::De) => "nur lokal",
            (Scope::Local, Lang::En) => "local only",
            (Scope::Public, Lang::De) => "von außen offen",
            (Scope::Public, Lang::En) => "open to the outside",
        }
    }
}

/// One service that was recognised.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub kind: Kind,
    /// Stable from run to run: `systemd:<unit>`, `container:<name>` or `kamal:<service>:<role>[:<destination>]`.
    pub id: String,
    pub name: String,
    pub version: Option<String>,
    pub state: State,
    pub units: Vec<String>,
    pub ports: BTreeMap<u16, Scope>,
    /// A single container made only a few minutes ago, maybe one that is gone again in a moment. It is listed here, but the daemon
    /// does not tell Wave about it until it is older.
    pub brief: bool,
}

/// Something that could not be read: never "nothing there". English for the JSON, German for the screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gap {
    pub what: &'static str,
    pub what_de: &'static str,
    pub reason: Cow<'static, str>,
    pub reason_de: Cow<'static, str>,
    pub needs: &'static str,
    pub needs_de: &'static str,
}

/// What one run found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub items: Vec<Item>,
    pub gaps: Vec<Gap>,
    /// Whether the list of systemd units could be read at all.
    pub systemd_read: bool,
}

// ---------------------------------------------------------------- what the machine says, checked

/// A name from the machine that is plain enough to be printed and compared: letters, digits and `. _ -` (and `@` when `at`).
fn plain(s: &str, max: usize, at: bool) -> bool {
    !s.is_empty()
        && s.len() <= max
        && s.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') || (at && c == '@'))
}

/// An image name as docker prints it, without its registry host and without a digest. `None` when it is not plain enough to print.
fn image_without_registry(image: &str) -> Option<String> {
    let no_digest = image.split('@').next().unwrap_or("");
    let rest = match no_digest.split_once('/') {
        // the first part is a registry host when it has a dot or a port, or is `localhost`
        Some((first, rest))
            if first.contains('.') || first.contains(':') || first == "localhost" =>
        {
            rest
        }
        _ => no_digest,
    };
    let ok = !rest.is_empty()
        && rest.len() <= 200
        && !rest.contains("//")
        && !rest.contains("..")
        && !rest.starts_with(['/', ':', '.', '-'])
        && rest
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/' | ':' | '+'));
    ok.then(|| rest.to_owned())
}

/// The last path part of an image without its tag: `forgejo/forgejo:7` is `forgejo`.
fn image_base(image: &str) -> &str {
    let repo = image.split(':').next().unwrap_or("");
    repo.rsplit('/').next().unwrap_or("")
}

/// The first thing in `text` that looks like a version (`1.24.0`, `v2.7.6` gives `2.7.6`): digits with at least one dot.
fn parse_version(text: &str) -> Option<String> {
    text.lines().take(3).find_map(|line| {
        line.split(|c: char| c.is_whitespace() || c == '/' || c == ',' || c == '(' || c == ')')
            .find_map(|tok| {
                let tok = tok.strip_prefix('v').unwrap_or(tok);
                let v: String = tok
                    .chars()
                    .take_while(|c| {
                        c.is_ascii_alphanumeric() || matches!(c, '.' | '+' | '-' | '~' | '_')
                    })
                    .collect();
                let mut parts = v.split('.');
                let first = parts.next()?;
                let ok = !first.is_empty()
                    && first.chars().all(|c| c.is_ascii_digit())
                    && parts.clone().count() >= 1
                    && v.len() <= 40
                    && v.ends_with(|c: char| c.is_ascii_alphanumeric());
                ok.then_some(v)
            })
    })
}

// ---------------------------------------------------------------- systemd

struct Unit {
    name: String,
    state: State,
}

/// The kind a unit name stands for. Everything else is ignored.
fn unit_kind(name: &str) -> Option<Kind> {
    match name {
        "stalwart-mail.service" | "stalwart.service" => Some(Kind::Stalwart),
        "nginx.service" => Some(Kind::Nginx),
        "caddy.service" => Some(Kind::Caddy),
        "forgejo.service" => Some(Kind::Forgejo),
        "docker.service" => Some(Kind::Docker),
        "postgresql.service" => Some(Kind::Postgres),
        n if n
            .strip_prefix("postgresql@")
            .and_then(|r| r.strip_suffix(".service"))
            .is_some_and(|cluster| plain(cluster, 60, false)) =>
        {
            Some(Kind::Postgres)
        }
        _ => None,
    }
}

/// The units from `systemctl list-units --type=service --all`: name, and the state the columns say. `None` when systemctl gave nothing usable.
/// A unit name from the machine as far as it is needed to compare it: printable ASCII without spaces (systemd escapes such as `\x2d`
/// are fine). Only names that match a fixed rule are ever printed, and those are plain.
fn unit_token(s: &str) -> bool {
    !s.is_empty() && s.len() <= 200 && s.chars().all(|c| c.is_ascii_graphic())
}

fn read_units(p: &dyn Probe) -> Option<(Vec<Unit>, usize)> {
    let out = p.run(
        "systemctl",
        &[
            "list-units",
            "--type=service",
            "--all",
            "--no-legend",
            "--plain",
        ],
    )?;
    let mut units = Vec::new();
    // lines that are not about a service at all (an error text), and rows about a service that could not be read
    let mut odd = false;
    let mut dropped = 0usize;
    for l in out.lines().filter(|l| !l.trim().is_empty()) {
        // old systemd prints a bullet in front even with --plain
        let cols: Vec<&str> = l
            .split_whitespace()
            .filter(|t| !matches!(*t, "●" | "*"))
            .collect();
        if !cols.first().is_some_and(|n| n.ends_with(".service")) {
            odd = true;
            continue;
        }
        let (Some(name), Some(load), Some(active), Some(sub)) =
            (cols.first(), cols.get(1), cols.get(2), cols.get(3))
        else {
            dropped += 1;
            continue;
        };
        if !unit_token(name) {
            dropped += 1;
            continue;
        }
        if *load == "not-found" {
            continue;
        }
        let state = match (*active, *sub) {
            ("failed", _) | (_, "auto-restart") => State::Failed,
            ("active" | "reloading", _) => State::Running,
            _ => State::Stopped,
        };
        units.push(Unit {
            name: (*name).to_owned(),
            state,
        });
    }
    // an error text is not a list
    (!(odd && units.is_empty() && dropped == 0)).then_some((units, dropped))
}

/// The installed service files that are not loaded right now (a stopped service often is not loaded). `None` when they could not be read.
fn read_unit_files(p: &dyn Probe) -> Option<Vec<String>> {
    let out = p.run(
        "systemctl",
        &[
            "list-unit-files",
            "--type=service",
            "--no-legend",
            "--plain",
        ],
    )?;
    let mut names = Vec::new();
    let mut odd = false;
    for l in out.lines().filter(|l| !l.trim().is_empty()) {
        let mut cols = l.split_whitespace().filter(|t| !matches!(*t, "●" | "*"));
        let (Some(name), Some(state)) = (cols.next(), cols.next()) else {
            odd = true;
            continue;
        };
        if !name.ends_with(".service") {
            odd = true;
            continue;
        }
        if state != "masked" && !name.contains("@.") && unit_token(name) {
            names.push(name.to_owned());
        }
    }
    // an error text is not a list
    (!(odd && names.is_empty())).then_some(names)
}

// ---------------------------------------------------------------- ports

struct Listener {
    port: u16,
    scope: Scope,
    processes: Vec<String>,
}

fn is_loopback(addr: &str) -> bool {
    let a = addr.trim_matches(['[', ']']);
    let a = a.split('%').next().unwrap_or(a);
    let a = a.strip_prefix("::ffff:").unwrap_or(a);
    a == "::1" || a == "localhost" || a.starts_with("127.")
}

/// The rows of `ss -ltn[p]H`: `LISTEN 0 4096 127.0.0.1:2019 0.0.0.0:* users:(("caddy",pid=1,fd=7))`. Only loopback is `local`: any other
/// address, a private one too, counts as `public` (what the firewall lets through is not seen here).
fn parse_listeners(text: &str) -> Vec<Listener> {
    text.lines()
        .filter_map(|l| {
            let cols: Vec<&str> = l.split_whitespace().collect();
            if cols.first() != Some(&"LISTEN") {
                return None;
            }
            let (addr, port) = cols.get(3)?.rsplit_once(':')?;
            let processes = l
                .find("users:(")
                .map(|at| {
                    l[at..]
                        .split("(\"")
                        .skip(1)
                        .filter_map(|s| s.split('"').next())
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            Some(Listener {
                port: port.parse().ok()?,
                scope: if is_loopback(addr) {
                    Scope::Local
                } else {
                    Scope::Public
                },
                processes,
            })
        })
        .collect()
}

// ---------------------------------------------------------------- docker

/// The one template of `docker ps -a --format`: name, image, state, the six labels and the age. A constant: nothing of the machine is in it.
const DOCKER_FORMAT: &str = "{{.Names}}\\t{{.Image}}\\t{{.State}}\\t{{.Label \"service\"}}\\t{{.Label \"role\"}}\\t{{.Label \"destination\"}}\\t{{.Label \"com.docker.compose.project\"}}\\t{{.Label \"com.docker.compose.service\"}}\\t{{.RunningFor}}";

struct Container {
    name: String,
    /// Without the registry host.
    image: String,
    state: State,
    service: String,
    role: String,
    destination: String,
    compose_project: String,
    compose_service: String,
    young: bool,
}

/// Made less than ten minutes ago, read from what docker prints for `.RunningFor` ("3 seconds ago", "About a minute ago",
/// "9 minutes ago"). Anything else counts as older: when in doubt the container is reported.
fn is_young(age: &str) -> bool {
    let Some(age) = age.trim().strip_suffix(" ago") else {
        return false;
    };
    match age.split_once(' ') {
        Some((_, "second" | "seconds")) | Some(("Less", "than a second")) => true,
        Some(("About", "a minute")) => true,
        Some((n, "minute" | "minutes")) => n.parse::<u32>().is_ok_and(|n| n < 10),
        _ => false,
    }
}

fn container_state(s: &str) -> State {
    match s {
        "running" => State::Running,
        "restarting" | "dead" => State::Failed,
        _ => State::Stopped,
    }
}

/// The rows of `docker ps -a --format`. A row that is not nine tab separated fields, or whose name or image is not plain, is left out.
/// Labels that are not plain are read as empty (so such a container is never taken for a Kamal app); both are counted.
///
/// Returns the containers and how many rows (or labels) could not be read: the caller says so under `not_collected`.
fn parse_containers(text: &str) -> (Vec<Container>, usize) {
    let mut dropped = 0usize;
    let mut out = Vec::new();
    for l in text.lines().filter(|l| !l.trim().is_empty()) {
        let f: Vec<&str> = l.split('\t').collect();
        if f.len() != 9 || !plain(f[0], 128, false) {
            dropped += 1;
            continue;
        }
        let Some(image) = image_without_registry(f[1]) else {
            dropped += 1;
            continue;
        };
        let mut bad_label = false;
        let mut label = |s: &str| {
            if s.is_empty() || plain(s, 63, false) {
                s.to_owned()
            } else {
                bad_label = true;
                String::new()
            }
        };
        let (service, role, destination) = (label(f[3]), label(f[4]), label(f[5]));
        let (compose_project, compose_service) = (label(f[6]), label(f[7]));
        if bad_label {
            dropped += 1;
        }
        out.push(Container {
            name: f[0].to_owned(),
            image,
            state: container_state(f[2]),
            service,
            role,
            destination,
            compose_project,
            compose_service,
            young: is_young(f[8]),
        });
    }
    (out, dropped)
}

/// The container image kinds: the last part of the image name decides (`forgejo/forgejo:7` is Forgejo).
fn image_kind(image: &str) -> Option<Kind> {
    match image_base(image) {
        "forgejo" | "forgejo-rootless" => Some(Kind::Forgejo),
        "postgres" | "postgresql" | "postgis" | "pgvector" => Some(Kind::Postgres),
        _ => None,
    }
}

fn is_proxy(c: &Container) -> bool {
    c.name == "kamal-proxy" || image_base(&c.image) == "kamal-proxy"
}

fn best_of(a: State, b: State) -> State {
    // running beats failed beats stopped: a rolling deploy has the old and the new container side by side
    let rank = |s: State| match s {
        State::Running => 2,
        State::Failed => 1,
        State::Stopped => 0,
    };
    if rank(b) > rank(a) { b } else { a }
}

fn container_items(containers: &[Container]) -> Vec<Item> {
    let kamal_here = containers.iter().any(is_proxy);
    let mut items: BTreeMap<String, Item> = BTreeMap::new();
    for c in containers {
        let unit = format!("container:{}", c.name);
        let compose = (!c.compose_project.is_empty() && !c.compose_service.is_empty())
            .then(|| format!("compose:{}/{}", c.compose_project, c.compose_service));
        if kamal_here && !is_proxy(c) && !c.service.is_empty() && !c.role.is_empty() {
            let mut id = format!("kamal:{}:{}", c.service, c.role);
            if !c.destination.is_empty() {
                id = format!("{id}:{}", c.destination);
            }
            let item = items.entry(id.clone()).or_insert_with(|| Item {
                kind: Kind::KamalApp,
                id,
                name: c.service.clone(),
                version: None,
                state: c.state,
                units: Vec::new(),
                ports: BTreeMap::new(),
                brief: false,
            });
            item.state = best_of(item.state, c.state);
            item.units.push(unit);
            continue;
        }
        let Some(kind) = image_kind(&c.image) else {
            continue;
        };
        let id = format!("container:{}", c.name);
        let mut units = vec![unit];
        units.extend(compose);
        items.insert(
            id.clone(),
            Item {
                kind,
                id,
                name: c.image.clone(),
                version: None,
                state: c.state,
                units,
                ports: BTreeMap::new(),
                brief: c.young,
            },
        );
    }
    let mut out: Vec<Item> = items.into_values().collect();
    for i in &mut out {
        i.units.sort();
        i.units.dedup();
    }
    out
}

/// Why `docker ps` gave nothing: no right on the socket, or something else. The words are fixed; nothing the command printed is repeated.
fn docker_gap(ran: Option<&crate::doctor::Ran>) -> Gap {
    match ran {
        Some(r) if r.stderr.to_ascii_lowercase().contains("permission denied") => Gap {
            what: "docker",
            what_de: "Docker",
            reason: "no access to the Docker socket".into(),
            reason_de: "kein Zugriff auf den Docker-Socket".into(),
            needs: "root or docker group",
            needs_de: "root oder die Gruppe docker",
        },
        Some(_) => Gap {
            what: "docker",
            what_de: "Docker",
            reason: "docker ps did not succeed".into(),
            reason_de: "docker ps ist nicht gelungen".into(),
            needs: "a running Docker daemon that this user may reach (root or docker group)",
            needs_de: "ein laufender Docker-Dienst, den dieser Benutzer erreicht (root oder Gruppe docker)",
        },
        None => Gap {
            what: "docker",
            what_de: "Docker",
            reason: "docker did not run".into(),
            reason_de: "docker lief nicht".into(),
            needs: "the docker command on the PATH",
            needs_de: "der Befehl docker im PATH",
        },
    }
}

// ---------------------------------------------------------------- the run

/// Looks at this machine through `p` and says what runs on it. Read only.
pub fn collect(p: &dyn Probe) -> Report {
    let root = p.read("/proc/self/status").as_deref().and_then(parse_euid) == Some(0);
    let mut report = Report::default();

    // systemd: the units that are loaded, then the installed ones that are not loaded (those are stopped)
    let Some((mut units, dropped_units)) = read_units(p) else {
        report.gaps.push(Gap {
            what: "systemd units",
            what_de: "systemd-Dienste",
            reason: "systemctl did not run or gave no list (no systemd?)".into(),
            reason_de: "systemctl lief nicht oder gab keine Liste (kein systemd?)".into(),
            needs: "systemd",
            needs_de: "systemd",
        });
        return report;
    };
    report.systemd_read = true;
    if dropped_units > 0 {
        report.gaps.push(Gap {
            what: "units",
            what_de: "systemd-Dienste",
            reason: format!("{dropped_units} unit rows could not be read").into(),
            reason_de: format!(
                "{dropped_units} Zeilen der Dienstliste konnten nicht gelesen werden"
            )
            .into(),
            needs: "a look at the output of systemctl list-units",
            needs_de: "ein Blick in die Ausgabe von systemctl list-units",
        });
    }
    match read_unit_files(p) {
        Some(files) => {
            let known: BTreeSet<String> = units.iter().map(|u| u.name.clone()).collect();
            units.extend(
                files
                    .into_iter()
                    .filter(|f| !known.contains(f))
                    .map(|name| Unit {
                        name,
                        state: State::Stopped,
                    }),
            );
        }
        None => report.gaps.push(Gap {
            what: "installed but stopped services",
            what_de: "installierte, aber gestoppte Dienste",
            reason: "systemctl list-unit-files gave no list".into(),
            reason_de: "systemctl list-unit-files gab keine Liste".into(),
            needs: "systemd",
            needs_de: "systemd",
        }),
    }
    let has_cluster = units.iter().any(|u| u.name.starts_with("postgresql@"));
    let mut items: BTreeMap<String, Item> = BTreeMap::new();
    for u in &units {
        let Some(kind) = unit_kind(&u.name) else {
            continue;
        };
        // the plain `postgresql.service` of Debian only starts the clusters: it is not a database of its own
        if u.name == "postgresql.service" && has_cluster {
            continue;
        }
        let id = format!("systemd:{}", u.name);
        items.insert(
            id.clone(),
            Item {
                kind,
                id,
                name: u
                    .name
                    .strip_suffix(".service")
                    .unwrap_or(&u.name)
                    .to_owned(),
                version: None,
                state: u.state,
                units: vec![u.name.clone()],
                ports: BTreeMap::new(),
                brief: false,
            },
        );
    }

    // versions: one fixed command per kind that is here
    let kinds_here: BTreeSet<Kind> = items.values().map(|i| i.kind).collect();
    let versions: BTreeMap<Kind, String> = kinds_here
        .iter()
        .filter_map(|k| {
            k.version_commands()
                .iter()
                .find_map(|(cmd, args)| parse_version(&p.run(cmd, args)?))
                .map(|v| (*k, v))
        })
        .collect();
    for i in items.values_mut() {
        i.version = versions.get(&i.kind).cloned();
    }

    // docker: only when the Docker service is here, and only with the one fixed command
    let docker_runs = items
        .values()
        .any(|i| i.kind == Kind::Docker && i.state == State::Running);
    if docker_runs {
        let ran = p.run_checked("docker", &["ps", "-a", "--format", DOCKER_FORMAT]);
        match ran.as_ref().filter(|r| r.code == Some(0)) {
            Some(r) => {
                let (containers, dropped) = parse_containers(&r.stdout);
                if dropped > 0 && !containers.is_empty() {
                    // some rows, or labels of rows, were not plain enough to be read: they are not "not there"
                    report.gaps.push(Gap {
                        what: "containers",
                        what_de: "Container",
                        reason: format!("{dropped} container rows or labels could not be read").into(),
                        reason_de: format!(
                            "{dropped} Zeilen oder Labels der Containerliste konnten nicht gelesen werden"
                        )
                        .into(),
                        needs: "a look at the output of docker ps",
                        needs_de: "ein Blick in die Ausgabe von docker ps",
                    });
                }
                if containers.is_empty() && !r.stdout.trim().is_empty() {
                    // there was output, but none of it was a row we know: that is not "no containers"
                    report.gaps.push(Gap {
                        what: "docker",
                        what_de: "Docker",
                        reason: "unexpected output from docker ps".into(),
                        reason_de: "unerwartete Ausgabe von docker ps".into(),
                        needs: "a docker that understands --format with tabs",
                        needs_de: "ein Docker, das --format mit Tabulatoren versteht",
                    });
                }
                let found = container_items(&containers);
                if !found.is_empty() {
                    report.gaps.push(Gap {
                        what: "ports of containers",
                        what_de: "Ports der Container",
                        reason: "the fixed docker ps template reads only name, image, state and labels".into(),
                        reason_de: "die feste Vorlage von docker ps liest nur Name, Image, Zustand und Labels".into(),
                        needs: "nothing: not read on purpose",
                        needs_de: "nichts: absichtlich nicht gelesen",
                    });
                }
                for i in found {
                    items.insert(i.id.clone(), i);
                }
            }
            None => report.gaps.push(docker_gap(ran.as_ref())),
        }
    }

    // ports: which systemd service holds which port
    let listing = p.run("ss", &[if root { "-ltnpH" } else { "-ltnH" }]);
    let systemd_items = items
        .values()
        .filter(|i| i.id.starts_with("systemd:"))
        .count();
    // an error text (no right, no such option) is not an empty list of ports
    let listing = listing.filter(|t| {
        let ok = t.trim().is_empty() || !parse_listeners(t).is_empty();
        if !ok {
            report.gaps.push(Gap {
                what: "listening ports",
                what_de: "lauschende Ports",
                reason: "unexpected output from ss".into(),
                reason_de: "unerwartete Ausgabe von ss".into(),
                needs: "a working ss command (iproute2)",
                needs_de: "ein funktionierender Befehl ss (iproute2)",
            });
        }
        ok
    });
    let ss_failed_shown = report.gaps.iter().any(|g| g.what == "listening ports");
    match &listing {
        None if ss_failed_shown => {}
        None => report.gaps.push(Gap {
            what: "listening ports",
            what_de: "lauschende Ports",
            reason: "ss did not run".into(),
            reason_de: "ss lief nicht".into(),
            needs: "the ss command (iproute2)",
            needs_de: "der Befehl ss (iproute2)",
        }),
        Some(_) if !root && systemd_items > 0 => report.gaps.push(Gap {
            what: "ports of services",
            what_de: "Ports der Dienste",
            reason: "ss cannot name the process behind a port without root".into(),
            reason_de: "ss nennt ohne root nicht den Prozess hinter einem Port".into(),
            needs: "root",
            needs_de: "root",
        }),
        Some(_) => {}
    }
    if let (true, Some(text)) = (root, &listing) {
        let listeners = parse_listeners(text);
        let mut ambiguous: BTreeSet<Kind> = BTreeSet::new();
        for kind in kinds_here
            .iter()
            .copied()
            .filter(|k| !k.processes().is_empty())
        {
            let running: Vec<String> = items
                .values()
                .filter(|i| {
                    i.kind == kind && i.state == State::Running && i.id.starts_with("systemd:")
                })
                .map(|i| i.id.clone())
                .collect();
            if running.is_empty() {
                continue;
            }
            // two instances of one kind (two database clusters) share one process name: the port cannot be told apart
            if running.len() > 1 {
                ambiguous.insert(kind);
                continue;
            }
            let mut ports: BTreeMap<u16, Scope> = BTreeMap::new();
            for l in listeners.iter().filter(|l| {
                l.processes
                    .iter()
                    .any(|n| kind.processes().contains(&n.as_str()))
            }) {
                let e = ports.entry(l.port).or_insert(l.scope);
                *e = (*e).max(l.scope);
            }
            if let Some(i) = items.get_mut(&running[0]) {
                i.ports = ports;
            }
        }
        if !ambiguous.is_empty() {
            report.gaps.push(Gap {
                what: "ports of services",
                what_de: "Ports der Dienste",
                reason: "more than one running instance of the same product: the process name does not tell them apart".into(),
                reason_de: "mehrere laufende Instanzen desselben Produkts: Der Prozessname unterscheidet sie nicht".into(),
                needs: "nothing: not told apart on purpose",
                needs_de: "nichts: absichtlich nicht unterschieden",
            });
        }
    }

    report.items = items.into_values().collect();
    // a fixed size: a host with thousands of containers does not make a huge reply, and the cut is said
    if report.items.len() > MAX_ITEMS {
        report.items.truncate(MAX_ITEMS);
        report.gaps.push(Gap {
            what: "services",
            what_de: "Dienste",
            reason: format!("more than {MAX_ITEMS} services were found: the rest is not listed")
                .into(),
            reason_de: format!(
                "mehr als {MAX_ITEMS} Dienste gefunden: der Rest steht nicht in der Liste"
            )
            .into(),
            needs: "nothing: cut on purpose",
            needs_de: "nichts: absichtlich gekürzt",
        });
    }
    if report.items.iter().any(|i| i.units.len() > MAX_UNITS) {
        for i in &mut report.items {
            i.units.truncate(MAX_UNITS);
        }
        report.gaps.push(Gap {
            what: "units of services",
            what_de: "Einheiten der Dienste",
            reason: format!("some services have more than {MAX_UNITS} units: the rest is not listed")
                .into(),
            reason_de: format!(
                "einige Dienste haben mehr als {MAX_UNITS} Einheiten: der Rest steht nicht in der Liste"
            )
            .into(),
            needs: "nothing: cut on purpose",
            needs_de: "nichts: absichtlich gekürzt",
        });
    }
    report
}

/// 1 when not even the units could be listed (nothing was learned); 0 otherwise, also when parts could not be read: that is said in
/// `not_collected`, not by the exit code (as in `server logs`).
pub fn exit_code(r: &Report) -> u8 {
    u8::from(!r.systemd_read)
}

// ---------------------------------------------------------------- output

/// The report as one JSON value: [`SCHEMA`]. Exactly these keys: `schema`, `ts`, `items`, `not_collected`.
pub fn to_json(now: u64, r: &Report) -> Value {
    let items: Vec<Value> = r
        .items
        .iter()
        .map(|i| {
            json!({
                "kind": i.kind.as_str(),
                "id": i.id,
                "name": i.name,
                "version": i.version,
                "state": i.state.as_str(),
                "units": i.units,
                "ports": i.ports.iter().map(|(port, scope)| json!({ "port": port, "scope": scope.as_str() })).collect::<Vec<_>>(),
            })
        })
        .collect();
    let gaps: Vec<Value> = r
        .gaps
        .iter()
        .map(|g| json!({ "what": g.what, "reason": g.reason, "needs": g.needs }))
        .collect();
    json!({
        "schema": SCHEMA,
        "ts": now,
        "items": items,
        "not_collected": gaps,
    })
}

/// Plain text for people, in German or English.
pub fn to_text(r: &Report, lang: Lang) -> String {
    let mut out = format!(
        "{}\n{}\n\n",
        lang.pick("Dienste auf diesem Server", "Services on this server"),
        lang.pick(
            "Es wird nur gelesen: Dieser Befehl startet, stoppt und ändert nichts.",
            "Read only: this command starts, stops and changes nothing."
        )
    );
    if r.items.is_empty() {
        out.push_str(&if r.gaps.is_empty() {
            lang.pick(
                "Keiner der bekannten Dienste wurde gefunden (gesucht wird nach Stalwart, nginx, Caddy, Kamal-Apps, Forgejo, PostgreSQL und Docker).\n",
                "None of the known services was found (looked for: Stalwart, nginx, Caddy, Kamal apps, Forgejo, PostgreSQL and Docker).\n",
            )
            .to_owned()
        } else {
            lang.pick(
                "Es wurde nichts erkannt, aber nicht alles war lesbar (siehe unten): Das heißt nicht, dass nichts läuft.\n",
                "Nothing was recognised, but not everything could be read (see below): that does not mean nothing runs.\n",
            )
            .to_owned()
        });
    }
    for i in &r.items {
        let version = i
            .version
            .as_deref()
            .map(|v| format!(" {v}"))
            .unwrap_or_default();
        out.push_str(&format!(
            "  {:<24} {}{}  [{}]\n",
            i.kind.label(lang),
            i.name,
            version,
            i.state.label(lang)
        ));
        out.push_str(&format!("      id: {}\n", i.id));
        if !i.ports.is_empty() {
            let ports: Vec<String> = i
                .ports
                .iter()
                .map(|(port, scope)| format!("{port} ({})", scope.label(lang)))
                .collect();
            out.push_str(&format!(
                "      {}: {}\n",
                lang.pick("Ports", "Ports"),
                ports.join(", ")
            ));
        }
    }
    if !r.gaps.is_empty() {
        out.push_str(&format!(
            "\n{}\n",
            lang.pick("Nicht gelesen:", "Not collected:")
        ));
        for g in &r.gaps {
            out.push_str(&format!(
                "  {}: {} ({}: {})\n",
                lang.pick(g.what_de, g.what),
                lang.pick(&*g.reason_de, &*g.reason),
                lang.pick("nötig", "needs"),
                lang.pick(g.needs_de, g.needs)
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doctor::Ran;
    use std::collections::HashMap;
    use std::time::Duration;

    const NOW: u64 = 1_800_000_000;
    const UNITS: &str = "systemctl list-units --type=service --all --no-legend --plain";
    const FILES: &str = "systemctl list-unit-files --type=service --no-legend --plain";

    /// A made-up server. Commands are looked up as `cmd arg arg`; docker has its own answer.
    #[derive(Default)]
    struct Fake {
        files: HashMap<String, String>,
        cmds: HashMap<String, String>,
        docker: Option<Ran>,
        calls: std::sync::Mutex<Vec<String>>,
    }

    impl Fake {
        fn file(mut self, p: &str, t: &str) -> Self {
            self.files.insert(p.into(), t.into());
            self
        }
        fn cmd(mut self, c: &str, t: &str) -> Self {
            self.cmds.insert(c.into(), t.into());
            self
        }
        fn root(self) -> Self {
            self.file("/proc/self/status", "Name:\tstonewave\nUid:\t0\t0\t0\t0\n")
        }
        fn user(self) -> Self {
            self.file(
                "/proc/self/status",
                "Name:\tstonewave\nUid:\t1000\t1000\t1000\t1000\n",
            )
        }
        fn units(self, text: &str) -> Self {
            self.cmd(UNITS, text).cmd(FILES, "")
        }
        fn docker_says(mut self, stdout: &str) -> Self {
            self.docker = Some(Ran {
                code: Some(0),
                stdout: stdout.into(),
                stderr: String::new(),
            });
            self
        }
        fn docker_fails(mut self, stderr: &str) -> Self {
            self.docker = Some(Ran {
                code: Some(1),
                stdout: String::new(),
                stderr: stderr.into(),
            });
            self
        }
        fn asked(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl Probe for Fake {
        fn read(&self, path: &str) -> Option<String> {
            self.files.get(path).cloned()
        }
        fn exists(&self, path: &str) -> bool {
            self.files.contains_key(path)
        }
        fn run(&self, cmd: &str, args: &[&str]) -> Option<String> {
            let line = format!("{cmd} {}", args.join(" "));
            self.calls.lock().unwrap().push(line.clone());
            self.cmds.get(&line).cloned()
        }
        fn run_checked(&self, cmd: &str, args: &[&str]) -> Option<Ran> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("{cmd} {}", args.join(" ")));
            if cmd == "docker" {
                self.docker.clone()
            } else {
                None
            }
        }
        fn connect(&self, _: &str, _: u16) -> std::result::Result<Duration, String> {
            Err("not asked".into())
        }
        fn env(&self, _: &str) -> Option<String> {
            None
        }
    }

    fn unit_line(name: &str, active: &str, sub: &str) -> String {
        format!("{name} loaded {active} {sub} Example description\n")
    }

    fn item<'a>(r: &'a Report, id: &str) -> &'a Item {
        r.items.iter().find(|i| i.id == id).unwrap_or_else(|| {
            panic!(
                "no {id} in {:?}",
                r.items.iter().map(|i| &i.id).collect::<Vec<_>>()
            )
        })
    }

    fn ports_of(i: &Item) -> Vec<(u16, &'static str)> {
        i.ports.iter().map(|(p, s)| (*p, s.as_str())).collect()
    }

    const SS: &str = "ss -ltnpH";
    const SS_PLAIN: &str = "ss -ltnH";

    // ------------------------------------------------ one fake server per kind

    #[test]
    fn caddy_as_a_systemd_unit_with_its_version_and_ports() {
        let p = Fake::default()
            .root()
            .units(&unit_line("caddy.service", "active", "running"))
            .cmd("caddy version", "v2.7.6 h1:abcdef=\n")
            .cmd(
                SS,
                "LISTEN 0 4096 0.0.0.0:80 0.0.0.0:* users:((\"caddy\",pid=10,fd=7))\n\
                 LISTEN 0 4096 [::]:443 [::]:* users:((\"caddy\",pid=10,fd=8))\n\
                 LISTEN 0 4096 127.0.0.1:2019 0.0.0.0:* users:((\"caddy\",pid=10,fd=3))\n\
                 LISTEN 0 128 0.0.0.0:22 0.0.0.0:* users:((\"sshd\",pid=1,fd=3))\n",
            );
        let r = collect(&p);
        let c = item(&r, "systemd:caddy.service");
        assert_eq!(c.kind, Kind::Caddy);
        assert_eq!(c.name, "caddy");
        assert_eq!(c.version.as_deref(), Some("2.7.6"));
        assert_eq!(c.state, State::Running);
        assert_eq!(c.units, ["caddy.service"]);
        assert_eq!(
            ports_of(c),
            [(80, "public"), (443, "public"), (2019, "local")]
        );
        assert_eq!(r.items.len(), 1, "sshd is not a known service");
        assert!(r.gaps.is_empty(), "{:?}", r.gaps);
    }

    #[test]
    fn nginx_prints_its_version_on_stderr_and_a_failed_unit_is_failed() {
        let p = Fake::default()
            .user()
            .units(&unit_line("nginx.service", "failed", "failed"))
            .cmd("nginx -v", "nginx version: nginx/1.24.0 (Ubuntu)\n")
            .cmd(SS_PLAIN, "");
        let r = collect(&p);
        let n = item(&r, "systemd:nginx.service");
        assert_eq!(n.kind, Kind::Nginx);
        assert_eq!(n.version.as_deref(), Some("1.24.0"));
        assert_eq!(n.state, State::Failed);
    }

    #[test]
    fn stalwart_under_either_unit_name_and_stopped_services_from_the_unit_files() {
        let p = Fake::default()
            .user()
            .cmd(UNITS, "")
            .cmd(
                FILES,
                "stalwart-mail.service enabled enabled\nsomething-else.service enabled enabled\ngetty@.service enabled enabled\nmasked-one.service masked enabled\n",
            )
            .cmd("stalwart-mail --version", "stalwart-mail 0.9.4\n")
            .cmd(SS_PLAIN, "");
        let r = collect(&p);
        let s = item(&r, "systemd:stalwart-mail.service");
        assert_eq!(s.kind, Kind::Stalwart);
        assert_eq!(s.state, State::Stopped);
        assert_eq!(s.version.as_deref(), Some("0.9.4"));
        assert_eq!(r.items.len(), 1);
    }

    #[test]
    fn forgejo_and_postgres_as_systemd_units_and_the_debian_wrapper_is_not_a_database() {
        let units = [
            unit_line("forgejo.service", "active", "running"),
            unit_line("postgresql.service", "active", "exited"),
            unit_line("postgresql@16-main.service", "active", "running"),
        ]
        .concat();
        let p = Fake::default()
            .root()
            .units(&units)
            .cmd(
                "forgejo --version",
                "Forgejo version 7.0.3+gitea-1.22.0 (release name 7.0.3)\n",
            )
            .cmd("psql --version", "psql (PostgreSQL) 16.2 (Ubuntu 16.2-1)\n")
            .cmd(
                SS,
                "LISTEN 0 4096 127.0.0.1:3000 0.0.0.0:* users:((\"forgejo\",pid=5,fd=3))\n\
                 LISTEN 0 200 127.0.0.1:5432 0.0.0.0:* users:((\"postgres\",pid=6,fd=5))\n",
            );
        let r = collect(&p);
        assert_eq!(r.items.len(), 2, "{:?}", r.items);
        let f = item(&r, "systemd:forgejo.service");
        assert_eq!(f.version.as_deref(), Some("7.0.3+gitea-1.22.0"));
        assert_eq!(ports_of(f), [(3000, "local")]);
        let db = item(&r, "systemd:postgresql@16-main.service");
        assert_eq!(db.kind, Kind::Postgres);
        // `psql --version` is the client, not the server: no version for a database
        assert_eq!(db.version, None);
        assert_eq!(ports_of(db), [(5432, "local")]);
    }

    #[test]
    fn postgres_without_clusters_is_the_plain_unit_of_other_distributions() {
        let p = Fake::default()
            .user()
            .units(&unit_line("postgresql.service", "active", "running"))
            .cmd(SS_PLAIN, "");
        let r = collect(&p);
        assert_eq!(item(&r, "systemd:postgresql.service").kind, Kind::Postgres);
    }

    // ------------------------------------------------ docker

    fn row(name: &str, image: &str, state: &str, labels: [&str; 5]) -> String {
        format!(
            "{name}\t{image}\t{state}\t{}\t{}\t{}\t{}\t{}\t3 weeks ago\n",
            labels[0], labels[1], labels[2], labels[3], labels[4]
        )
    }

    fn docker_server() -> Fake {
        Fake::default()
            .root()
            .units(&unit_line("docker.service", "active", "running"))
            .cmd("docker --version", "Docker version 26.1.0, build deadbee\n")
            .cmd(
                SS,
                "LISTEN 0 4096 127.0.0.1:2375 0.0.0.0:* users:((\"dockerd\",pid=2,fd=4))\n",
            )
    }

    #[test]
    fn only_a_single_container_made_a_moment_ago_is_marked_brief() {
        for young in [
            "Less than a second ago",
            "1 second ago",
            "45 seconds ago",
            "About a minute ago",
            "9 minutes ago",
        ] {
            assert!(is_young(young), "{young}");
        }
        for old in [
            "10 minutes ago",
            "59 minutes ago",
            "About an hour ago",
            "3 weeks ago",
            "",
            "soon",
        ] {
            assert!(!is_young(old), "{old}");
        }
        let fresh = |line: String| line.replace("3 weeks ago", "2 minutes ago");
        let out = [
            fresh(row("job", "postgres:16", "running", ["", "", "", "", ""])),
            row("db", "postgres:16", "running", ["", "", "", "", ""]),
            fresh(row(
                "kamal-proxy",
                "basecamp/kamal-proxy:v0.8",
                "running",
                ["", "", "", "", ""],
            )),
            fresh(row(
                "app-web-abc",
                "example/app:abc",
                "running",
                ["app", "web", "", "", ""],
            )),
        ]
        .concat();
        let r = collect(&docker_server().docker_says(&out));
        assert!(item(&r, "container:job").brief);
        assert!(!item(&r, "container:db").brief);
        // a Kamal app is a service of its own kind, however new its containers are
        assert!(!item(&r, "kamal:app:web").brief);
    }

    #[test]
    fn docker_itself_and_the_template_is_fixed() {
        let p = docker_server().docker_says("");
        let r = collect(&p);
        let d = item(&r, "systemd:docker.service");
        assert_eq!(d.kind, Kind::Docker);
        assert_eq!(d.version.as_deref(), Some("26.1.0"));
        assert_eq!(ports_of(d), [(2375, "local")]);
        let asked = p.asked();
        let ps: Vec<&String> = asked
            .iter()
            .filter(|c| c.starts_with("docker ps"))
            .collect();
        assert_eq!(ps.len(), 1);
        for field in [
            "{{.Names}}",
            "{{.Image}}",
            "{{.State}}",
            "{{.Label \"service\"}}",
            "{{.Label \"role\"}}",
            "{{.Label \"destination\"}}",
            "{{.Label \"com.docker.compose.project\"}}",
            "{{.Label \"com.docker.compose.service\"}}",
            "{{.RunningFor}}",
        ] {
            assert!(ps[0].contains(field), "{field}");
        }
        assert_eq!(ps[0].matches("{{").count(), 9, "exactly nine fields");
        assert!(
            asked
                .iter()
                .all(|c| !c.contains("inspect") && !c.contains("exec") && !c.contains("logs")),
            "{asked:?}"
        );
    }

    #[test]
    fn forgejo_and_postgres_in_docker_with_the_image_without_its_registry() {
        let out = [
            row(
                "git-1",
                "registry.example.com/forgejo/forgejo:7",
                "running",
                ["", "", "", "gitstack", "server"],
            ),
            row(
                "db-1",
                "postgres:16-alpine",
                "exited",
                ["", "", "", "gitstack", "db"],
            ),
            row("cache-1", "redis:7", "running", ["", "", "", "", ""]),
        ]
        .concat();
        let r = collect(&docker_server().docker_says(&out));
        let git = item(&r, "container:git-1");
        assert_eq!(git.kind, Kind::Forgejo);
        assert_eq!(git.name, "forgejo/forgejo:7");
        assert_eq!(git.state, State::Running);
        assert_eq!(git.units, ["compose:gitstack/server", "container:git-1"]);
        let db = item(&r, "container:db-1");
        assert_eq!(db.kind, Kind::Postgres);
        assert_eq!(db.name, "postgres:16-alpine");
        assert_eq!(db.state, State::Stopped);
        assert!(
            r.items.iter().all(|i| i.id != "container:cache-1"),
            "unknown containers are ignored"
        );
        // the container ports are not read, and that is said
        assert!(r.gaps.iter().any(|g| g.what == "ports of containers"));
    }

    #[test]
    fn kamal_apps_are_found_by_the_proxy_and_the_labels_and_keep_one_id_across_deploys() {
        let first = [
            row(
                "kamal-proxy",
                "basecamp/kamal-proxy:v0.8",
                "running",
                ["", "", "", "", ""],
            ),
            row(
                "app-1-web-abc123",
                "ghcr.io/sam/app-1:abc123",
                "running",
                ["app-1", "web", "", "", ""],
            ),
            row(
                "app-1-worker-abc123",
                "ghcr.io/sam/app-1:abc123",
                "running",
                ["app-1", "worker", "staging", "", ""],
            ),
        ]
        .concat();
        let second = [
            row(
                "kamal-proxy",
                "basecamp/kamal-proxy:v0.8",
                "running",
                ["", "", "", "", ""],
            ),
            // a rolling deploy: the old container is still there, stopped, next to the new one
            row(
                "app-1-web-abc123",
                "ghcr.io/sam/app-1:abc123",
                "exited",
                ["app-1", "web", "", "", ""],
            ),
            row(
                "app-1-web-def456",
                "ghcr.io/sam/app-1:def456",
                "running",
                ["app-1", "web", "", "", ""],
            ),
            row(
                "app-1-worker-def456",
                "ghcr.io/sam/app-1:def456",
                "running",
                ["app-1", "worker", "staging", "", ""],
            ),
        ]
        .concat();
        let a = collect(&docker_server().docker_says(&first));
        let b = collect(&docker_server().docker_says(&second));
        let ids = |r: &Report| -> Vec<String> {
            r.items
                .iter()
                .filter(|i| i.kind == Kind::KamalApp)
                .map(|i| i.id.clone())
                .collect()
        };
        assert_eq!(ids(&a), ["kamal:app-1:web", "kamal:app-1:worker:staging"]);
        assert_eq!(ids(&a), ids(&b), "the ids do not change with the deploy");
        let web = item(&b, "kamal:app-1:web");
        assert_eq!(web.name, "app-1");
        assert_eq!(web.state, State::Running);
        assert_eq!(
            web.units,
            ["container:app-1-web-abc123", "container:app-1-web-def456"]
        );
        assert_eq!(web.version, None);
    }

    #[test]
    fn labels_without_the_kamal_proxy_do_not_make_a_kamal_app() {
        let out = row(
            "app-1-web-abc",
            "sam/app-1:abc",
            "running",
            ["app-1", "web", "", "", ""],
        );
        let r = collect(&docker_server().docker_says(&out));
        assert!(r.items.iter().all(|i| i.kind != Kind::KamalApp));
    }

    #[test]
    fn docker_without_access_is_not_collected_and_never_nothing_there() {
        for (stderr, reason) in [
            (
                "permission denied while trying to connect to the Docker daemon socket at unix:///var/run/docker.sock",
                "no access to the Docker socket",
            ),
            (
                "Cannot connect to the Docker daemon",
                "docker ps did not succeed",
            ),
        ] {
            let p = docker_server().user().docker_fails(stderr);
            let r = collect(&p);
            let g = r
                .gaps
                .iter()
                .find(|g| g.what == "docker")
                .expect("a gap for docker");
            assert_eq!(g.reason, reason);
            assert!(g.needs.contains("root"), "{}", g.needs);
            // nothing of the machine's own words is repeated
            assert!(!g.reason.contains("unix:"));
            // the Docker service itself is still listed
            assert_eq!(item(&r, "systemd:docker.service").kind, Kind::Docker);
        }
        // docker that does not run at all
        let r = collect(&docker_server());
        assert!(
            r.gaps
                .iter()
                .any(|g| g.what == "docker" && g.reason == "docker did not run")
        );
        // output that is no row is not "no containers"
        let r = collect(&docker_server().docker_says("some banner without tabs\n"));
        assert!(
            r.gaps
                .iter()
                .any(|g| g.reason == "unexpected output from docker ps")
        );
        // and a Docker that is not asked is not a gap: it is not here
        let r = collect(&Fake::default().root().units("").cmd(SS, ""));
        assert!(r.gaps.is_empty() && r.items.is_empty());
    }

    // ------------------------------------------------ combinations and rules

    fn mixed() -> Fake {
        let units = [
            unit_line("caddy.service", "active", "running"),
            unit_line("stalwart-mail.service", "active", "running"),
            unit_line("docker.service", "active", "running"),
            unit_line("cron.service", "active", "running"),
            unit_line("ssh.service", "active", "running"),
            "ghost.service not-found inactive dead Ghost\n".to_owned(),
        ]
        .concat();
        let out = [
            row(
                "kamal-proxy",
                "basecamp/kamal-proxy:v0.8",
                "running",
                ["", "", "", "", ""],
            ),
            row(
                "app-1-web-abc",
                "sam/app-1:abc",
                "running",
                ["app-1", "web", "", "", ""],
            ),
            row(
                "git-1",
                "forgejo/forgejo:7",
                "running",
                ["", "", "", "", ""],
            ),
        ]
        .concat();
        Fake::default()
            .root()
            .units(&units)
            .cmd("caddy version", "v2.7.6\n")
            .cmd("docker --version", "Docker version 26.1.0, build x\n")
            .cmd(
                SS,
                "LISTEN 0 4096 0.0.0.0:443 0.0.0.0:* users:((\"caddy\",pid=1,fd=7))\n\
                 LISTEN 0 4096 192.0.2.10:25 0.0.0.0:* users:((\"stalwart-mail\",pid=2,fd=7))\n\
                 LISTEN 0 4096 127.0.0.1:8080 0.0.0.0:* users:((\"stalwart-mail\",pid=2,fd=9))\n\
                 LISTEN 0 4096 0.0.0.0:8080 0.0.0.0:* users:((\"stalwart-mail\",pid=2,fd=10))\n",
            )
            .docker_says(&out)
    }

    #[test]
    fn a_mixed_server_lists_what_it_knows_and_ignores_the_rest() {
        let r = collect(&mixed());
        let ids: Vec<&str> = r.items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "container:git-1",
                "kamal:app-1:web",
                "systemd:caddy.service",
                "systemd:docker.service",
                "systemd:stalwart-mail.service",
            ]
        );
        // a port that listens on loopback and beyond is public; a private address is not loopback either
        assert_eq!(
            ports_of(item(&r, "systemd:stalwart-mail.service")),
            [(25, "public"), (8080, "public")]
        );
        assert_eq!(
            ports_of(item(&r, "systemd:caddy.service")),
            [(443, "public")]
        );
    }

    #[test]
    fn ids_are_the_same_from_run_to_run() {
        let a = to_json(NOW, &collect(&mixed()));
        let b = to_json(NOW + 60, &collect(&mixed()));
        let ids = |v: &Value| -> Vec<String> {
            v["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| i["id"].as_str().unwrap().to_owned())
                .collect()
        };
        assert_eq!(ids(&a), ids(&b));
        assert_eq!(a["items"], b["items"]);
    }

    #[test]
    fn without_root_the_ports_are_said_to_be_not_collected_and_ss_gets_no_p() {
        let p = Fake::default()
            .user()
            .units(&unit_line("caddy.service", "active", "running"))
            .cmd(SS_PLAIN, "LISTEN 0 4096 0.0.0.0:443 0.0.0.0:*\n");
        let r = collect(&p);
        let c = item(&r, "systemd:caddy.service");
        assert!(c.ports.is_empty());
        let g = r
            .gaps
            .iter()
            .find(|g| g.what == "ports of services")
            .expect("a gap");
        assert_eq!(g.needs, "root");
        assert!(
            p.asked().iter().all(|c| !c.starts_with("ss -ltnp")),
            "{:?}",
            p.asked()
        );
        assert!(p.asked().contains(&SS_PLAIN.to_owned()));
    }

    #[test]
    fn two_running_clusters_are_not_given_ports_they_cannot_be_told_apart_by() {
        let units = [
            unit_line("postgresql@15-main.service", "active", "running"),
            unit_line("postgresql@16-main.service", "active", "running"),
        ]
        .concat();
        let p = Fake::default().root().units(&units).cmd(
            SS,
            "LISTEN 0 200 127.0.0.1:5432 0.0.0.0:* users:((\"postgres\",pid=6,fd=5))\n",
        );
        let r = collect(&p);
        assert_eq!(r.items.len(), 2);
        assert!(r.items.iter().all(|i| i.ports.is_empty()));
        assert!(r.gaps.iter().any(|g| g.what == "ports of services"));
    }

    #[test]
    fn unknown_units_and_garbage_are_ignored_and_an_error_text_is_not_a_list() {
        let p = Fake::default()
            .user()
            .units(&format!(
                "{}{}● nginx.service loaded active running Web\nthis is not a unit line\n",
                unit_line("cron.service", "active", "running"),
                unit_line("evil;rm.service", "active", "running"),
            ))
            .cmd(SS_PLAIN, "");
        let r = collect(&p);
        assert_eq!(r.items.len(), 1);
        assert_eq!(r.items[0].id, "systemd:nginx.service");
        // systemctl that fails: not collected, exit 1, never an empty list
        let r = collect(&Fake::default().user().cmd(
            UNITS,
            "Failed to connect to bus: No such file or directory\n",
        ));
        assert!(r.items.is_empty() && !r.systemd_read);
        assert_eq!(r.gaps[0].what, "systemd units");
        assert_eq!(exit_code(&r), 1);
        let r = collect(&Fake::default().user());
        assert_eq!(exit_code(&r), 1);
        assert_eq!(exit_code(&collect(&mixed())), 0);
    }

    #[test]
    fn rows_that_cannot_be_read_are_counted_and_said_never_dropped_silently() {
        // a `+` in a tag is fine; a tab in a label, a bad name and a bad image are counted
        let out = [
            row(
                "app-1-web-abc",
                "sam/app-1:1.0+build7",
                "running",
                ["app-1", "web", "", "", ""],
            ),
            row(
                "kamal-proxy",
                "basecamp/kamal-proxy:v0.8",
                "running",
                ["", "", "", "", ""],
            ),
            "bad name!	postgres:16	running					
"
            .to_owned(),
            "x-1	bad image	running					
"
            .to_owned(),
            "x-2	postgres:16	running	a	b
"
            .to_owned(),
            row(
                "x-3",
                "postgres:16",
                "running",
                ["not plain!", "web", "", "", ""],
            ),
        ]
        .concat();
        let r = collect(&docker_server().docker_says(&out));
        assert!(
            r.items.iter().any(|i| i.id == "kamal:app-1:web"),
            "the + tag is read"
        );
        let g = r
            .gaps
            .iter()
            .find(|g| g.what == "containers")
            .expect("a gap");
        assert_eq!(g.reason, "4 container rows or labels could not be read");
        // the same for units
        let units = format!(
            "{}{}",
            unit_line("caddy.service", "active", "running"),
            "caddy2.service loaded
"
        );
        let r = collect(&Fake::default().user().units(&units).cmd(SS_PLAIN, ""));
        let g = r.gaps.iter().find(|g| g.what == "units").expect("a gap");
        assert_eq!(g.reason, "1 unit rows could not be read");
        // a unit with a systemd escape is not a loss
        let units = unit_line(
            "systemd-fsck@dev-disk-by\x2duuid-1.service",
            "active",
            "exited",
        );
        let r = collect(&Fake::default().user().units(&units).cmd(SS_PLAIN, ""));
        assert!(r.gaps.is_empty(), "{:?}", r.gaps);
    }

    #[test]
    fn a_failing_ss_or_unit_file_list_is_a_gap_not_an_empty_list() {
        let units = unit_line("caddy.service", "active", "running");
        let p = Fake::default()
            .root()
            .cmd(UNITS, &units)
            .cmd(
                FILES,
                "Failed to connect to bus: No such file or directory
",
            )
            .cmd(
                SS,
                "Error: permission problem talking to netlink
",
            );
        let r = collect(&p);
        assert!(
            r.gaps
                .iter()
                .any(|g| g.what == "installed but stopped services")
        );
        assert!(
            r.gaps
                .iter()
                .any(|g| g.what == "listening ports" && g.reason == "unexpected output from ss")
        );
        assert_eq!(
            r.gaps
                .iter()
                .filter(|g| g.what == "listening ports")
                .count(),
            1
        );
        assert_eq!(r.items.len(), 1);
    }

    #[test]
    fn a_reloading_unit_is_running() {
        let p = Fake::default()
            .user()
            .units(&unit_line("nginx.service", "reloading", "reload"))
            .cmd(SS_PLAIN, "");
        assert_eq!(
            item(&collect(&p), "systemd:nginx.service").state,
            State::Running
        );
    }

    #[test]
    fn the_list_has_a_fixed_size_and_the_cut_is_said() {
        // many old containers of one Kamal app: the units are cut
        let mut out = row(
            "kamal-proxy",
            "basecamp/kamal-proxy:v0.8",
            "running",
            ["", "", "", "", ""],
        );
        for n in 0..30 {
            out.push_str(&row(
                &format!("app-1-web-{n}"),
                "sam/app-1:x",
                "exited",
                ["app-1", "web", "", "", ""],
            ));
        }
        let r = collect(&docker_server().docker_says(&out));
        assert!(r.items.iter().all(|i| i.units.len() <= MAX_UNITS));
        assert_eq!(item(&r, "kamal:app-1:web").units.len(), MAX_UNITS);
        assert!(r.gaps.iter().any(|g| g.what == "units of services"));
        // many databases: the items are cut
        let mut out = String::new();
        for n in 0..(MAX_ITEMS + 5) {
            out.push_str(&row(
                &format!("db-{n}"),
                "postgres:16",
                "running",
                ["", "", "", "", ""],
            ));
        }
        let r = collect(&docker_server().docker_says(&out));
        assert_eq!(r.items.len(), MAX_ITEMS);
        assert!(r.gaps.iter().any(|g| g.what == "services"));
    }

    #[test]
    fn the_reserved_kind_has_no_rule_and_the_names_are_the_agreed_ones() {
        let names: Vec<&str> = Kind::ALL.iter().map(|k| k.as_str()).collect();
        assert_eq!(
            names,
            [
                "stalwart",
                "nginx",
                "caddy",
                "kamal_app",
                "deploy_service",
                "forgejo",
                "postgres",
                "docker"
            ]
        );
        // nothing a machine can show makes a deploy_service
        let r = collect(&mixed());
        assert!(r.items.iter().all(|i| i.kind != Kind::DeployService));
        for unit in [
            "deploy.service",
            "release.service",
            "stonewaved.service",
            "app-deploy.service",
        ] {
            assert_eq!(unit_kind(unit), None, "{unit}");
        }
    }

    #[test]
    fn images_lose_their_registry_host_and_digest() {
        for (image, want) in [
            (
                "registry.example.com/forgejo/forgejo:7",
                Some("forgejo/forgejo:7"),
            ),
            (
                "registry.example.com:5000/sam/app-1:abc",
                Some("sam/app-1:abc"),
            ),
            ("localhost/app-1:1", Some("app-1:1")),
            ("postgres:16", Some("postgres:16")),
            ("sam/app-1:abc", Some("sam/app-1:abc")),
            ("ghcr.io/sam/app-1@sha256:0123abcd", Some("sam/app-1")),
            ("registry.example.com/", None),
            ("bad image", None),
            ("", None),
        ] {
            assert_eq!(image_without_registry(image).as_deref(), want, "{image:?}");
        }
    }

    #[test]
    fn versions_are_read_from_known_outputs_only() {
        for (text, want) in [
            ("v2.7.6 h1:xyz", Some("2.7.6")),
            ("nginx version: nginx/1.24.0 (Ubuntu)", Some("1.24.0")),
            ("Docker version 26.1.0, build abc", Some("26.1.0")),
            ("psql (PostgreSQL) 16.2", Some("16.2")),
            (
                "Forgejo version 7.0.3+gitea-1.22.0 (release name 7.0.3)",
                Some("7.0.3+gitea-1.22.0"),
            ),
            ("error: not allowed as root", None),
            ("exit 3", None),
            ("", None),
        ] {
            assert_eq!(parse_version(text).as_deref(), want, "{text:?}");
        }
    }

    // ------------------------------------------------ the output

    /// Every string in the output of a server with everything on it: only plain names, no paths, nothing that looks like `NAME=value`.
    #[test]
    fn the_json_has_only_the_schemas_keys_and_no_paths_or_environment_values() {
        let v = to_json(NOW, &collect(&mixed()));
        let keys = |v: &Value| -> Vec<String> {
            let mut k: Vec<String> = v.as_object().unwrap().keys().cloned().collect();
            k.sort();
            k
        };
        assert_eq!(keys(&v), ["items", "not_collected", "schema", "ts"]);
        assert_eq!(v["schema"], SCHEMA);
        assert_eq!(v["ts"], NOW);
        let kinds: Vec<&str> = Kind::ALL.iter().map(|k| k.as_str()).collect();
        let mut strings = Vec::new();
        for i in v["items"].as_array().unwrap() {
            assert_eq!(
                keys(i),
                ["id", "kind", "name", "ports", "state", "units", "version"]
            );
            assert!(kinds.contains(&i["kind"].as_str().unwrap()));
            assert!(["running", "stopped", "failed"].contains(&i["state"].as_str().unwrap()));
            assert!(i["version"].is_null() || i["version"].is_string());
            for port in i["ports"].as_array().unwrap() {
                assert_eq!(keys(port), ["port", "scope"]);
                assert!(
                    port["port"]
                        .as_u64()
                        .is_some_and(|p| (1..=65535).contains(&p))
                );
                assert!(["local", "public"].contains(&port["scope"].as_str().unwrap()));
            }
            for k in ["id", "name"] {
                strings.push(i[k].as_str().unwrap().to_owned());
            }
            strings.extend(i["version"].as_str().map(str::to_owned));
            strings.extend(
                i["units"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|u| u.as_str().unwrap().to_owned()),
            );
        }
        for g in v["not_collected"].as_array().unwrap() {
            assert_eq!(keys(g), ["needs", "reason", "what"]);
            for k in ["what", "reason", "needs"] {
                strings.push(g[k].as_str().unwrap().to_owned());
            }
        }
        assert!(!strings.is_empty());
        for s in &strings {
            // structure, not names: a path starts with a slash or a drive, an environment value has an equals sign
            assert!(
                !s.starts_with('/') && !s.starts_with('~') && !s.starts_with('.'),
                "{s}"
            );
            assert!(
                !s.contains('=') && !s.contains("://") && !s.contains('\\') && !s.contains('\n'),
                "{s}"
            );
            assert!(s.len() <= 200, "{s}");
            assert!(s.chars().all(|c| c.is_ascii_graphic() || c == ' '), "{s:?}");
        }
    }

    #[test]
    fn a_hostile_name_from_the_machine_never_reaches_the_output() {
        let out = [
            row(
                "x$(id)",
                "forgejo/forgejo:7",
                "running",
                ["", "", "", "", ""],
            ),
            row(
                "ok-1",
                "forgejo/forgejo:7",
                "running",
                ["", "", "", "bad project;x", "web"],
            ),
            row("img-1", "/etc/passwd", "running", ["", "", "", "", ""]),
        ]
        .concat();
        let r = collect(&docker_server().docker_says(&out));
        let ids: Vec<&str> = r.items.iter().map(|i| i.id.as_str()).collect();
        assert!(
            !ids.iter().any(|i| i.contains('$') || i.contains("img-1")),
            "{ids:?}"
        );
        let ok = item(&r, "container:ok-1");
        assert_eq!(
            ok.units,
            ["container:ok-1"],
            "a label that is not plain is not used"
        );
    }

    #[test]
    fn the_text_says_what_is_there_what_is_open_and_what_was_not_read_in_both_languages() {
        let r = collect(&mixed());
        let de = to_text(&r, Lang::De);
        for want in [
            "Dienste auf diesem Server",
            "Webserver (Caddy)",
            "läuft",
            "443 (von außen offen)",
            "Kamal-App",
            "Nicht gelesen:",
        ] {
            assert!(de.contains(want), "{want}: {de}");
        }
        let en = to_text(&r, Lang::En);
        for want in [
            "Services on this server",
            "Web server (Caddy)",
            "running",
            "443 (open to the outside)",
            "Not collected:",
        ] {
            assert!(en.contains(want), "{want}: {en}");
        }
        // nothing found, nothing unreadable: said so; nothing found but unreadable parts: not "nothing runs"
        let none = collect(&Fake::default().root().units("").cmd(SS, ""));
        assert!(to_text(&none, Lang::En).contains("None of the known services"));
        let blind = collect(&Fake::default().user());
        let t = to_text(&blind, Lang::En);
        assert!(
            t.contains("does not mean nothing runs") && t.contains("systemd"),
            "{t}"
        );
    }

    fn stalwart_with(version_cmd: &str, out: &str) -> Report {
        let p = Fake::default()
            .user()
            .units(&unit_line("stalwart.service", "active", "running"))
            .cmd(version_cmd, out)
            .cmd(SS_PLAIN, "");
        collect(&p)
    }

    #[test]
    fn the_stalwart_version_is_read_under_either_binary_name() {
        // Stalwart 1.0 installs `stalwart`, older releases `stalwart-mail`
        let new = stalwart_with(
            "stalwart --version",
            "stalwart 1.0.2
",
        );
        assert_eq!(
            item(&new, "systemd:stalwart.service").version.as_deref(),
            Some("1.0.2")
        );
        let old = stalwart_with(
            "stalwart-mail --version",
            "stalwart-mail 0.9.4
",
        );
        assert_eq!(
            item(&old, "systemd:stalwart.service").version.as_deref(),
            Some("0.9.4")
        );
        let none = stalwart_with("something --else", "");
        assert_eq!(item(&none, "systemd:stalwart.service").version, None);
    }

    /// The daemon sends what a run finds as a frame Wave accepts, also from a server it can hardly read.
    #[test]
    fn what_a_run_finds_goes_into_the_frame_of_the_daemon() {
        let blind = Fake::default().user();
        let locked = docker_server().user().docker_fails("permission denied");
        for p in [mixed(), locked, blind] {
            let v = crate::services_frame::value(NOW, &collect(&p));
            crate::services_frame::tests::accepts(&v).unwrap_or_else(|e| panic!("{e}: {v}"));
        }
    }

    #[test]
    fn a_run_only_reads_and_every_command_is_a_constant_of_this_file() {
        let p = mixed();
        let _ = collect(&p);
        let allowed = [
            "systemctl list-units",
            "systemctl list-unit-files",
            "caddy version",
            "docker --version",
            "stalwart --version",
            "stalwart-mail --version",
            "docker ps -a --format",
            "ss -ltnpH",
        ];
        for c in p.asked() {
            assert!(
                allowed.iter().any(|a| c.starts_with(a)),
                "unexpected command: {c}"
            );
        }
    }
}
