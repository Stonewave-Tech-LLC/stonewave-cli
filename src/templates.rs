//! Module templates: `stonewave module list|check|plan`.
//!
//! A module is a declarative manifest (`templates/<name>/module.json`, format `stonewave.module/1`) that says which service this server
//! should have and in which steps it gets there. The manifests are embedded into the binary ([`EMBEDDED`]), so they ship in the same signed
//! release with the same checksums. There is no free shell anywhere: a manifest is a list of steps, and each step is one kind of a small,
//! closed set ([`StepKind`]). Every kind has a fixed `check` (read only, through [`Probe`], fixed commands) and says whether it needs root
//! and which paths, units, packages or ports it touches.
//!
//! Parameters are typed ([`ParamType`]) and validated strictly before anything uses them; text with `;`, spaces, newlines, `{{`, `..` or `/`
//! never passes. A value only ever reaches a file template (`{{name}}`), never a command.
//!
//! This file describes, checks and plans. Changing a machine is in `apply.rs` (`module apply` and `module remove`): it takes the same
//! [`plan_hash`] and applies exactly that plan. `on_remove` in a step says what a removal does with what the apply set up (data stays).
//!
//! The plan has a stable hash ([`plan_hash`]); the exact bytes are described there and in `docs/json.md`.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};

use crate::doctor::{Presence, Probe, Ran};
use crate::lang::Lang;
use crate::services::{self, Kind};

/// The schema name of the manifests.
pub const MANIFEST_SCHEMA: &str = "stonewave.module/1";
/// The schemas of the three commands' `--json`.
pub const LIST_SCHEMA: &str = "stonewave.module_list/1";
pub const CHECK_SCHEMA: &str = "stonewave.module_check/1";
pub const PLAN_SCHEMA: &str = "stonewave.module_plan/1";
/// The schema name that goes into the plan hash (see [`plan_hash`]).
pub const PLAN_HASH_SCHEMA: &str = "stonewave.plan/1";

/// An embedded module: its manifest and the template files next to it. Every file in `templates/<name>/` is here (a test checks it).
pub struct Embedded {
    pub name: &'static str,
    pub manifest: &'static str,
    pub files: &'static [(&'static str, &'static str)],
}

/// The modules in this build. Add new ones here and nowhere else.
///
/// `web`: the apt repository, key path and list path are those of Caddy's official install guide for Debian and Ubuntu,
/// <https://caddyserver.com/docs/install#debian-ubuntu-raspbian> (key `https://dl.cloudsmith.io/public/caddy/stable/gpg.key`, keyring
/// `/usr/share/keyrings/caddy-stable-archive-keyring.gpg`, list `/etc/apt/sources.list.d/caddy-stable.list`). The guide does not print the
/// key fingerprint. The pinned primary-key fingerprint `65760C51EDEA2017CEA2CA15155B6D79CA56EA34` is corroborated by public sources, **not yet
/// verified against the key file**: <https://github.com/caddyserver/dist/issues/83> (the signing subkey there is
/// `2F5C3BE9886ACD2913299EFBABA1F9B8875A6661`) and <https://caddy.community/t/cloudsmith-debian-repository-signing-key-expired/33954>.
/// A human has to compare it with a key file they fetched and inspected before any apply relies on it.
/// JSON has no comments, so the sources are cited here.
pub static EMBEDDED: &[Embedded] = &[Embedded {
    name: "web",
    manifest: include_str!("../templates/web/module.json"),
    files: &[(
        "Caddyfile.tmpl",
        include_str!("../templates/web/Caddyfile.tmpl"),
    )],
}];

// ---------------------------------------------------------------- the format

/// A short text in both languages (the JSON of the commands uses the English one).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Text {
    pub en: String,
    pub de: String,
}

impl Text {
    fn pick(&self, lang: Lang) -> &str {
        lang.pick(&self.de, &self.en)
    }
}

/// The types a parameter can have. Each has its own strict check ([`ParamType::validate`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParamType {
    Domain,
    Port,
    Email,
    HostPort,
    Word,
    Bool,
}

impl ParamType {
    pub fn as_str(self) -> &'static str {
        match self {
            ParamType::Domain => "domain",
            ParamType::Port => "port",
            ParamType::Email => "email",
            ParamType::HostPort => "host_port",
            ParamType::Word => "word",
            ParamType::Bool => "bool",
        }
    }

    fn parse(s: &str) -> Option<ParamType> {
        [
            ParamType::Domain,
            ParamType::Port,
            ParamType::Email,
            ParamType::HostPort,
            ParamType::Word,
            ParamType::Bool,
        ]
        .into_iter()
        .find(|t| t.as_str() == s)
    }

    /// Whether `v` is a value of this type. Strict: lower case, plain characters, nothing is trimmed or rewritten.
    pub fn validate(self, v: &str) -> bool {
        match self {
            ParamType::Domain => valid_domain(v),
            ParamType::Port => valid_port(v),
            ParamType::Email => valid_email(v),
            ParamType::HostPort => valid_host_port(v),
            ParamType::Word => valid_word(v),
            ParamType::Bool => v == "true" || v == "false",
        }
    }
}

fn valid_label(l: &str) -> bool {
    !l.is_empty()
        && l.len() <= 63
        && !l.starts_with('-')
        && !l.ends_with('-')
        && l.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// A host name with at least two labels, lower case, letters, digits and `-`; the last label is not only digits.
fn valid_domain(v: &str) -> bool {
    if v.is_empty() || v.len() > 253 {
        return false;
    }
    let labels: Vec<&str> = v.split('.').collect();
    labels.len() >= 2
        && labels.iter().all(|l| valid_label(l))
        && !labels
            .last()
            .is_some_and(|l| l.chars().all(|c| c.is_ascii_digit()))
}

fn valid_port(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= 5
        && v.chars().all(|c| c.is_ascii_digit())
        && !v.starts_with('0')
        && v.parse::<u32>().is_ok_and(|n| (1..=65535).contains(&n))
}

fn valid_ipv4(v: &str) -> bool {
    let parts: Vec<&str> = v.split('.').collect();
    parts.len() == 4
        && parts.iter().all(|p| {
            !p.is_empty()
                && p.len() <= 3
                && p.chars().all(|c| c.is_ascii_digit())
                && (p.len() == 1 || !p.starts_with('0'))
                && p.parse::<u16>().is_ok_and(|n| n <= 255)
        })
}

/// `host:port`: the host is an IPv4 address or a lower case name of one or more labels.
fn valid_host_port(v: &str) -> bool {
    let Some((host, port)) = v.rsplit_once(':') else {
        return false;
    };
    // something that looks like an address has to be one
    let numeric = host.chars().all(|c| c.is_ascii_digit() || c == '.');
    valid_port(port)
        && if numeric {
            valid_ipv4(host)
        } else {
            host.len() <= 253 && host.split('.').all(valid_label)
        }
}

fn valid_email(v: &str) -> bool {
    let Some((local, domain)) = v.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && local.len() <= 64
        && !local.starts_with('.')
        && !local.ends_with('.')
        && !local.contains("..")
        && local.chars().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '+' | '-')
        })
        && valid_domain(domain)
        && v.len() <= 254
}

fn valid_word(v: &str) -> bool {
    let mut cs = v.chars();
    cs.next().is_some_and(|c| c.is_ascii_lowercase())
        && v.len() <= 32
        && v.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-'))
}

/// One parameter of a module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Param {
    pub name: String,
    pub ty: ParamType,
    pub required: bool,
    pub default: Option<String>,
    pub description: Text,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Proto {
    Tcp,
    Udp,
}

impl Proto {
    fn as_str(self) -> &'static str {
        match self {
            Proto::Tcp => "tcp",
            Proto::Udp => "udp",
        }
    }
}

/// Where the content of a file comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileSource {
    /// A template of this module with `{{param}}` placeholders (checked when the manifest is read).
    Template { name: String, body: String },
    /// A secret the server makes itself: random bytes as hex, written once with mode 0600. Never printed, never in a plan, never read by a check.
    Secret { bytes: u32 },
}

/// The closed set of step kinds. Nothing else exists; a manifest with another kind is refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StepKind {
    /// An apt repository: the key (with a pinned fingerprint) and the list file.
    AptRepo {
        key_url: String,
        key_fingerprint: String,
        keyring_path: String,
        list_path: String,
        list_content: String,
    },
    AptPackage {
        package: String,
    },
    File {
        path: String,
        source: FileSource,
        mode: u32,
        owner: String,
    },
    UnitEnabled {
        unit: String,
        start: bool,
    },
    /// A ufw rule. Where ufw is not in use, there is nothing to do.
    FirewallAllow {
        port: u16,
        proto: Proto,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub id: String,
    pub description: Text,
    /// What a removal would do with this step (see [`remove_values`]); it never deletes data.
    pub on_remove: String,
    pub kind: StepKind,
}

impl Step {
    pub fn kind_name(&self) -> &'static str {
        match self.kind {
            StepKind::AptRepo { .. } => "apt_repo",
            StepKind::AptPackage { .. } => "apt_package",
            StepKind::File { .. } => "file",
            StepKind::UnitEnabled { .. } => "systemd_unit_enabled",
            StepKind::FirewallAllow { .. } => "firewall_allow",
        }
    }

    /// Whether an apply needs root. Every kind in this set changes the system, so every kind does.
    pub fn needs_root(&self) -> bool {
        true
    }

    /// Whether the check needs root to see the whole truth (`ufw status` does; a file that is not readable by everyone does too).
    pub fn check_needs_root(&self) -> bool {
        matches!(self.kind, StepKind::FirewallAllow { .. })
    }

    /// What the step touches, as `path:`, `package:`, `unit:` and `port:` entries.
    pub fn touches(&self) -> Vec<String> {
        match &self.kind {
            StepKind::AptRepo {
                keyring_path,
                list_path,
                ..
            } => vec![format!("path:{keyring_path}"), format!("path:{list_path}")],
            StepKind::AptPackage { package } => vec![format!("package:{package}")],
            StepKind::File { path, .. } => vec![format!("path:{path}")],
            StepKind::UnitEnabled { unit, .. } => vec![format!("unit:{unit}")],
            StepKind::FirewallAllow { port, proto } => {
                vec![format!("port:{port}/{}", proto.as_str())]
            }
        }
    }

    fn secret(&self) -> bool {
        matches!(
            self.kind,
            StepKind::File {
                source: FileSource::Secret { .. },
                ..
            }
        )
    }
}

/// What `on_remove` may say for each kind. `keep` is always allowed (and the only value for a secret file: data stays).
fn remove_values(kind: &StepKind) -> &'static [&'static str] {
    match kind {
        StepKind::AptRepo { .. } => &["keep", "delete"],
        StepKind::AptPackage { .. } => &["keep", "uninstall"],
        StepKind::File {
            source: FileSource::Secret { .. },
            ..
        } => &["keep"],
        StepKind::File { .. } => &["keep", "delete"],
        StepKind::UnitEnabled { .. } => &["keep", "disable"],
        StepKind::FirewallAllow { .. } => &["keep", "delete_rule"],
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Module {
    pub name: String,
    pub version: String,
    pub description: Text,
    /// The kind of `server services` that tells whether the service is here already.
    pub service_kind: Kind,
    pub allowed_paths: Vec<String>,
    pub params: Vec<Param>,
    pub steps: Vec<Step>,
}

// ---------------------------------------------------------------- reading a manifest

fn keys<'a>(v: &'a Value, ctx: &str, allowed: &[&str]) -> Result<&'a Map<String, Value>, String> {
    let m = v
        .as_object()
        .ok_or_else(|| format!("{ctx}: not an object"))?;
    for k in m.keys() {
        if !allowed.contains(&k.as_str()) {
            return Err(format!("{ctx}: unknown key `{k}`"));
        }
    }
    Ok(m)
}

fn str_of<'a>(m: &'a Map<String, Value>, key: &str, ctx: &str) -> Result<&'a str, String> {
    m.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{ctx}: `{key}` is missing or not a string"))
}

fn bool_of(m: &Map<String, Value>, key: &str, ctx: &str) -> Result<bool, String> {
    m.get(key)
        .and_then(Value::as_bool)
        .ok_or_else(|| format!("{ctx}: `{key}` is missing or not true/false"))
}

fn one_line(s: &str) -> bool {
    !s.is_empty() && s.len() <= 240 && !s.chars().any(char::is_control) && !s.contains("{{")
}

fn text_of(m: &Map<String, Value>, key: &str, ctx: &str) -> Result<Text, String> {
    let v = m
        .get(key)
        .ok_or_else(|| format!("{ctx}: `{key}` is missing"))?;
    let t = keys(v, &format!("{ctx}.{key}"), &["en", "de"])?;
    let en = str_of(t, "en", &format!("{ctx}.{key}"))?;
    let de = str_of(t, "de", &format!("{ctx}.{key}"))?;
    if !one_line(en) || !one_line(de) {
        return Err(format!("{ctx}.{key}: texts are one plain line each"));
    }
    Ok(Text {
        en: en.to_owned(),
        de: de.to_owned(),
    })
}

fn plain_id(s: &str, max: usize) -> bool {
    s.len() <= max
        && s.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn param_name(s: &str) -> bool {
    s.len() <= 32
        && s.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// A path of a module: absolute, plain characters, no `..`, no `//`, no trailing `/`, below a folder a module may manage.
fn valid_path(p: &str) -> bool {
    p.len() <= 200
        && (p.starts_with("/etc/") || p.starts_with("/usr/share/keyrings/"))
        && !p.ends_with('/')
        && !p.contains("//")
        && p.split('/').all(|seg| seg != "." && seg != "..")
        && p.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-'))
}

fn valid_unit(u: &str) -> bool {
    u.len() <= 100
        && u.strip_suffix(".service").is_some_and(|n| {
            n.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
                && n.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '@' | '.' | '_' | '-'))
        })
}

fn valid_package(p: &str) -> bool {
    p.len() >= 2
        && p.len() <= 100
        && p.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && p.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '+' | '.' | '-'))
}

pub(crate) fn valid_owner(o: &str) -> bool {
    let name = |n: &str| {
        n.len() <= 32
            && n.chars()
                .next()
                .is_some_and(|c| c.is_ascii_lowercase() || c == '_')
            && n.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-'))
    };
    o.split_once(':').is_some_and(|(u, g)| name(u) && name(g))
}

/// `0644`: four octal digits, no set-id or sticky bits, not writable by everybody.
fn parse_mode(s: &str) -> Option<u32> {
    if s.len() != 4 || !s.starts_with('0') || !s.chars().all(|c| ('0'..='7').contains(&c)) {
        return None;
    }
    let m = u32::from_str_radix(s, 8).ok()?;
    (m & 0o002 == 0).then_some(m)
}

pub(crate) fn mode_str(m: u32) -> String {
    format!("{m:04o}")
}

fn valid_url(u: &str) -> bool {
    u.len() <= 200
        && u.starts_with("https://")
        && u.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '/' | '_' | '-' | ':'))
        && !u.contains("..")
}

fn valid_fingerprint(f: &str) -> bool {
    f.len() == 40 && f.chars().all(|c| matches!(c, '0'..='9' | 'A'..='F'))
}

/// The text of an apt list file: comment lines and `deb ` lines of plain printable characters, one of them naming the keyring.
fn valid_list_content(c: &str, keyring: &str) -> bool {
    let signed = format!("signed-by={keyring}]");
    !c.is_empty()
        && c.len() <= 2000
        && c.ends_with('\n')
        && c.lines().all(|l| {
            (l.starts_with('#') || l.starts_with("deb "))
                && l.chars().all(|ch| ch == ' ' || ch.is_ascii_graphic())
        })
        && !c.contains("{{")
        && c.lines()
            .any(|l| l.starts_with("deb ") && l.contains(&signed))
}

/// The template placeholders that are used in `body`, and whether the body is well formed:
/// `{{name}}` of a declared parameter, and blocks `{{?name}}` ... `{{/}}` on lines of their own. A placeholder of an optional
/// parameter without a default has to stand inside a block of that parameter (so it always has a value when it is used).
fn check_template(body: &str, params: &[Param]) -> Result<BTreeSet<String>, String> {
    let find = |n: &str| params.iter().find(|p| p.name == n);
    let mut used = BTreeSet::new();
    let mut open: Option<String> = None;
    for (i, line) in body.lines().enumerate() {
        let at = i + 1;
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("{{?") {
            let name = rest.strip_suffix("}}").ok_or_else(|| {
                format!("line {at}: a block start is `{{{{?name}}}}` alone on a line")
            })?;
            if open.is_some() {
                return Err(format!("line {at}: blocks do not nest"));
            }
            let Some(p) = find(name) else {
                return Err(format!("line {at}: parameter `{name}` is not declared"));
            };
            if p.required {
                return Err(format!(
                    "line {at}: `{name}` is required, so a block on it is pointless: use it outside a block"
                ));
            }
            used.insert(name.to_owned());
            open = Some(name.to_owned());
            continue;
        }
        if t == "{{/}}" {
            if open.take().is_none() {
                return Err(format!("line {at}: `{{{{/}}}}` without a block"));
            }
            continue;
        }
        let mut rest = line;
        while let Some(s) = rest.find("{{") {
            let after = &rest[s + 2..];
            let e = after
                .find("}}")
                .ok_or_else(|| format!("line {at}: `{{{{` is not closed"))?;
            let name = &after[..e];
            if !param_name(name) {
                return Err(format!("line {at}: `{{{{{name}}}}}` is not a placeholder"));
            }
            let p = find(name)
                .ok_or_else(|| format!("line {at}: parameter `{name}` is not declared"))?;
            if open.is_some() && p.required {
                return Err(format!(
                    "line {at}: required parameter `{name}` stands inside an optional block, where a missing value would be skipped silently"
                ));
            }
            if !p.required && p.default.is_none() && open.as_deref() != Some(name) {
                return Err(format!(
                    "line {at}: optional parameter `{name}` has no default and has to be used inside `{{{{?{name}}}}}` ... `{{{{/}}}}`"
                ));
            }
            used.insert(name.to_owned());
            rest = &after[e + 2..];
        }
        if rest.contains("}}") {
            return Err(format!("line {at}: stray `}}}}`"));
        }
    }
    if open.is_some() {
        return Err("a block is not closed".into());
    }
    Ok(used)
}

impl Module {
    /// Reads and validates a manifest. `file` gives the text of a template file of the same module by name.
    pub fn parse(
        manifest: &str,
        file: &dyn Fn(&str) -> Option<&'static str>,
    ) -> Result<Module, String> {
        let root: Value = serde_json::from_str(manifest).map_err(|e| format!("not JSON: {e}"))?;
        let m = keys(
            &root,
            "manifest",
            &[
                "schema",
                "name",
                "version",
                "description",
                "service_kind",
                "allowed_paths",
                "params",
                "steps",
            ],
        )?;
        if str_of(m, "schema", "manifest")? != MANIFEST_SCHEMA {
            return Err(format!("manifest: schema has to be {MANIFEST_SCHEMA}"));
        }
        let name = str_of(m, "name", "manifest")?;
        if !plain_id(name, 32) {
            return Err("manifest: `name` is lower case letters, digits and `-`".into());
        }
        let version = str_of(m, "version", "manifest")?;
        if version.is_empty()
            || version.len() > 16
            || !version.chars().all(|c| c.is_ascii_digit() || c == '.')
        {
            return Err("manifest: `version` is digits and dots".into());
        }
        let description = text_of(m, "description", "manifest")?;
        let service_kind = Kind::parse(str_of(m, "service_kind", "manifest")?)
            .ok_or("manifest: `service_kind` is not a kind of `server services`")?;

        let mut allowed_paths = Vec::new();
        for p in m
            .get("allowed_paths")
            .and_then(Value::as_array)
            .ok_or("manifest: `allowed_paths` is missing")?
        {
            let p = p
                .as_str()
                .ok_or("manifest: `allowed_paths` holds strings")?;
            if !valid_path(p) {
                return Err(format!(
                    "manifest: allowed path `{p}` is not a plain path below /etc or /usr/share/keyrings"
                ));
            }
            allowed_paths.push(p.to_owned());
        }

        let mut params: Vec<Param> = Vec::new();
        for (i, v) in m
            .get("params")
            .and_then(Value::as_array)
            .ok_or("manifest: `params` is missing")?
            .iter()
            .enumerate()
        {
            let ctx = format!("params[{i}]");
            let o = keys(
                v,
                &ctx,
                &["name", "type", "required", "default", "description"],
            )?;
            let pname = str_of(o, "name", &ctx)?;
            if !param_name(pname) {
                return Err(format!("{ctx}: bad parameter name"));
            }
            if params.iter().any(|p| p.name == pname) {
                return Err(format!("{ctx}: parameter `{pname}` is declared twice"));
            }
            let ty = ParamType::parse(str_of(o, "type", &ctx)?)
                .ok_or_else(|| format!("{ctx}: unknown type"))?;
            let required = bool_of(o, "required", &ctx)?;
            let default = match o.get("default") {
                None => None,
                Some(d) => {
                    let d = d
                        .as_str()
                        .ok_or_else(|| format!("{ctx}: `default` is a string"))?;
                    if !ty.validate(d) {
                        return Err(format!("{ctx}: the default is not a valid {}", ty.as_str()));
                    }
                    Some(d.to_owned())
                }
            };
            if required && default.is_some() {
                return Err(format!("{ctx}: a required parameter has no default"));
            }
            params.push(Param {
                name: pname.to_owned(),
                ty,
                required,
                default,
                description: text_of(o, "description", &ctx)?,
            });
        }

        let mut steps: Vec<Step> = Vec::new();
        for (i, v) in m
            .get("steps")
            .and_then(Value::as_array)
            .ok_or("manifest: `steps` is missing")?
            .iter()
            .enumerate()
        {
            let ctx = format!("steps[{i}]");
            let kind_name = v
                .get("kind")
                .and_then(Value::as_str)
                .ok_or_else(|| format!("{ctx}: `kind` is missing"))?;
            let common = ["id", "kind", "description", "on_remove"];
            let extra: &[&str] = match kind_name {
                "apt_repo" => &[
                    "key_url",
                    "key_fingerprint",
                    "keyring_path",
                    "list_path",
                    "list_content",
                ],
                "apt_package" => &["package"],
                "file" => &["path", "template", "secret", "mode", "owner"],
                "systemd_unit_enabled" => &["unit", "start"],
                "firewall_allow" => &["port", "proto"],
                other => return Err(format!("{ctx}: unknown step kind `{other}`")),
            };
            let all: Vec<&str> = common.iter().chain(extra).copied().collect();
            let o = keys(v, &ctx, &all)?;
            let id = str_of(o, "id", &ctx)?;
            if !plain_id(id, 32) {
                return Err(format!("{ctx}: bad step id"));
            }
            if steps.iter().any(|s| s.id == id) {
                return Err(format!("{ctx}: step id `{id}` is used twice"));
            }
            let in_list = |p: &str| -> Result<String, String> {
                if !valid_path(p) {
                    return Err(format!(
                        "{ctx}: `{p}` is not a plain path below /etc or /usr/share/keyrings"
                    ));
                }
                if !allowed_paths.iter().any(|a| a == p) {
                    return Err(format!(
                        "{ctx}: path `{p}` is not on the module's allowed_paths"
                    ));
                }
                Ok(p.to_owned())
            };
            let kind = match kind_name {
                "apt_repo" => {
                    let keyring_path = in_list(str_of(o, "keyring_path", &ctx)?)?;
                    let list_path = in_list(str_of(o, "list_path", &ctx)?)?;
                    let key_url = str_of(o, "key_url", &ctx)?;
                    let fp = str_of(o, "key_fingerprint", &ctx)?;
                    let content = str_of(o, "list_content", &ctx)?;
                    if !valid_url(key_url) {
                        return Err(format!("{ctx}: `key_url` is a plain https URL"));
                    }
                    if !valid_fingerprint(fp) {
                        return Err(format!(
                            "{ctx}: `key_fingerprint` is 40 upper case hex digits"
                        ));
                    }
                    if !valid_list_content(content, &keyring_path) {
                        return Err(format!(
                            "{ctx}: `list_content` is comment and `deb ` lines, one with signed-by=<keyring_path>"
                        ));
                    }
                    StepKind::AptRepo {
                        key_url: key_url.to_owned(),
                        key_fingerprint: fp.to_owned(),
                        keyring_path,
                        list_path,
                        list_content: content.to_owned(),
                    }
                }
                "apt_package" => {
                    let package = str_of(o, "package", &ctx)?;
                    if !valid_package(package) {
                        return Err(format!("{ctx}: bad package name"));
                    }
                    StepKind::AptPackage {
                        package: package.to_owned(),
                    }
                }
                "file" => {
                    let path = in_list(str_of(o, "path", &ctx)?)?;
                    let mode = parse_mode(str_of(o, "mode", &ctx)?)
                        .ok_or_else(|| format!("{ctx}: `mode` is four octal digits like 0644, not writable by everybody"))?;
                    let owner = str_of(o, "owner", &ctx)?;
                    if !valid_owner(owner) {
                        return Err(format!("{ctx}: `owner` is user:group"));
                    }
                    let source = match (o.get("template"), o.get("secret")) {
                        (Some(t), None) => {
                            let t = t
                                .as_str()
                                .ok_or_else(|| format!("{ctx}: `template` is a file name"))?;
                            if t.is_empty()
                                || t.len() > 64
                                || t.contains("..")
                                || !t.chars().all(|c| {
                                    c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')
                                })
                            {
                                return Err(format!("{ctx}: `template` is a plain file name"));
                            }
                            let body = file(t).ok_or_else(|| {
                                format!("{ctx}: template file `{t}` does not exist")
                            })?;
                            check_template(body, &params)
                                .map_err(|e| format!("{ctx}: template `{t}`: {e}"))?;
                            FileSource::Template {
                                name: t.to_owned(),
                                body: body.to_owned(),
                            }
                        }
                        (None, Some(s)) => {
                            let so = keys(s, &format!("{ctx}.secret"), &["bytes", "encoding"])?;
                            let bytes = so
                                .get("bytes")
                                .and_then(Value::as_u64)
                                .filter(|b| (16..=64).contains(b))
                                .ok_or_else(|| format!("{ctx}: secret `bytes` is 16 to 64"))?;
                            if str_of(so, "encoding", &format!("{ctx}.secret"))? != "hex" {
                                return Err(format!("{ctx}: secret `encoding` is `hex`"));
                            }
                            if mode != 0o600 {
                                return Err(format!("{ctx}: a generated secret has mode 0600"));
                            }
                            FileSource::Secret {
                                bytes: bytes as u32,
                            }
                        }
                        _ => {
                            return Err(format!(
                                "{ctx}: a file has exactly one of `template` and `secret`"
                            ));
                        }
                    };
                    StepKind::File {
                        path,
                        source,
                        mode,
                        owner: owner.to_owned(),
                    }
                }
                "systemd_unit_enabled" => {
                    let unit = str_of(o, "unit", &ctx)?;
                    if !valid_unit(unit) {
                        return Err(format!("{ctx}: bad unit name"));
                    }
                    StepKind::UnitEnabled {
                        unit: unit.to_owned(),
                        start: bool_of(o, "start", &ctx)?,
                    }
                }
                _ => {
                    let port = o
                        .get("port")
                        .and_then(Value::as_u64)
                        .filter(|p| (1..=65535).contains(p))
                        .ok_or_else(|| format!("{ctx}: `port` is 1 to 65535"))?;
                    let proto = match str_of(o, "proto", &ctx)? {
                        "tcp" => Proto::Tcp,
                        "udp" => Proto::Udp,
                        _ => return Err(format!("{ctx}: `proto` is tcp or udp")),
                    };
                    StepKind::FirewallAllow {
                        port: port as u16,
                        proto,
                    }
                }
            };
            let on_remove = str_of(o, "on_remove", &ctx)?;
            if !remove_values(&kind).contains(&on_remove) {
                return Err(format!(
                    "{ctx}: `on_remove` is one of {}",
                    remove_values(&kind).join(", ")
                ));
            }
            steps.push(Step {
                id: id.to_owned(),
                description: text_of(o, "description", &ctx)?,
                on_remove: on_remove.to_owned(),
                kind,
            });
        }
        if steps.is_empty() {
            return Err("manifest: no steps".into());
        }
        Ok(Module {
            name: name.to_owned(),
            version: version.to_owned(),
            description,
            service_kind,
            allowed_paths,
            params,
            steps,
        })
    }
}

/// The module of this name from the build, parsed and validated.
pub fn load(name: &str) -> Option<Result<Module, String>> {
    let e = EMBEDDED.iter().find(|e| e.name == name)?;
    Some(Module::parse(e.manifest, &|f| {
        e.files.iter().find(|(n, _)| *n == f).map(|(_, b)| *b)
    }))
}

// ---------------------------------------------------------------- parameters

/// What is wrong with the parameters. Never contains a value the caller typed.
#[derive(Debug, PartialEq, Eq)]
pub struct ParamError {
    pub en: String,
    pub de: String,
}

impl ParamError {
    pub fn text(&self, lang: Lang) -> &str {
        lang.pick(&self.de, &self.en)
    }
}

/// `--param k=v` words and the defaults, checked against the declared parameters. With `need_all`, a missing required parameter is an error
/// (`plan`); without it (`check`) it is left out and the steps that need it say so.
pub fn resolve_params(
    module: &Module,
    given: &[String],
    need_all: bool,
) -> Result<BTreeMap<String, String>, ParamError> {
    let mut out: BTreeMap<String, String> = BTreeMap::new();
    for g in given {
        let Some((k, v)) = g.split_once('=') else {
            return Err(ParamError {
                en: "--param needs name=value".into(),
                de: "--param braucht name=wert".into(),
            });
        };
        let Some(p) = module.params.iter().find(|p| p.name == k) else {
            let names: Vec<&str> = module.params.iter().map(|p| p.name.as_str()).collect();
            return Err(ParamError {
                en: format!(
                    "this module has no such parameter (it has: {})",
                    names.join(", ")
                ),
                de: format!(
                    "dieses Modul hat keinen solchen Parameter (es hat: {})",
                    names.join(", ")
                ),
            });
        };
        if out.contains_key(k) {
            return Err(ParamError {
                en: format!("parameter {k} is given twice"),
                de: format!("Parameter {k} ist zweimal angegeben"),
            });
        }
        if !p.ty.validate(v) {
            return Err(ParamError {
                en: format!(
                    "parameter {k}: not a valid {} (lower case, plain characters only)",
                    p.ty.as_str()
                ),
                de: format!(
                    "Parameter {k}: kein gültiger Wert vom Typ {} (klein geschrieben, nur einfache Zeichen)",
                    p.ty.as_str()
                ),
            });
        }
        out.insert(k.to_owned(), v.to_owned());
    }
    for p in &module.params {
        if out.contains_key(&p.name) {
            continue;
        }
        if let Some(d) = &p.default {
            out.insert(p.name.clone(), d.clone());
        } else if p.required && need_all {
            return Err(ParamError {
                en: format!(
                    "parameter {} is required: --param {}=<{}>",
                    p.name,
                    p.name,
                    p.ty.as_str()
                ),
                de: format!(
                    "Parameter {} ist nötig: --param {}=<{}>",
                    p.name,
                    p.name,
                    p.ty.as_str()
                ),
            });
        }
    }
    Ok(out)
}

/// A template with the values put in. Blocks `{{?name}}` ... `{{/}}` are kept when the parameter has a value (and is not `false`).
/// `Err` lists the parameters that are needed and not given. The values are validated before they get here, so they cannot hold a newline or `{{`.
pub fn render(body: &str, params: &BTreeMap<String, String>) -> Result<String, Vec<String>> {
    let mut out = String::new();
    let mut missing = BTreeSet::new();
    let mut skipping = false;
    for line in body.lines() {
        let t = line.trim();
        if let Some(name) = t.strip_prefix("{{?").and_then(|r| r.strip_suffix("}}")) {
            skipping = !params.get(name).is_some_and(|v| v != "false");
            continue;
        }
        if t == "{{/}}" {
            skipping = false;
            continue;
        }
        if skipping {
            continue;
        }
        let mut rest = line;
        let mut buf = String::new();
        while let Some(s) = rest.find("{{") {
            buf.push_str(&rest[..s]);
            let after = &rest[s + 2..];
            let e = after.find("}}").unwrap_or(after.len());
            let name = &after[..e];
            match params.get(name) {
                Some(v) => buf.push_str(v),
                None => {
                    missing.insert(name.to_owned());
                }
            }
            rest = after.get(e + 2..).unwrap_or("");
        }
        buf.push_str(rest);
        out.push_str(&buf);
        out.push('\n');
    }
    if missing.is_empty() {
        Ok(out)
    } else {
        Err(missing.into_iter().collect())
    }
}

// ---------------------------------------------------------------- the plan hash

/// Canonical JSON: object keys sorted bytewise, no whitespace, strings escaped the way `serde_json` writes them (`\"`, `\\`, `\b \f \n \r \t`,
/// other control characters as `\u00xx` in lower case, everything else as plain UTF-8), integers only.
pub fn canonical_json(v: &Value) -> String {
    match v {
        Value::Object(m) => {
            let mut ks: Vec<&String> = m.keys().collect();
            ks.sort();
            let parts: Vec<String> = ks
                .into_iter()
                .map(|k| format!("{}:{}", Value::String(k.clone()), canonical_json(&m[k])))
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        Value::Array(a) => format!(
            "[{}]",
            a.iter().map(canonical_json).collect::<Vec<_>>().join(",")
        ),
        other => other.to_string(),
    }
}

impl Step {
    /// The step as it goes into the plan hash: every field that decides what an apply does (not the descriptions); a file with its
    /// content already rendered, a generated secret only with its size.
    fn canonical(&self, content: Option<&str>) -> Value {
        let mut m = Map::new();
        m.insert("id".into(), json!(self.id));
        m.insert("kind".into(), json!(self.kind_name()));
        m.insert("on_remove".into(), json!(self.on_remove));
        match &self.kind {
            StepKind::AptRepo {
                key_url,
                key_fingerprint,
                keyring_path,
                list_path,
                list_content,
            } => {
                m.insert("key_url".into(), json!(key_url));
                m.insert("key_fingerprint".into(), json!(key_fingerprint));
                m.insert("keyring_path".into(), json!(keyring_path));
                m.insert("list_path".into(), json!(list_path));
                m.insert("list_content".into(), json!(list_content));
            }
            StepKind::AptPackage { package } => {
                m.insert("package".into(), json!(package));
            }
            StepKind::File {
                path,
                source,
                mode,
                owner,
            } => {
                m.insert("path".into(), json!(path));
                m.insert("mode".into(), json!(mode_str(*mode)));
                m.insert("owner".into(), json!(owner));
                match source {
                    FileSource::Template { .. } => {
                        m.insert("content".into(), json!(content.unwrap_or("")));
                    }
                    FileSource::Secret { bytes } => {
                        m.insert(
                            "secret".into(),
                            json!({ "bytes": bytes, "encoding": "hex" }),
                        );
                    }
                }
            }
            StepKind::UnitEnabled { unit, start } => {
                m.insert("unit".into(), json!(unit));
                m.insert("start".into(), json!(start));
            }
            StepKind::FirewallAllow { port, proto } => {
                m.insert("port".into(), json!(port));
                m.insert("proto".into(), json!(proto.as_str()));
            }
        }
        Value::Object(m)
    }

    pub(crate) fn rendered(
        &self,
        params: &BTreeMap<String, String>,
    ) -> Result<Option<String>, Vec<String>> {
        match &self.kind {
            StepKind::File {
                source: FileSource::Template { body, .. },
                ..
            } => render(body, params).map(Some),
            _ => Ok(None),
        }
    }
}

/// The plan hash: SHA-256, as lower case hex, over the UTF-8 bytes of [`canonical_json`] of this object:
///
/// ```text
/// {"module": <name>, "params": {<every declared parameter that has a value, defaults filled in>},
///  "schema": "stonewave.plan/1", "steps": [<every step in manifest order, see Step::canonical>], "version": <module version>}
/// ```
///
/// Results of checks are not part of it: the hash says what is to be done, not what the machine looks like. Returns `Err` when a parameter
/// that a template needs is missing.
pub fn plan_hash(
    module: &Module,
    params: &BTreeMap<String, String>,
) -> Result<(String, String), Vec<String>> {
    let canon = plan_input(module, params)?;
    Ok((crate::relay::sha256_hex(canon.as_bytes()), canon))
}

/// The exact text that [`plan_hash`] hashes.
pub fn plan_input(
    module: &Module,
    params: &BTreeMap<String, String>,
) -> Result<String, Vec<String>> {
    let mut steps = Vec::new();
    for s in &module.steps {
        let content = s.rendered(params)?;
        steps.push(s.canonical(content.as_deref()));
    }
    let declared: BTreeMap<&String, &String> = params
        .iter()
        .filter(|(k, _)| module.params.iter().any(|p| &p.name == *k))
        .collect();
    let v = json!({
        "schema": PLAN_HASH_SCHEMA,
        "module": module.name,
        "version": module.version,
        "params": declared,
        "steps": steps,
    });
    Ok(canonical_json(&v))
}

/// The schema name that goes into the remove-plan hash (see [`remove_plan_hash`]).
pub const REMOVE_PLAN_HASH_SCHEMA: &str = "stonewave.remove_plan/1";

/// The exact text that [`remove_plan_hash`] hashes: the canonical JSON of
///
/// ```text
/// {"module": <name>, "schema": "stonewave.remove_plan/1",
///  "steps": [<every step, in REVERSE manifest order: {"id", "kind", "on_remove", "touches"}>], "version": <module version>}
/// ```
///
/// It comes from the manifest alone (no parameters, no state file, nothing of the machine), so a person or a device can sign it before anything
/// is set up. What a removal really does is narrower: only what the state file of an apply says, see `apply.rs`.
pub fn remove_plan_input(module: &Module) -> String {
    let steps: Vec<Value> = module
        .steps
        .iter()
        .rev()
        .map(|s| {
            json!({
                "id": s.id,
                "kind": s.kind_name(),
                "on_remove": s.on_remove,
                "touches": s.touches(),
            })
        })
        .collect();
    canonical_json(&json!({
        "schema": REMOVE_PLAN_HASH_SCHEMA,
        "module": module.name,
        "version": module.version,
        "steps": steps,
    }))
}

/// SHA-256, as lower case hex, of [`remove_plan_input`].
pub fn remove_plan_hash(module: &Module) -> String {
    crate::relay::sha256_hex(remove_plan_input(module).as_bytes())
}

// ---------------------------------------------------------------- check

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Ok,
    Missing,
    Differs,
    NotCollected,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Ok => "ok",
            Status::Missing => "missing",
            Status::Differs => "differs",
            Status::NotCollected => "not_collected",
        }
    }

    fn label(self, lang: Lang) -> &'static str {
        match (self, lang) {
            (Status::Ok, _) => "ok",
            (Status::Missing, Lang::De) => "fehlt",
            (Status::Missing, Lang::En) => "missing",
            (Status::Differs, Lang::De) => "weicht ab",
            (Status::Differs, Lang::En) => "differs",
            (Status::NotCollected, Lang::De) => "nicht gelesen",
            (Status::NotCollected, Lang::En) => "not collected",
        }
    }
}

/// The result of one step's check. `detail` is about `ok`, `missing` and `differs`; `reason` and `needs` only about `not_collected`.
/// All texts are fixed sentences: nothing from the machine (no file content, no command output) is copied into them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub status: Status,
    pub detail: Option<(Cow<'static, str>, Cow<'static, str>)>,
    pub needs: Option<(Cow<'static, str>, Cow<'static, str>)>,
}

fn found(status: Status, en: &'static str, de: &'static str) -> Finding {
    Finding {
        status,
        detail: Some((en.into(), de.into())),
        needs: None,
    }
}

fn plain_ok() -> Finding {
    Finding {
        status: Status::Ok,
        detail: None,
        needs: None,
    }
}

fn gap(
    en: impl Into<Cow<'static, str>>,
    de: impl Into<Cow<'static, str>>,
    needs_en: &'static str,
    needs_de: &'static str,
) -> Finding {
    Finding {
        status: Status::NotCollected,
        detail: Some((en.into(), de.into())),
        needs: Some((needs_en.into(), needs_de.into())),
    }
}

fn first_word(s: &str) -> &str {
    s.split_whitespace().next().unwrap_or("")
}

/// A read-only probe whose answer decides what an apply does next: fixed program folders and a cleared environment on a real machine.
fn ran(p: &dyn Probe, cmd: &str, args: &[&str]) -> Option<Ran> {
    p.run_fixed(cmd, args)
}

/// The primary keys in `gpg --show-keys --with-colons` output: the fingerprint and the validity letter gpg gives (`e` expired, `r` revoked).
pub(crate) fn primary_keys(text: &str) -> Vec<(String, char)> {
    let mut out = Vec::new();
    let mut validity: Option<char> = None;
    for line in text.lines() {
        let f: Vec<&str> = line.split(':').collect();
        match f.first().copied() {
            Some("pub") => validity = Some(f.get(1).and_then(|v| v.chars().next()).unwrap_or('-')),
            Some("sub") => validity = None,
            Some("fpr") => {
                if let (Some(v), Some(fp)) = (validity.take(), f.get(9)) {
                    out.push((fp.to_ascii_uppercase(), v));
                }
            }
            _ => {}
        }
    }
    out
}

/// What the primary keys of a key file say about the pin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyVerdict {
    /// Every primary key in the file is the pinned one, and none is expired or revoked.
    Pinned,
    /// No primary key could be read from the output.
    Empty,
    /// A primary key with another fingerprint is in the file (also next to the pinned one).
    Other,
    /// The pinned primary key has expired or was revoked.
    Expired,
}

/// Judges the output of `gpg --show-keys --with-colons` against the pinned primary fingerprint. The set of primary keys has to be exactly
/// the pin (the same key listed twice is still only that key).
pub(crate) fn key_verdict(colons: &str, pin: &str) -> KeyVerdict {
    let keys = primary_keys(colons);
    let record = |l: &str| l.split(':').next().unwrap_or("").to_owned();
    // a secret key, a certificate record, or a primary key without a fingerprint is not what a public key file holds: not the pin
    let odd = colons
        .lines()
        .map(record)
        .any(|r| matches!(r.as_str(), "sec" | "ssb" | "crt" | "crs"))
        || colons.lines().filter(|l| record(l) == "pub").count() != keys.len();
    if keys.is_empty() && !odd {
        KeyVerdict::Empty
    } else if odd || keys.iter().any(|(f, _)| f != pin) {
        KeyVerdict::Other
    } else if keys.iter().any(|(_, v)| matches!(v, 'e' | 'r')) {
        KeyVerdict::Expired
    } else {
        KeyVerdict::Pinned
    }
}

/// What one row of `ufw status` says about a port.
#[derive(Debug, PartialEq, Eq)]
enum UfwRow {
    /// The row is about this port. `allow` is false for `DENY` and `REJECT` (`LIMIT` admits connections, so it allows), `v6` for the IPv6 twin
    /// of a rule, `everyone` when the "From" column is `Anywhere` (a rule for one source does not open the port to everybody).
    Port {
        allow: bool,
        v6: bool,
        everyone: bool,
    },
    /// The row is about other ports, or about outbound or routed traffic (`OUT`, `FWD`).
    Other,
    /// The "To" column is not a port form that is understood (an app profile, a name, an interface).
    Profile,
}

/// `80/tcp`, `80`, `80,443/tcp`, `8000:9000/tcp`, `80 (v6)`; anything else in the "To" column (an app profile like `Caddy HTTPS`) is not understood.
/// The "From" column is read too: `Anywhere` (also `Anywhere (v6)`) is everybody, anything else is one source. `ALLOW OUT` and `ALLOW FWD` are
/// not inbound and do not count.
fn ufw_row(line: &str, port: u16, proto: Proto) -> Option<UfwRow> {
    // a rule's comment comes last (`80/tcp ALLOW Anywhere # web`): it is not a source
    let words: Vec<&str> = line
        .split_whitespace()
        .take_while(|w| !w.starts_with('#'))
        .collect();
    let at = words
        .iter()
        .position(|w| matches!(*w, "ALLOW" | "DENY" | "REJECT" | "LIMIT"))?;
    let allow = matches!(words[at], "ALLOW" | "LIMIT");
    let v6 = words[..at].contains(&"(v6)");
    let to: Vec<&str> = words[..at]
        .iter()
        .copied()
        .filter(|w| *w != "(v6)")
        .collect();
    let [spec] = to.as_slice() else {
        return Some(UfwRow::Profile);
    };
    let (ports, p) = match spec.split_once('/') {
        Some((ports, p)) => (ports, Some(p)),
        None => (*spec, None),
    };
    let item_ok = |i: &str| match i.split_once(':') {
        Some((a, b)) => a.parse::<u16>().is_ok() && b.parse::<u16>().is_ok(),
        None => i.parse::<u16>().is_ok(),
    };
    if ports.is_empty()
        || !ports.split(',').all(item_ok)
        || !p.is_none_or(|p| p == "tcp" || p == "udp")
    {
        return Some(UfwRow::Profile);
    }
    if p.is_some_and(|p| p != proto.as_str()) {
        return Some(UfwRow::Other);
    }
    let hit = ports.split(',').any(|i| match i.split_once(':') {
        Some((a, b)) => {
            let (a, b) = (a.parse::<u16>().unwrap_or(1), b.parse::<u16>().unwrap_or(0));
            a <= port && port <= b
        }
        None => i.parse::<u16>() == Ok(port),
    });
    if !hit {
        return Some(UfwRow::Other);
    }
    // after the action: an optional direction, then the source
    let mut from: Vec<&str> = words[at + 1..]
        .iter()
        .copied()
        .filter(|w| *w != "(v6)")
        .collect();
    match from.first().copied() {
        Some("OUT" | "FWD") => return Some(UfwRow::Other),
        Some("IN") => {
            from.remove(0);
        }
        _ => {}
    }
    Some(UfwRow::Port {
        allow,
        v6,
        everyone: from == ["Anywhere"],
    })
}

/// The ufw program (checked with `presence`).
pub(crate) const UFW: &str = "/usr/sbin/ufw";

pub(crate) fn check_step(p: &dyn Probe, step: &Step, params: &BTreeMap<String, String>) -> Finding {
    match &step.kind {
        StepKind::AptRepo {
            key_fingerprint,
            keyring_path,
            list_path,
            list_content,
            ..
        } => {
            let (key, list) = (p.presence(keyring_path), p.presence(list_path));
            if key == Presence::Unknown || list == Presence::Unknown {
                return gap(
                    "the signing key or the source list could not be looked at (no right to enter a folder)",
                    "Signaturschlüssel oder Quellenliste ließen sich nicht ansehen (kein Recht, einen Ordner zu betreten)",
                    "root",
                    "root",
                );
            }
            let (key, list) = (key == Presence::Present, list == Presence::Present);
            if !key && !list {
                return found(
                    Status::Missing,
                    "the signing key and the source list are not there",
                    "Signaturschlüssel und Quellenliste fehlen",
                );
            }
            if !key || !list {
                return found(
                    Status::Differs,
                    "only one of the signing key and the source list is there",
                    "nur eins von Signaturschlüssel und Quellenliste ist da",
                );
            }
            let Some(text) = p.read(list_path) else {
                return gap(
                    "the source list exists but could not be read",
                    "die Quellenliste ist da, ließ sich aber nicht lesen",
                    "root",
                    "root",
                );
            };
            // every source line (`deb`, `deb-src`) has to be one of the wanted lines and every wanted line has to be there;
            // comments and blank lines do not count
            let effective = |t: &str| -> BTreeSet<String> {
                t.lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty() && !l.starts_with('#'))
                    .map(str::to_owned)
                    .collect()
            };
            if effective(&text) != effective(list_content) {
                return found(
                    Status::Differs,
                    "the source list is not exactly the wanted source line (a line is missing or another source is in it)",
                    "die Quellenliste ist nicht genau die gewünschte Quellenzeile (eine fehlt oder eine andere Quelle steht darin)",
                );
            }
            match p.key_colons(keyring_path.as_str()) {
                Some(r) if r.code == Some(0) => match key_verdict(&r.stdout, key_fingerprint) {
                    KeyVerdict::Pinned => plain_ok(),
                    KeyVerdict::Expired => found(
                        Status::Differs,
                        "the pinned signing key has expired or was revoked",
                        "der festgelegte Signaturschlüssel ist abgelaufen oder widerrufen",
                    ),
                    KeyVerdict::Empty | KeyVerdict::Other => found(
                        Status::Differs,
                        "the key file is not exactly the one key with the pinned fingerprint (another key is in it, or it is not there)",
                        "die Schlüsseldatei ist nicht genau der eine Schlüssel mit dem festgelegten Fingerabdruck (ein anderer Schlüssel steckt darin, oder er fehlt)",
                    ),
                },
                _ => gap(
                    "the fingerprint of the signing key could not be read",
                    "der Fingerabdruck des Signaturschlüssels ließ sich nicht lesen",
                    "gpg and a readable key file",
                    "gpg und eine lesbare Schlüsseldatei",
                ),
            }
        }
        StepKind::AptPackage { package } => {
            match ran(p, "dpkg-query", &["-W", "-f=${Status}", package.as_str()]) {
                Some(r) if r.code == Some(0) && r.stdout.trim() == "install ok installed" => {
                    plain_ok()
                }
                // `apt-get remove` (not purge) leaves `deinstall ok config-files`: the package is gone, only its configuration files stay
                Some(r)
                    if r.code == Some(0)
                        && (r.stdout.contains("not-installed")
                            || r.stdout.trim() == "deinstall ok config-files") =>
                {
                    found(
                        Status::Missing,
                        "the package is not installed",
                        "das Paket ist nicht installiert",
                    )
                }
                Some(r) if r.code == Some(0) => found(
                    Status::Differs,
                    "the package is in an unusual state (not fully installed)",
                    "das Paket ist in einem ungewöhnlichen Zustand (nicht vollständig installiert)",
                ),
                Some(r) if r.code == Some(1) => found(
                    Status::Missing,
                    "the package is not installed",
                    "das Paket ist nicht installiert",
                ),
                _ => gap(
                    "dpkg-query did not answer",
                    "dpkg-query hat nicht geantwortet",
                    "dpkg (a Debian or Ubuntu system)",
                    "dpkg (ein Debian- oder Ubuntu-System)",
                ),
            }
        }
        StepKind::File {
            path,
            source,
            mode,
            owner,
        } => {
            let want = match source {
                FileSource::Template { .. } => match step.rendered(params) {
                    Ok(c) => c,
                    Err(_) => {
                        return gap(
                            "a parameter this file needs was not given",
                            "ein Parameter, den diese Datei braucht, wurde nicht angegeben",
                            "--param name=value for the required parameters",
                            "--param name=wert für die nötigen Parameter",
                        );
                    }
                },
                FileSource::Secret { .. } => None,
            };
            match p.presence(path) {
                Presence::Present => {}
                Presence::Absent => {
                    return found(Status::Missing, "the file is not there", "die Datei fehlt");
                }
                Presence::Unknown => {
                    return gap(
                        "the file could not be looked at (no right to enter a folder)",
                        "die Datei ließ sich nicht ansehen (kein Recht, einen Ordner zu betreten)",
                        "root",
                        "root",
                    );
                }
            }
            if let Some(want) = want {
                let Some(have) = p.read(path) else {
                    return gap(
                        "the file exists but could not be read",
                        "die Datei ist da, ließ sich aber nicht lesen",
                        "root",
                        "root",
                    );
                };
                if have != want {
                    return found(
                        Status::Differs,
                        "the content differs from the template",
                        "der Inhalt weicht von der Vorlage ab",
                    );
                }
            }
            match ran(p, "stat", &["-c", "%a:%U:%G", path.as_str()]) {
                Some(r) if r.code == Some(0) => {
                    let line = r.stdout.trim();
                    let mut parts = line.splitn(2, ':');
                    let have_mode = parts.next().and_then(|m| u32::from_str_radix(m, 8).ok());
                    let have_owner = parts.next().unwrap_or("");
                    if have_mode != Some(*mode) {
                        found(
                            Status::Differs,
                            "the file mode differs",
                            "die Dateirechte weichen ab",
                        )
                    } else if have_owner != owner {
                        found(
                            Status::Differs,
                            "the file owner differs",
                            "der Besitzer der Datei weicht ab",
                        )
                    } else {
                        plain_ok()
                    }
                }
                _ => gap(
                    "the mode and owner of the file could not be read",
                    "Rechte und Besitzer der Datei ließen sich nicht lesen",
                    "stat",
                    "stat",
                ),
            }
        }
        StepKind::UnitEnabled { unit, start } => {
            let Some(r) = ran(p, "systemctl", &["is-enabled", unit.as_str()]) else {
                return gap(
                    "systemctl did not answer",
                    "systemctl hat nicht geantwortet",
                    "systemd",
                    "systemd",
                );
            };
            let state = first_word(&r.stdout);
            match state {
                "enabled" | "enabled-runtime" => {}
                "disabled" | "linked" | "linked-runtime" | "indirect" | "generated" | "static" => {
                    return found(
                        Status::Missing,
                        "the unit is not enabled",
                        "die Unit ist nicht aktiviert",
                    );
                }
                "masked" | "masked-runtime" | "bad" => {
                    return found(
                        Status::Differs,
                        "the unit is masked or broken",
                        "die Unit ist maskiert oder defekt",
                    );
                }
                // systemd 255 prints `not-found` on stdout (exit 4); older ones print the error on stderr
                "not-found" => {
                    return found(
                        Status::Missing,
                        "the unit does not exist",
                        "die Unit gibt es nicht",
                    );
                }
                "" if r.stderr.contains("No such file") || r.stderr.contains("not-found") => {
                    return found(
                        Status::Missing,
                        "the unit does not exist",
                        "die Unit gibt es nicht",
                    );
                }
                _ => {
                    return gap(
                        "the state of the unit could not be read",
                        "der Zustand der Unit ließ sich nicht lesen",
                        "systemd",
                        "systemd",
                    );
                }
            }
            if *start {
                match ran(p, "systemctl", &["is-active", unit.as_str()]) {
                    Some(a) if first_word(&a.stdout) == "active" => plain_ok(),
                    Some(a)
                        if matches!(
                            first_word(&a.stdout),
                            "inactive" | "failed" | "activating" | "deactivating"
                        ) =>
                    {
                        found(
                            Status::Differs,
                            "the unit is enabled but not running",
                            "die Unit ist aktiviert, läuft aber nicht",
                        )
                    }
                    _ => gap(
                        "whether the unit runs could not be read",
                        "ob die Unit läuft, ließ sich nicht lesen",
                        "systemd",
                        "systemd",
                    ),
                }
            } else {
                plain_ok()
            }
        }
        StepKind::FirewallAllow { port, proto } => {
            match p.presence(UFW) {
                Presence::Absent => {
                    return found(
                        Status::Ok,
                        "ufw is not installed: nothing this module manages blocks the port",
                        "ufw ist nicht installiert: nichts, was dieses Modul verwaltet, sperrt den Port",
                    );
                }
                Presence::Unknown => {
                    return gap(
                        "whether ufw is installed could not be looked at (no right to enter a folder)",
                        "ob ufw installiert ist, ließ sich nicht ansehen (kein Recht, einen Ordner zu betreten)",
                        "root",
                        "root",
                    );
                }
                Presence::Present => {}
            }
            let Some(r) = ran(p, "ufw", &["status"]) else {
                return gap(
                    "ufw did not answer",
                    "ufw hat nicht geantwortet",
                    "ufw",
                    "ufw",
                );
            };
            if r.code != Some(0) {
                return gap(
                    "ufw status needs root",
                    "ufw status braucht root",
                    "root",
                    "root",
                );
            }
            let first = r.stdout.lines().next().unwrap_or("");
            if first.contains("inactive") {
                return found(
                    Status::Ok,
                    "ufw is not active: nothing blocks the port",
                    "ufw ist nicht aktiv: nichts sperrt den Port",
                );
            }
            if !first.contains("active") {
                return gap(
                    "the output of ufw status was not understood",
                    "die Ausgabe von ufw status wurde nicht verstanden",
                    "a ufw that prints `Status: active`",
                    "ein ufw, das `Status: active` ausgibt",
                );
            }
            // IPv4 is what the step wants: a rule that exists only as `(v6)` does not open it. A rule for one source does not open it for everybody.
            let (mut allowed, mut blocked, mut one_source, mut v6_only, mut profile) =
                (false, false, false, false, false);
            for line in r.stdout.lines().skip(1) {
                match ufw_row(line, *port, *proto) {
                    Some(UfwRow::Port {
                        allow: true,
                        v6: false,
                        everyone: true,
                    }) => allowed = true,
                    Some(UfwRow::Port {
                        allow: true,
                        v6: false,
                        everyone: false,
                    }) => one_source = true,
                    Some(UfwRow::Port {
                        allow: true,
                        v6: true,
                        everyone: true,
                    }) => v6_only = true,
                    Some(UfwRow::Port {
                        allow: false,
                        v6: false,
                        everyone: true,
                    }) => blocked = true,
                    // a deny for one source or for IPv6 only does not close the port for everybody on IPv4
                    Some(UfwRow::Port { .. }) => {}
                    Some(UfwRow::Profile) => profile = true,
                    Some(UfwRow::Other) | None => {}
                }
            }
            if blocked {
                found(
                    Status::Differs,
                    "a rule denies the port",
                    "eine Regel sperrt den Port",
                )
            } else if allowed {
                plain_ok()
            } else if one_source {
                found(
                    Status::Differs,
                    "the port is allowed only from certain sources, not from everywhere",
                    "der Port ist nur von bestimmten Quellen erlaubt, nicht von überall",
                )
            } else if v6_only {
                found(
                    Status::Missing,
                    "the port is allowed for IPv6 only: no rule allows it for IPv4",
                    "der Port ist nur für IPv6 erlaubt: keine Regel erlaubt ihn für IPv4",
                )
            } else if profile {
                found(
                    Status::Missing,
                    "no rule allows the port (rules by app profile or in another form are not understood and do not count)",
                    "keine Regel erlaubt den Port (Regeln per App-Profil oder in anderer Form werden nicht verstanden und zählen nicht)",
                )
            } else {
                found(
                    Status::Missing,
                    "no rule allows the port",
                    "keine Regel erlaubt den Port",
                )
            }
        }
    }
}

/// What discovery says about the service of the module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceInfo {
    pub kind: Kind,
    /// `None`: the unit list could not be read, so it is not known.
    pub found: Option<bool>,
    pub id: Option<String>,
    pub state: Option<&'static str>,
    pub version: Option<String>,
}

pub struct StepCheck<'a> {
    pub step: &'a Step,
    pub finding: Finding,
}

pub struct CheckRun<'a> {
    pub service: ServiceInfo,
    pub steps: Vec<StepCheck<'a>>,
}

/// Runs every check of the module. Read only; the same fixed commands for every module of this version.
pub fn check<'a>(
    p: &dyn Probe,
    module: &'a Module,
    params: &BTreeMap<String, String>,
) -> CheckRun<'a> {
    let report = services::collect(p);
    let item = report.items.iter().find(|i| i.kind == module.service_kind);
    let service = ServiceInfo {
        kind: module.service_kind,
        found: match (item, report.systemd_read) {
            (Some(_), _) => Some(true),
            (None, true) => Some(false),
            (None, false) => None,
        },
        id: item.map(|i| i.id.clone()),
        state: item.map(|i| i.state.as_str()),
        version: item.and_then(|i| i.version.clone()),
    };
    let steps = module
        .steps
        .iter()
        .map(|s| StepCheck {
            step: s,
            finding: check_step(p, s, params),
        })
        .collect();
    CheckRun { service, steps }
}

// ---------------------------------------------------------------- output

fn params_json(params: &BTreeMap<String, String>) -> Value {
    json!(params)
}

fn service_json(s: &ServiceInfo) -> Value {
    json!({
        "kind": s.kind.as_str(),
        "found": s.found,
        "id": s.id,
        "state": s.state,
        "version": s.version,
    })
}

fn finding_json(f: &Finding) -> Value {
    let is_gap = f.status == Status::NotCollected;
    json!({
        "status": f.status.as_str(),
        "detail": if is_gap { Value::Null } else { json!(f.detail.as_ref().map(|d| d.0.as_ref())) },
        "reason": if is_gap { json!(f.detail.as_ref().map(|d| d.0.as_ref())) } else { Value::Null },
        "needs": if is_gap { json!(f.needs.as_ref().map(|d| d.0.as_ref())) } else { Value::Null },
    })
}

fn counts(steps: &[StepCheck]) -> Value {
    let n = |s: Status| steps.iter().filter(|c| c.finding.status == s).count();
    json!({
        "ok": n(Status::Ok),
        "missing": n(Status::Missing),
        "differs": n(Status::Differs),
        "not_collected": n(Status::NotCollected),
        "all_ok": steps.iter().all(|c| c.finding.status == Status::Ok),
    })
}

pub fn list_json() -> Value {
    let mods: Vec<Value> = EMBEDDED
        .iter()
        .filter_map(|e| load(e.name).and_then(Result::ok))
        .map(|m| {
            json!({
                "name": m.name,
                "version": m.version,
                "description": m.description.en,
                "service_kind": m.service_kind.as_str(),
                "params": m.params.iter().map(|p| json!({
                    "name": p.name,
                    "type": p.ty.as_str(),
                    "required": p.required,
                    "default": p.default,
                    "description": p.description.en,
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    json!({ "schema": LIST_SCHEMA, "modules": mods })
}

pub fn list_text(lang: Lang) -> String {
    let mut out = format!(
        "{}\n\n",
        lang.pick(
            "Vorlagen-Module in diesem Programm",
            "Template modules in this program"
        )
    );
    for e in EMBEDDED {
        match load(e.name) {
            Some(Ok(m)) => {
                out.push_str(&format!(
                    "  {:<10} v{}  {}\n",
                    m.name,
                    m.version,
                    m.description.pick(lang)
                ));
                for p in &m.params {
                    out.push_str(&format!(
                        "      --param {}=<{}>  {}{}\n",
                        p.name,
                        p.ty.as_str(),
                        p.description.pick(lang),
                        match (&p.default, p.required) {
                            (Some(d), _) => format!(" ({}: {d})", lang.pick("Standard", "default")),
                            (None, true) => format!(" ({})", lang.pick("nötig", "required")),
                            (None, false) => String::new(),
                        }
                    ));
                }
            }
            _ => out.push_str(&format!(
                "  {:<10} {}\n",
                e.name,
                lang.pick("(Manifest ungültig)", "(manifest invalid)")
            )),
        }
    }
    out.push_str(&format!(
        "\n{}\n",
        lang.pick(
            "Lesen: `stonewave module check <modul>` und `stonewave module plan <modul> --param name=wert`. Ändern (als root, mit dem plan_hash): `stonewave module apply <modul> --param name=wert --plan-hash <hash>` und `stonewave module remove <modul> --plan-hash <hash>`.",
            "Read: `stonewave module check <module>` and `stonewave module plan <module> --param name=value`. Change (as root, with the plan_hash): `stonewave module apply <module> --param name=value --plan-hash <hash>` and `stonewave module remove <module> --plan-hash <hash>`."
        )
    ));
    out
}

pub fn check_json(
    now: u64,
    m: &Module,
    params: &BTreeMap<String, String>,
    run: &CheckRun,
) -> Value {
    json!({
        "schema": CHECK_SCHEMA,
        "ts": now,
        "module": m.name,
        "version": m.version,
        "params": params_json(params),
        "service": service_json(&run.service),
        "steps": run.steps.iter().map(|c| {
            let mut v = finding_json(&c.finding);
            let o = v.as_object_mut().expect("object");
            o.insert("id".into(), json!(c.step.id));
            o.insert("kind".into(), json!(c.step.kind_name()));
            o.insert("check_needs_root".into(), json!(c.step.check_needs_root()));
            o.insert("touches".into(), json!(c.step.touches()));
            v
        }).collect::<Vec<_>>(),
        "summary": counts(&run.steps),
    })
}

fn service_line(s: &ServiceInfo, lang: Lang) -> String {
    let what = match s.found {
        Some(true) => format!(
            "{} ({}{})",
            lang.pick("ist schon da", "is already here"),
            s.state.unwrap_or(""),
            s.version
                .as_ref()
                .map(|v| format!(", {v}"))
                .unwrap_or_default()
        ),
        Some(false) => lang.pick("ist nicht da", "is not here").to_owned(),
        None => lang
            .pick(
                "unbekannt (die systemd-Liste ließ sich nicht lesen)",
                "not known (the systemd list could not be read)",
            )
            .to_owned(),
    };
    format!(
        "{}: {} {what}\n",
        lang.pick("Dienst", "Service"),
        s.kind.as_str()
    )
}

pub fn check_text(
    m: &Module,
    params: &BTreeMap<String, String>,
    run: &CheckRun,
    lang: Lang,
) -> String {
    let mut out = format!(
        "{} {} v{}\n{}\n\n",
        lang.pick("Modul", "Module"),
        m.name,
        m.version,
        lang.pick(
            "Es wird nur gelesen: Dieser Befehl ändert nichts.",
            "Read only: this command changes nothing."
        )
    );
    out.push_str(&service_line(&run.service, lang));
    if !params.is_empty() {
        let p: Vec<String> = params.iter().map(|(k, v)| format!("{k}={v}")).collect();
        out.push_str(&format!(
            "{}: {}\n",
            lang.pick("Parameter", "Parameters"),
            p.join(", ")
        ));
    }
    out.push('\n');
    for c in &run.steps {
        out.push_str(&format!(
            "  [{:<13}] {}  {}\n",
            c.finding.status.label(lang),
            c.step.id,
            c.step.description.pick(lang)
        ));
        if let Some((en, de)) = &c.finding.detail {
            out.push_str(&format!("      {}\n", lang.pick(de, en)));
        }
        if let Some((en, de)) = &c.finding.needs {
            out.push_str(&format!(
                "      {}: {}\n",
                lang.pick("nötig", "needs"),
                lang.pick(de, en)
            ));
        }
    }
    let ok = run
        .steps
        .iter()
        .filter(|c| c.finding.status == Status::Ok)
        .count();
    out.push_str(&format!(
        "\n{ok}/{} {}\n",
        run.steps.len(),
        lang.pick(
            "Schritte sind im gewünschten Zustand.",
            "steps are in the wanted state."
        )
    ));
    if run
        .steps
        .iter()
        .any(|c| c.finding.status == Status::NotCollected)
    {
        out.push_str(lang.pick(
            "Was nicht gelesen werden konnte, ist nicht „in Ordnung“ und nicht „fehlt“: es ist unbekannt.\n",
            "What could not be read is neither \"ok\" nor \"missing\": it is not known.\n",
        ));
    }
    out
}

/// What an apply would do for a step that is not in the wanted state: one fixed sentence per kind, with the constants of the manifest.
fn change_text(step: &Step, lang: Lang) -> String {
    match &step.kind {
        StepKind::AptRepo { list_path, keyring_path, .. } => lang.pick(
            format!("Signaturschlüssel nach {keyring_path} legen (Fingerabdruck geprüft) und {list_path} schreiben"),
            format!("put the signing key at {keyring_path} (fingerprint checked) and write {list_path}"),
        ),
        StepKind::AptPackage { package } => lang.pick(
            format!("Paket {package} installieren"),
            format!("install package {package}"),
        ),
        StepKind::File { path, source, mode, owner } => match source {
            FileSource::Template { .. } => lang.pick(
                format!("{path} aus der Vorlage schreiben (Rechte {}, Besitzer {owner})", mode_str(*mode)),
                format!("write {path} from the template (mode {}, owner {owner})", mode_str(*mode)),
            ),
            FileSource::Secret { .. } => lang.pick(
                format!("{path} anlegen, falls es fehlt: ein Geheimnis, das der Server selbst erzeugt (Rechte {}, Besitzer {owner}); es wird nie angezeigt", mode_str(*mode)),
                format!("create {path} if it is missing: a secret the server makes itself (mode {}, owner {owner}); it is never shown", mode_str(*mode)),
            ),
        },
        StepKind::UnitEnabled { unit, start } => lang.pick(
            format!("{unit} aktivieren{}", if *start { " und starten" } else { "" }),
            format!("enable {unit}{}", if *start { " and start it" } else { "" }),
        ),
        StepKind::FirewallAllow { port, proto } => lang.pick(
            format!("{port}/{} in ufw erlauben, falls ufw benutzt wird", proto.as_str()),
            format!("allow {port}/{} in ufw, if ufw is in use", proto.as_str()),
        ),
    }
}

pub struct Plan<'a> {
    pub hash: String,
    pub run: CheckRun<'a>,
}

/// The plan: what an apply would do, step by step, and the hash. Looks at the machine only the way `check` does.
pub fn plan<'a>(
    p: &dyn Probe,
    module: &'a Module,
    params: &BTreeMap<String, String>,
) -> Result<Plan<'a>, Vec<String>> {
    let (hash, _) = plan_hash(module, params)?;
    Ok(Plan {
        hash,
        run: check(p, module, params),
    })
}

pub fn plan_json(now: u64, m: &Module, params: &BTreeMap<String, String>, pl: &Plan) -> Value {
    let steps: Vec<Value> = pl
        .run
        .steps
        .iter()
        .map(|c| {
            let would = c.finding.status != Status::Ok;
            let mut v = finding_json(&c.finding);
            let o = v.as_object_mut().expect("object");
            o.insert("id".into(), json!(c.step.id));
            o.insert("kind".into(), json!(c.step.kind_name()));
            o.insert("needs_root".into(), json!(c.step.needs_root()));
            o.insert("touches".into(), json!(c.step.touches()));
            o.insert("generated_secret".into(), json!(c.step.secret()));
            o.insert("would_change".into(), json!(would));
            o.insert("change".into(), json!(change_text(c.step, Lang::En)));
            o.insert("on_remove".into(), json!(c.step.on_remove));
            v
        })
        .collect();
    json!({
        "schema": PLAN_SCHEMA,
        "ts": now,
        "module": m.name,
        "version": m.version,
        "params": params_json(params),
        "plan_hash": pl.hash,
        "remove_plan_hash": remove_plan_hash(m),
        "service": service_json(&pl.run.service),
        "needs_root": pl.run.steps.iter().any(|c| c.step.needs_root() && c.finding.status != Status::Ok),
        "steps": steps,
        "summary": counts(&pl.run.steps),
    })
}

pub fn plan_text(m: &Module, params: &BTreeMap<String, String>, pl: &Plan, lang: Lang) -> String {
    let mut out = format!(
        "{} {} v{}\n{}\n\n",
        lang.pick("Plan für Modul", "Plan for module"),
        m.name,
        m.version,
        lang.pick(
            "Es wird nur gelesen und gezeigt: Dieser Befehl ändert nichts. Eingerichtet wird mit `stonewave module apply <modul> --plan-hash <hash>` (als root).",
            "Read and show only: this command changes nothing. To set it up: `stonewave module apply <module> --plan-hash <hash>` (as root)."
        )
    );
    out.push_str(&service_line(&pl.run.service, lang));
    let p: Vec<String> = params.iter().map(|(k, v)| format!("{k}={v}")).collect();
    out.push_str(&format!(
        "{}: {}\n",
        lang.pick("Parameter", "Parameters"),
        p.join(", ")
    ));
    out.push_str(&format!("plan_hash: {}\n", pl.hash));
    out.push_str(&format!("remove_plan_hash: {}\n\n", remove_plan_hash(m)));
    for (i, c) in pl.run.steps.iter().enumerate() {
        let what = if c.finding.status == Status::Ok {
            lang.pick(
                "schon im Zustand, nichts zu tun",
                "already in the wanted state, nothing to do",
            )
            .to_owned()
        } else {
            change_text(c.step, lang)
        };
        out.push_str(&format!(
            "  {}. {}  [{}]{}\n      {what}\n",
            i + 1,
            c.step.id,
            c.finding.status.label(lang),
            if c.step.needs_root() {
                lang.pick("  (braucht root)", "  (needs root)")
            } else {
                ""
            }
        ));
        if let Some((en, de)) = &c.finding.needs {
            out.push_str(&format!(
                "      {}: {}\n",
                lang.pick("nötig", "needs"),
                lang.pick(de, en)
            ));
        }
    }
    out
}

// ---------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::time::Duration;

    // ---- made-up servers

    #[derive(Default)]
    struct Fake {
        files: HashMap<String, String>,
        /// existing files whose content is not readable
        hidden: BTreeSet<String>,
        /// paths that cannot be looked at at all (no right to enter a folder on the way)
        denied: BTreeSet<String>,
        cmds: HashMap<String, Ran>,
        asked: std::sync::Mutex<Vec<String>>,
    }

    fn ok(stdout: &str) -> Ran {
        Ran {
            code: Some(0),
            stdout: stdout.into(),
            stderr: String::new(),
        }
    }

    fn fail(code: i32, stderr: &str) -> Ran {
        Ran {
            code: Some(code),
            stdout: String::new(),
            stderr: stderr.into(),
        }
    }

    impl Fake {
        fn file(mut self, p: &str, t: &str) -> Self {
            self.files.insert(p.into(), t.into());
            self
        }
        fn deny(mut self, p: &str) -> Self {
            self.denied.insert(p.into());
            self
        }
        fn hide(mut self, p: &str) -> Self {
            self.hidden.insert(p.into());
            self
        }
        fn cmd(mut self, c: &str, r: Ran) -> Self {
            self.cmds.insert(c.into(), r);
            self
        }
    }

    impl Probe for Fake {
        fn read(&self, path: &str) -> Option<String> {
            if self.hidden.contains(path) {
                return None;
            }
            self.files.get(path).cloned()
        }
        fn exists(&self, path: &str) -> bool {
            self.files.contains_key(path) || self.hidden.contains(path)
        }
        fn presence(&self, path: &str) -> Presence {
            if self.denied.contains(path) {
                Presence::Unknown
            } else if self.exists(path) {
                Presence::Present
            } else {
                Presence::Absent
            }
        }
        fn run(&self, cmd: &str, args: &[&str]) -> Option<String> {
            self.run_checked(cmd, args).map(|r| r.stdout)
        }
        fn run_checked(&self, cmd: &str, args: &[&str]) -> Option<Ran> {
            let line = format!("{cmd} {}", args.join(" "));
            self.asked.lock().unwrap().push(line.clone());
            self.cmds.get(&line).cloned()
        }
        fn connect(&self, _: &str, _: u16) -> std::result::Result<Duration, String> {
            Err("not asked".into())
        }
        fn env(&self, _: &str) -> Option<String> {
            None
        }
    }

    /// A probe that tells the two ways of running a command apart.
    struct Which;

    impl Probe for Which {
        fn read(&self, _: &str) -> Option<String> {
            None
        }
        fn exists(&self, _: &str) -> bool {
            false
        }
        fn run(&self, _: &str, _: &[&str]) -> Option<String> {
            None
        }
        fn run_checked(&self, _: &str, _: &[&str]) -> Option<Ran> {
            None
        }
        fn run_fixed(&self, cmd: &str, _: &[&str]) -> Option<Ran> {
            Some(Ran {
                code: Some(0),
                stdout: format!("fixed {cmd}"),
                stderr: String::new(),
            })
        }
        fn connect(&self, _: &str, _: u16) -> std::result::Result<Duration, String> {
            Err("not asked".into())
        }
        fn env(&self, _: &str) -> Option<String> {
            None
        }
    }

    #[test]
    fn the_read_only_probes_of_a_check_run_the_fixed_way() {
        for cmd in ["stat", "systemctl", "dpkg-query", "ufw"] {
            let r = ran(&Which, cmd, &[]).expect("answered");
            assert_eq!(r.stdout, format!("fixed {cmd}"));
        }
    }

    const KEYRING: &str = "/usr/share/keyrings/caddy-stable-archive-keyring.gpg";
    const LIST: &str = "/etc/apt/sources.list.d/caddy-stable.list";
    const CADDYFILE: &str = "/etc/caddy/Caddyfile";
    const FP: &str = "65760C51EDEA2017CEA2CA15155B6D79CA56EA34";

    fn web() -> Module {
        load("web").expect("embedded").expect("valid")
    }

    fn params(extra: &[&str]) -> BTreeMap<String, String> {
        let mut v = vec!["domain=app.example.com".to_owned()];
        v.extend(extra.iter().map(|s| (*s).to_owned()));
        resolve_params(&web(), &v, true).expect("valid")
    }

    fn wanted_caddyfile(p: &BTreeMap<String, String>) -> String {
        let m = web();
        m.steps
            .iter()
            .find_map(|s| s.rendered(p).ok().flatten())
            .expect("a file")
    }

    /// A server where everything of the web module is in place.
    fn complete(p: &BTreeMap<String, String>) -> Fake {
        let m = web();
        let list = match &m.steps[0].kind {
            StepKind::AptRepo { list_content, .. } => list_content.clone(),
            _ => unreachable!(),
        };
        Fake::default()
            .file("/proc/self/status", "Uid:\t0\t0\t0\t0\n")
            .file(KEYRING, "binary")
            .file(LIST, &format!("# a comment\n\n{list}"))
            .file(CADDYFILE, &wanted_caddyfile(p))
            .file("/usr/sbin/ufw", "")
            .cmd(
                &format!("gpg --show-keys --with-colons {KEYRING}"),
                ok(&format!("tru::1:1:1:0:3:1:5\npub:-:255:22:155B6D79CA56EA34:1:::-:::scESC::::::23::0:\nfpr:::::::::{FP}:\nsub:e:255:22:531A6B20FA058A70:1:::::s::::::23:\nfpr:::::::::D59FC5219C50B989D95FCE4E531A6B20FA058A70:\n")),
            )
            .cmd("dpkg-query -W -f=${Status} caddy", ok("install ok installed"))
            .cmd("stat -c %a:%U:%G /etc/caddy/Caddyfile", ok("644:root:root\n"))
            .cmd("systemctl is-enabled caddy.service", ok("enabled\n"))
            .cmd("systemctl is-active caddy.service", ok("active\n"))
            .cmd("ufw status", ok("Status: active\n\nTo                         Action      From\n--                         ------      ----\n22/tcp                     ALLOW       Anywhere\n80/tcp                     ALLOW       Anywhere\n443/tcp                    ALLOW       Anywhere\n80/tcp (v6)                ALLOW       Anywhere (v6)\n"))
            .cmd(
                "systemctl list-units --type=service --all --no-legend --plain",
                ok("caddy.service loaded active running Caddy\n"),
            )
            .cmd("systemctl list-unit-files --type=service --no-legend --plain", ok(""))
            .cmd("ss -ltnpH", ok(""))
            .cmd("ss -ltnH", ok(""))
            .cmd("caddy version", ok("v2.8.4 h1:abc\n"))
    }

    fn statuses<'a>(r: &'a CheckRun<'a>) -> Vec<(&'a str, Status)> {
        r.steps
            .iter()
            .map(|c| (c.step.id.as_str(), c.finding.status))
            .collect()
    }

    // ---- the embedded modules

    #[test]
    fn every_embedded_manifest_parses_and_validates() {
        assert!(!EMBEDDED.is_empty());
        for e in EMBEDDED {
            let m = load(e.name)
                .expect("listed")
                .unwrap_or_else(|err| panic!("{}: {err}", e.name));
            assert_eq!(m.name, e.name);
        }
    }

    #[test]
    fn the_embedded_files_are_exactly_the_files_of_the_folders() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("templates");
        let mut on_disk: Vec<String> = Vec::new();
        for dir in std::fs::read_dir(&root).unwrap() {
            let dir = dir.unwrap();
            if !dir.file_type().unwrap().is_dir() {
                continue;
            }
            let name = dir.file_name().to_string_lossy().into_owned();
            for f in std::fs::read_dir(dir.path()).unwrap() {
                let f = f.unwrap().file_name().to_string_lossy().into_owned();
                on_disk.push(format!("{name}/{f}"));
            }
        }
        let mut embedded: Vec<String> = Vec::new();
        for e in EMBEDDED {
            embedded.push(format!("{}/module.json", e.name));
            for (f, _) in e.files {
                embedded.push(format!("{}/{f}", e.name));
            }
        }
        on_disk.sort();
        embedded.sort();
        assert_eq!(on_disk, embedded);
    }

    #[test]
    fn templates_hold_no_host_names_addresses_or_secrets() {
        for e in EMBEDDED {
            let mut all = vec![e.manifest];
            all.extend(e.files.iter().map(|(_, b)| *b));
            for t in all {
                for bad in ["BEGIN ", "password", "secret_key", "token="] {
                    assert!(!t.contains(bad), "{}: {bad}", e.name);
                }
                // addresses: only the documentation ranges and loopback may appear
                for w in t.split(|c: char| !(c.is_ascii_digit() || c == '.')) {
                    let parts: Vec<&str> = w.split('.').collect();
                    if parts.len() == 4 && parts.iter().all(|p| p.parse::<u8>().is_ok()) {
                        assert!(
                            w.starts_with("127.0.0.1")
                                || w.starts_with("192.0.2.")
                                || w.starts_with("198.51.100.")
                                || w.starts_with("203.0.113."),
                            "{}: {w}",
                            e.name
                        );
                    }
                }
            }
        }
    }

    // ---- bad manifests

    fn manifest_with(f: impl FnOnce(&mut Value)) -> Result<Module, String> {
        let e = &EMBEDDED[0];
        let mut v: Value = serde_json::from_str(e.manifest).unwrap();
        f(&mut v);
        Module::parse(&v.to_string(), &|n| {
            e.files.iter().find(|(f, _)| *f == n).map(|(_, b)| *b)
        })
    }

    #[test]
    fn a_bad_manifest_is_refused() {
        let err = manifest_with(|v| v["steps"][0]["kind"] = json!("shell")).unwrap_err();
        assert!(err.contains("unknown step kind"), "{err}");
        let err = manifest_with(|v| v["steps"][2]["path"] = json!("/etc/passwd")).unwrap_err();
        assert!(err.contains("allowed_paths"), "{err}");
        let err =
            manifest_with(|v| v["allowed_paths"][2] = json!("/etc/caddy/../shadow")).unwrap_err();
        assert!(err.contains("plain path"), "{err}");
        let err = manifest_with(|v| v["steps"][1]["extra"] = json!("x")).unwrap_err();
        assert!(err.contains("unknown key"), "{err}");
        let err = manifest_with(|v| v["steps"][2]["template"] = json!("missing.tmpl")).unwrap_err();
        assert!(err.contains("does not exist"), "{err}");
        let err = manifest_with(|v| v["schema"] = json!("stonewave.module/9")).unwrap_err();
        assert!(err.contains("schema"), "{err}");
        let err = manifest_with(|v| v["steps"][0]["key_fingerprint"] = json!("abcd")).unwrap_err();
        assert!(err.contains("fingerprint"), "{err}");
        let err = manifest_with(|v| v["steps"][1]["on_remove"] = json!("rm -rf")).unwrap_err();
        assert!(err.contains("on_remove"), "{err}");
        let err = manifest_with(|v| v["steps"][4]["id"] = json!("package")).unwrap_err();
        assert!(err.contains("used twice"), "{err}");
        let err = manifest_with(|v| v["steps"][2]["mode"] = json!("0666")).unwrap_err();
        assert!(err.contains("mode"), "{err}");
        let err = manifest_with(|v| v["params"][1]["default"] = json!("x;y")).unwrap_err();
        assert!(err.contains("default"), "{err}");
    }

    #[test]
    fn a_template_may_only_use_declared_parameters() {
        let ps = web().params;
        assert!(
            check_template("site {{nope}} {\n}\n", &ps)
                .unwrap_err()
                .contains("not declared")
        );
        assert!(check_template("{{domain}} {{\n", &ps).is_err());
        assert!(
            check_template("{{?email}}\nx\n", &ps)
                .unwrap_err()
                .contains("not closed")
        );
        assert!(check_template("{{/}}\n", &ps).is_err());
        // an optional parameter without default outside its block could be empty
        assert!(
            check_template("email {{email}}\n", &ps)
                .unwrap_err()
                .contains("optional")
        );
        assert!(check_template("{{?email}}\nemail {{email}}\n{{/}}\n{{domain}}\n", &ps).is_ok());
        assert!(check_template("a }} b\n", &ps).is_err());
    }

    fn secret_manifest(mode: &str, remove: &str) -> Result<Module, String> {
        manifest_with(|v| {
            v["allowed_paths"]
                .as_array_mut()
                .unwrap()
                .push(json!("/etc/caddy/api.key"));
            v["steps"].as_array_mut().unwrap().push(json!({
                "id": "api-key", "kind": "file",
                "description": {"en": "A key", "de": "Ein Schlüssel"},
                "path": "/etc/caddy/api.key", "secret": {"bytes": 32, "encoding": "hex"},
                "mode": mode, "owner": "root:root", "on_remove": remove
            }));
        })
    }

    #[test]
    fn a_generated_secret_is_a_file_with_mode_600_that_stays() {
        assert!(secret_manifest("0600", "keep").is_ok());
        assert!(
            secret_manifest("0644", "keep")
                .unwrap_err()
                .contains("0600")
        );
        assert!(
            secret_manifest("0600", "delete")
                .unwrap_err()
                .contains("on_remove")
        );
    }

    #[test]
    fn a_secret_never_reaches_the_plan_the_hash_or_the_check() {
        let m = secret_manifest("0600", "keep").unwrap();
        let ps = params(&[]);
        let input = plan_input(&m, &ps).unwrap();
        assert!(
            input.contains(r#""secret":{"bytes":32,"encoding":"hex"}"#),
            "{input}"
        );
        // a server with a key file whose content cannot be read, and whose mode is right
        let p = complete(&ps)
            .file("/etc/caddy/api.key", "SECRET-CONTENT")
            .cmd("stat -c %a:%U:%G /etc/caddy/api.key", ok("600:root:root\n"));
        let run = check(&p, &m, &ps);
        let c = run.steps.last().unwrap();
        assert_eq!(c.finding.status, Status::Ok);
        let json = check_json(1, &m, &ps, &run).to_string();
        assert!(!json.contains("SECRET-CONTENT"));
        let pl = plan(&p, &m, &ps).unwrap();
        let text = plan_text(&m, &ps, &pl, Lang::En) + &plan_json(1, &m, &ps, &pl).to_string();
        assert!(!text.contains("SECRET-CONTENT"));
        // the file content is never even asked for
        assert!(
            !p.asked.lock().unwrap().iter().any(|c| c.contains("cat ")),
            "no command reads it"
        );
        // a wrong mode on the key file is reported
        let p = complete(&ps)
            .file("/etc/caddy/api.key", "x")
            .cmd("stat -c %a:%U:%G /etc/caddy/api.key", ok("644:root:root\n"));
        assert_eq!(
            check(&p, &m, &ps).steps.last().unwrap().finding.status,
            Status::Differs
        );
    }

    // ---- parameters

    #[test]
    fn good_values_pass_each_type() {
        assert!(ParamType::Domain.validate("example.com"));
        assert!(ParamType::Domain.validate("app.example.com"));
        assert!(ParamType::Port.validate("8080"));
        assert!(ParamType::Port.validate("65535"));
        assert!(ParamType::Email.validate("admin@example.com"));
        assert!(ParamType::HostPort.validate("127.0.0.1:8080"));
        assert!(ParamType::HostPort.validate("app:3000"));
        assert!(ParamType::Word.validate("my-app_2"));
        assert!(ParamType::Bool.validate("true") && ParamType::Bool.validate("false"));
    }

    #[test]
    fn bad_values_are_refused_for_every_type() {
        let bad_domains = [
            "",
            "example",
            "Example.com",
            "example.com;ls",
            "exa mple.com",
            "example.com\n",
            "a..b.com",
            "-a.example.com",
            "a.example.com/",
            "../example.com",
            "{{domain}}.com",
            "example.123",
            "ex_ample.com",
            "example.com:443",
        ];
        for d in bad_domains {
            assert!(!ParamType::Domain.validate(d), "{d:?}");
        }
        for pt in [
            "0",
            "65536",
            "-1",
            "80;",
            " 80",
            "8 0",
            "080",
            "1e3",
            "",
            "99999999999",
        ] {
            assert!(!ParamType::Port.validate(pt), "{pt:?}");
        }
        for e in [
            "admin",
            "@example.com",
            "a b@example.com",
            "a;b@example.com",
            "a@example",
            "a@@example.com",
            "admin@example.com\n",
            "a..b@example.com",
            ".a@example.com",
            "a/b@example.com",
            "a@{{x}}.com",
        ] {
            assert!(!ParamType::Email.validate(e), "{e:?}");
        }
        for h in [
            "127.0.0.1",
            "127.0.0.1:0",
            "127.0.0.1:99999",
            "999.0.0.1:80",
            "a/b:80",
            "a..b:80",
            "127.0.0.1:80;ls",
            "a b:80",
            ":80",
            "host:80\n",
            "{{x}}:80",
            "../x:80",
            "a:b:80",
        ] {
            assert!(!ParamType::HostPort.validate(h), "{h:?}");
        }
        for w in [
            "",
            "A",
            "1a",
            "a b",
            "a;b",
            "a/b",
            "a..b",
            "a\nb",
            "{{a}}",
            &"a".repeat(33),
        ] {
            assert!(!ParamType::Word.validate(w), "{w:?}");
        }
        for b in ["yes", "TRUE", "1", ""] {
            assert!(!ParamType::Bool.validate(b), "{b:?}");
        }
    }

    #[test]
    fn param_words_are_checked_and_never_echoed() {
        let m = web();
        let g = |s: &[&str]| {
            resolve_params(
                &m,
                &s.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>(),
                true,
            )
        };
        let ok = g(&["domain=example.com"]).unwrap();
        assert_eq!(ok["upstream"], "127.0.0.1:8080");
        assert!(!ok.contains_key("email"));
        let ok = g(&[
            "domain=example.com",
            "email=admin@example.com",
            "upstream=127.0.0.1:3000",
        ])
        .unwrap();
        assert_eq!(ok["upstream"], "127.0.0.1:3000");
        for bad in [
            "domain=example.com;rm -rf /",
            "domain=ex\nample.com",
            "domain={{upstream}}",
            "domain=../etc",
            "domain=a/b.com",
            "domain=",
            "nodomain",
        ] {
            let e = g(&[bad]).unwrap_err();
            assert!(
                !e.en.contains("rm -rf")
                    && !e.de.contains("rm -rf")
                    && !e.en.contains("{{upstream}}"),
                "{e:?}"
            );
        }
        assert!(
            g(&["upstream=127.0.0.1:80"])
                .unwrap_err()
                .en
                .contains("required")
        );
        assert!(
            g(&["domain=example.com", "domain=example.org"])
                .unwrap_err()
                .en
                .contains("twice")
        );
        assert!(
            g(&["domain=example.com", "other=x"])
                .unwrap_err()
                .en
                .contains("no such parameter")
        );
        // without need_all (check), the missing required one is left out
        assert!(
            !resolve_params(&m, &[], false)
                .unwrap()
                .contains_key("domain")
        );
    }

    #[test]
    fn values_reach_the_template_and_nothing_else() {
        let p = params(&["email=admin@example.com"]);
        let c = wanted_caddyfile(&p);
        assert!(c.contains("email admin@example.com"), "{c}");
        assert!(c.contains("app.example.com {"), "{c}");
        assert!(c.contains("reverse_proxy 127.0.0.1:8080"), "{c}");
        assert!(!c.contains("{{"));
        let c = wanted_caddyfile(&params(&[]));
        assert!(!c.contains("email"), "{c}");
    }

    // ---- the plan hash

    #[test]
    fn the_plan_hash_is_deterministic_and_follows_the_parameters() {
        let m = web();
        let a = plan_hash(&m, &params(&[])).unwrap();
        let b = plan_hash(&m, &params(&[])).unwrap();
        assert_eq!(a, b);
        assert_eq!(a.0.len(), 64);
        assert!(
            a.0.chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        );
        // the same values spelled as a default give the same hash
        assert_eq!(
            plan_hash(&m, &params(&["upstream=127.0.0.1:8080"]))
                .unwrap()
                .0,
            a.0
        );
        assert_ne!(
            plan_hash(&m, &params(&["upstream=127.0.0.1:9090"]))
                .unwrap()
                .0,
            a.0
        );
        assert_ne!(
            plan_hash(&m, &params(&["email=admin@example.com"]))
                .unwrap()
                .0,
            a.0
        );
        let other = resolve_params(&m, &["domain=example.com".to_owned()], true).unwrap();
        assert_ne!(plan_hash(&m, &other).unwrap().0, a.0);
        // a changed step changes it too
        let mut m2 = m.clone();
        m2.version = "2".into();
        assert_ne!(plan_hash(&m2, &params(&[])).unwrap().0, a.0);
        let mut m3 = m.clone();
        m3.steps[1].on_remove = "keep".into();
        assert_ne!(plan_hash(&m3, &params(&[])).unwrap().0, a.0);
    }

    #[test]
    fn the_plan_hash_does_not_depend_on_what_the_machine_looks_like() {
        let ps = params(&[]);
        let m = web();
        let empty = plan(&Fake::default(), &m, &ps).unwrap();
        let full = plan(&complete(&ps), &m, &ps).unwrap();
        assert_eq!(empty.hash, full.hash);
    }

    #[test]
    fn the_hashed_bytes_are_the_documented_canonical_json() {
        let m = web();
        let input = plan_input(&m, &params(&[])).unwrap();
        assert!(input.starts_with(r#"{"module":"web","params":{"domain":"app.example.com","upstream":"127.0.0.1:8080"},"schema":"stonewave.plan/1","steps":[{"id":"apt-repo","key_fingerprint":"#), "{input}");
        assert!(input.ends_with(r#""version":"1"}"#), "{input}");
        assert_eq!(
            crate::relay::sha256_hex(input.as_bytes()),
            plan_hash(&m, &params(&[])).unwrap().0
        );
        // keys come out sorted, whatever order the value was built in
        let v = json!({"b": 1, "a": {"d": [2, {"z": 1, "y": 2}], "c": "x\ny"}});
        assert_eq!(
            canonical_json(&v),
            r#"{"a":{"c":"x\ny","d":[2,{"y":2,"z":1}]},"b":1}"#
        );
    }

    #[test]
    fn the_remove_plan_hash_comes_from_the_manifest_alone_in_reverse_order() {
        let m = web();
        let input = remove_plan_input(&m);
        assert!(input.starts_with(r#"{"module":"web","schema":"stonewave.remove_plan/1","steps":[{"id":"firewall-https","kind":"firewall_allow","on_remove":"delete_rule","touches":["port:443/tcp"]},"#), "{input}");
        assert!(input.ends_with(r#"{"id":"apt-repo","kind":"apt_repo","on_remove":"delete","touches":["path:/usr/share/keyrings/caddy-stable-archive-keyring.gpg","path:/etc/apt/sources.list.d/caddy-stable.list"]}],"version":"1"}"#), "{input}");
        assert_eq!(
            remove_plan_hash(&m),
            crate::relay::sha256_hex(input.as_bytes())
        );
        // no parameter is in it, and it is not the apply hash
        assert!(!input.contains("example.com"));
        assert_ne!(remove_plan_hash(&m), plan_hash(&m, &params(&[])).unwrap().0);
        // a changed `on_remove` is another plan
        let mut m2 = web();
        m2.steps[1].on_remove = "keep".into();
        assert_ne!(remove_plan_hash(&m2), remove_plan_hash(&m));
        // `module plan` prints it
        let ps = params(&[]);
        let pl = plan(&complete(&ps), &m, &ps).unwrap();
        assert_eq!(
            plan_json(1, &m, &ps, &pl)["remove_plan_hash"],
            remove_plan_hash(&m)
        );
        assert!(plan_text(&m, &ps, &pl, Lang::En).contains(&remove_plan_hash(&m)));
    }

    // ---- check against made-up servers

    #[test]
    fn nothing_installed_says_missing_and_the_service_is_not_there() {
        let ps = params(&[]);
        let p = Fake::default()
            .file("/proc/self/status", "Uid:\t0\t0\t0\t0\n")
            .cmd(
                "dpkg-query -W -f=${Status} caddy",
                fail(1, "dpkg-query: no packages found matching caddy"),
            )
            .cmd(
                "systemctl is-enabled caddy.service",
                fail(
                    1,
                    "Failed to get unit file state for caddy.service: No such file or directory",
                ),
            )
            .cmd(
                "systemctl list-units --type=service --all --no-legend --plain",
                ok(""),
            )
            .cmd(
                "systemctl list-unit-files --type=service --no-legend --plain",
                ok(""),
            )
            .cmd("ss -ltnpH", ok(""));
        let m = web();
        let run = check(&p, &m, &ps);
        assert_eq!(run.service.found, Some(false));
        assert_eq!(
            statuses(&run),
            [
                ("apt-repo", Status::Missing),
                ("package", Status::Missing),
                ("caddyfile", Status::Missing),
                ("service", Status::Missing),
                // no ufw here: nothing blocks the ports
                ("firewall-http", Status::Ok),
                ("firewall-https", Status::Ok),
            ]
        );
        assert_eq!(counts(&run.steps)["all_ok"], false);
    }

    #[test]
    fn a_complete_server_is_all_ok_and_the_service_is_found() {
        let ps = params(&[]);
        let p = complete(&ps);
        let m = web();
        let run = check(&p, &m, &ps);
        assert_eq!(run.service.found, Some(true));
        assert_eq!(run.service.id.as_deref(), Some("systemd:caddy.service"));
        assert_eq!(run.service.version.as_deref(), Some("2.8.4"));
        assert!(
            run.steps.iter().all(|c| c.finding.status == Status::Ok),
            "{:?}",
            statuses(&run)
        );
        assert_eq!(counts(&run.steps)["all_ok"], true);
    }

    #[test]
    fn a_changed_caddyfile_differs_and_its_content_is_never_shown() {
        let ps = params(&[]);
        let p = complete(&ps).file(
            CADDYFILE,
            "other.example.org {\n\tfile_server\n}\n# token=abc123\n",
        );
        let m = web();
        let run = check(&p, &m, &ps);
        assert_eq!(run.steps[2].finding.status, Status::Differs);
        let all = check_json(1, &m, &ps, &run).to_string() + &check_text(&m, &ps, &run, Lang::En);
        assert!(!all.contains("abc123") && !all.contains("file_server"));
        // a wrong mode or owner differs as well
        let p = complete(&ps).cmd(
            "stat -c %a:%U:%G /etc/caddy/Caddyfile",
            ok("666:root:root\n"),
        );
        assert_eq!(check(&p, &m, &ps).steps[2].finding.status, Status::Differs);
        let p = complete(&ps).cmd("stat -c %a:%U:%G /etc/caddy/Caddyfile", ok("644:sam:sam\n"));
        assert_eq!(check(&p, &m, &ps).steps[2].finding.status, Status::Differs);
    }

    #[test]
    fn the_other_steps_report_what_is_wrong() {
        let ps = params(&[]);
        let m = web();
        // the key is not the pinned one
        let p = complete(&ps).cmd(&format!("gpg --show-keys --with-colons {KEYRING}"), ok("pub:-:255:22:AAAA:1:::-:::scESC::::::23::0:\nfpr:::::::::AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA:\n"));
        assert_eq!(check(&p, &m, &ps).steps[0].finding.status, Status::Differs);
        // the pinned fingerprint only as a subkey does not count
        let p = complete(&ps).cmd(&format!("gpg --show-keys --with-colons {KEYRING}"), ok(&format!("pub:-:255:22:AAAA:1:::-:::scESC::::::23::0:\nfpr:::::::::AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA:\nsub:e:255:22:BBBB:1:::::s::::::23:\nfpr:::::::::{FP}:\n")));
        assert_eq!(check(&p, &m, &ps).steps[0].finding.status, Status::Differs);
        // the list lacks the line
        let p = complete(&ps).file(LIST, "# nothing\n");
        assert_eq!(check(&p, &m, &ps).steps[0].finding.status, Status::Differs);
        // enabled but stopped; disabled; masked
        let p = complete(&ps).cmd("systemctl is-active caddy.service", ok("inactive\n"));
        assert_eq!(check(&p, &m, &ps).steps[3].finding.status, Status::Differs);
        let p = complete(&ps).cmd("systemctl is-enabled caddy.service", ok("disabled\n"));
        assert_eq!(check(&p, &m, &ps).steps[3].finding.status, Status::Missing);
        let p = complete(&ps).cmd("systemctl is-enabled caddy.service", ok("masked\n"));
        assert_eq!(check(&p, &m, &ps).steps[3].finding.status, Status::Differs);
        // ufw active without the rules, with a deny, and inactive
        let p = complete(&ps).cmd("ufw status", ok("Status: active\n\nTo   Action  From\n--   ------  ----\n22/tcp  ALLOW  Anywhere\n443/tcp  DENY  Anywhere\n"));
        let run = check(&p, &m, &ps);
        assert_eq!(run.steps[4].finding.status, Status::Missing);
        assert_eq!(run.steps[5].finding.status, Status::Differs);
        let p = complete(&ps).cmd("ufw status", ok("Status: inactive\n"));
        assert_eq!(check(&p, &m, &ps).steps[4].finding.status, Status::Ok);
        // a half-installed package
        let p = complete(&ps).cmd(
            "dpkg-query -W -f=${Status} caddy",
            ok("install ok half-configured"),
        );
        assert_eq!(check(&p, &m, &ps).steps[1].finding.status, Status::Differs);
        // removed but not purged (`apt-get remove`): the package is not installed, only its configuration files are left
        let p = complete(&ps).cmd(
            "dpkg-query -W -f=${Status} caddy",
            ok("deinstall ok config-files"),
        );
        assert_eq!(check(&p, &m, &ps).steps[1].finding.status, Status::Missing);
        // only one of key and list
        let mut p = complete(&ps);
        p.files.remove(LIST);
        assert_eq!(check(&p, &m, &ps).steps[0].finding.status, Status::Differs);
    }

    fn gpg_cmd() -> String {
        format!("gpg --show-keys --with-colons {KEYRING}")
    }

    #[test]
    fn the_key_file_has_to_hold_exactly_the_pinned_key() {
        let ps = params(&[]);
        let m = web();
        let other = "pub:-:255:22:AAAA:1:::-:::scESC::::::23::0:\nfpr:::::::::AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA:\n";
        let pinned =
            format!("pub:-:255:22:155B6D79CA56EA34:1:::-:::scESC::::::23::0:\nfpr:::::::::{FP}:\n");
        // the pinned key plus another one: apt would trust both
        let p = complete(&ps).cmd(&gpg_cmd(), ok(&format!("{pinned}{other}")));
        let f = check(&p, &m, &ps).steps[0].finding.clone();
        assert_eq!(f.status, Status::Differs);
        assert!(f.detail.unwrap().0.contains("exactly"));
        // either order
        let p = complete(&ps).cmd(&gpg_cmd(), ok(&format!("{other}{pinned}")));
        assert_eq!(check(&p, &m, &ps).steps[0].finding.status, Status::Differs);
        // an empty key file
        let p = complete(&ps).cmd(&gpg_cmd(), ok(""));
        assert_eq!(check(&p, &m, &ps).steps[0].finding.status, Status::Differs);
        // the pinned key twice is still only the pinned key
        let p = complete(&ps).cmd(&gpg_cmd(), ok(&format!("{pinned}{pinned}")));
        assert_eq!(check(&p, &m, &ps).steps[0].finding.status, Status::Ok);
    }

    #[test]
    fn an_expired_or_revoked_primary_key_differs_with_a_fixed_reason() {
        let ps = params(&[]);
        let m = web();
        for v in ["e", "r"] {
            let p = complete(&ps).cmd(
                &gpg_cmd(),
                ok(&format!(
                    "pub:{v}:255:22:155B6D79CA56EA34:1:::-:::scESC::::::23::0:\nfpr:::::::::{FP}:\n"
                )),
            );
            let f = check(&p, &m, &ps).steps[0].finding.clone();
            assert_eq!(f.status, Status::Differs, "{v}");
            assert!(f.detail.unwrap().0.contains("expired or was revoked"));
        }
    }

    #[test]
    fn an_extra_source_line_in_the_list_differs_but_comments_and_blank_lines_do_not() {
        let ps = params(&[]);
        let m = web();
        let list = match &m.steps[0].kind {
            StepKind::AptRepo { list_content, .. } => list_content.clone(),
            _ => unreachable!(),
        };
        for extra in [
            "deb https://packages.example.org/debian stable main\n",
            "deb [trusted=yes] http://203.0.113.9/repo any main\n",
            "deb-src [signed-by=/usr/share/keyrings/caddy-stable-archive-keyring.gpg] https://dl.cloudsmith.io/public/caddy/stable/deb/debian any-version main\n",
        ] {
            let p = complete(&ps).file(LIST, &format!("{list}{extra}"));
            let f = check(&p, &m, &ps).steps[0].finding.clone();
            assert_eq!(f.status, Status::Differs, "{extra}");
        }
        let p = complete(&ps).file(LIST, &format!("# one\n\n{list}\n# two\n"));
        assert_eq!(check(&p, &m, &ps).steps[0].finding.status, Status::Ok);
    }

    #[test]
    fn a_path_that_cannot_be_looked_at_is_not_collected_and_a_missing_one_is_missing() {
        let ps = params(&[]);
        let m = web();
        // the parent folder cannot be entered: not "missing"
        let mut p = complete(&ps).deny(CADDYFILE).deny(KEYRING);
        p.files.remove(CADDYFILE);
        let run = check(&p, &m, &ps);
        for i in [0, 2] {
            let f = &run.steps[i].finding;
            assert_eq!(f.status, Status::NotCollected, "{i}");
            assert_eq!(f.needs.as_ref().unwrap().0, "root");
        }
        assert_eq!(run.steps[1].finding.status, Status::Ok);
        // a path that is really not there stays missing
        let mut p = complete(&ps);
        p.files.remove(CADDYFILE);
        assert_eq!(check(&p, &m, &ps).steps[2].finding.status, Status::Missing);
    }

    #[test]
    fn the_real_probe_tells_no_such_path_from_a_path_that_is_there() {
        let sys = &crate::doctor::SYSTEM;
        let here = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
        assert_eq!(sys.presence(here), Presence::Present);
        let gone = concat!(env!("CARGO_MANIFEST_DIR"), "/no-such-folder-here/file");
        assert_eq!(sys.presence(gone), Presence::Absent);
    }

    #[test]
    fn a_comment_at_the_end_of_a_ufw_row_is_not_a_source() {
        let ps = params(&[]);
        let m = web();
        let run = |rows: &str| {
            let t = format!(
                "Status: active

To                         Action      From
--                         ------      ----
{rows}"
            );
            let p = complete(&ps).cmd("ufw status", ok(&t));
            let r = check(&p, &m, &ps);
            (r.steps[4].finding.status, r.steps[5].finding.status)
        };
        // as `ufw allow 80/tcp comment web` is printed
        assert_eq!(
            run(
                "80/tcp                     ALLOW       Anywhere                   # web
443/tcp                    ALLOW       Anywhere                   # web, tls
"
            ),
            (Status::Ok, Status::Ok)
        );
        assert_eq!(
            run(
                "80/tcp                     ALLOW IN    Anywhere                   # web
80/tcp (v6)                ALLOW IN    Anywhere (v6)              # web
443/tcp                    LIMIT       Anywhere #tls
"
            ),
            (Status::Ok, Status::Ok)
        );
        // an IPv6 row with a comment alone still does not open IPv4
        assert_eq!(
            run(
                "80,443/tcp (v6)            ALLOW       Anywhere (v6)              # both
"
            ),
            (Status::Missing, Status::Missing)
        );
        // a rule for one source with a comment is still a rule for one source
        assert_eq!(
            run(
                "80/tcp                     ALLOW       192.0.2.1                  # office
"
            ),
            (Status::Differs, Status::Missing)
        );
        // a deny with a comment is a deny (for everybody it wins over an allow); one for a single source is ignored
        assert_eq!(
            run(
                "80/tcp                     DENY        Anywhere                   # blocked
80/tcp                     ALLOW       Anywhere
"
            )
            .0,
            Status::Differs
        );
        assert_eq!(
            run(
                "80/tcp                     DENY        198.51.100.7               # abuse
80/tcp                     ALLOW       Anywhere
"
            )
            .0,
            Status::Ok
        );
        // the comment never has to look like a row
        assert_eq!(
            run("80/tcp                     ALLOW       Anywhere                   # ALLOW 443/tcp DENY
").0,
            Status::Ok
        );
    }

    #[test]
    fn a_secret_key_or_a_key_without_a_fingerprint_is_not_the_pin() {
        let pin = "65760C51EDEA2017CEA2CA15155B6D79CA56EA34";
        let good = format!(
            "tru::1:1:1:0:3:1:5
pub:-:4096:1:155B6D79CA56EA34:1459530465:::-:::scSC::::::23::0:
fpr:::::::::{pin}:
"
        );
        assert_eq!(key_verdict(&good, pin), KeyVerdict::Pinned);
        // the pinned key plus a block whose primary is a secret key
        let sec = format!(
            "{good}sec:-:4096:1:0000000000000001:1459530465:::-:::scSC::::::23::0:
fpr:::::::::0000000000000000000000000000000000000001:
"
        );
        assert_eq!(key_verdict(&sec, pin), KeyVerdict::Other);
        // a secret key alone, with the pinned fingerprint
        let alone = format!(
            "sec:-:4096:1:155B6D79CA56EA34:1459530465:::-:::scSC::::::23::0:
fpr:::::::::{pin}:
"
        );
        assert_eq!(key_verdict(&alone, pin), KeyVerdict::Other);
        // a secret subkey, a certificate record
        let ssb = format!(
            "{good}ssb:-:4096:1:ABA1F9B8875A6661:1609276560::::::s::::::23:
"
        );
        assert_eq!(key_verdict(&ssb, pin), KeyVerdict::Other);
        let crt = format!(
            "{good}crt:-:4096:1:155B6D79CA56EA34:1459530465:::-:::scSC:
"
        );
        assert_eq!(key_verdict(&crt, pin), KeyVerdict::Other);
        // a public primary without a fingerprint next to the pinned one
        let bare = format!(
            "{good}pub:-:4096:1:0000000000000002:1459530465:::-:::scSC::::::23::0:
"
        );
        assert_eq!(key_verdict(&bare, pin), KeyVerdict::Other);
        // nothing at all is still "empty"
        assert_eq!(
            key_verdict(
                "tru::1:1:1:0:3:1:5
",
                pin
            ),
            KeyVerdict::Empty
        );
    }

    #[test]
    fn ufw_rows_in_the_forms_ufw_prints_are_understood() {
        let ps = params(&[]);
        let m = web();
        let status = |rows: &str| {
            format!(
                "Status: active\n\nTo                         Action      From\n--                         ------      ----\n{rows}"
            )
        };
        let run = |rows: &str| {
            let p = complete(&ps).cmd("ufw status", ok(&status(rows)));
            let r = check(&p, &m, &ps);
            (r.steps[4].finding.status, r.steps[5].finding.status)
        };
        // a list of ports in one rule
        assert_eq!(
            run("80,443/tcp                 ALLOW       Anywhere\n"),
            (Status::Ok, Status::Ok)
        );
        // an IPv6 row alone does not open the port for IPv4
        assert_eq!(
            run("80,443/tcp (v6)            ALLOW       Anywhere (v6)\n"),
            (Status::Missing, Status::Missing)
        );
        assert_eq!(
            run(
                "80,443/tcp                 ALLOW       Anywhere\n80,443/tcp (v6)            ALLOW       Anywhere (v6)\n"
            ),
            (Status::Ok, Status::Ok)
        );
        // an allow for one source is not open to everybody
        assert_eq!(
            run(
                "80/tcp                     ALLOW       192.0.2.1\n443/tcp                    ALLOW       203.0.113.0/24\n"
            ),
            (Status::Differs, Status::Differs)
        );
        // outbound and routed rules are not inbound
        assert_eq!(
            run(
                "80/tcp                     ALLOW OUT   Anywhere\n443/tcp                    ALLOW FWD   Anywhere\n"
            ),
            (Status::Missing, Status::Missing)
        );
        // `ALLOW IN` is inbound, and `LIMIT` admits connections (it is not a block)
        assert_eq!(
            run(
                "80/tcp                     ALLOW IN    Anywhere\n443/tcp                    LIMIT       Anywhere\n"
            ),
            (Status::Ok, Status::Ok)
        );
        // a deny for one source does not close the port for everybody
        assert_eq!(
            run("80/tcp                     DENY        198.51.100.7\n80/tcp                     ALLOW       Anywhere\n")
            .0,
            Status::Ok
        );
        // a range
        assert_eq!(
            run(
                "70:90/tcp                  ALLOW       Anywhere\n443                        ALLOW       Anywhere\n"
            ),
            (Status::Ok, Status::Ok)
        );
        // the other protocol, or other ports, do not count
        assert_eq!(
            run(
                "80/udp                     ALLOW       Anywhere\n443:500/udp             ALLOW       Anywhere\n"
            ),
            (Status::Missing, Status::Missing)
        );
        assert_eq!(
            run("8000:9000/tcp              ALLOW       Anywhere\n"),
            (Status::Missing, Status::Missing)
        );
        // a deny inside a range wins over nothing, and over an allow
        assert_eq!(
            run(
                "400:500/tcp                DENY        Anywhere\n443/tcp                   ALLOW       Anywhere\n"
            ),
            (Status::Missing, Status::Differs)
        );
        // an app profile cannot be read: it does not match, and the note says so
        let p = complete(&ps).cmd(
            "ufw status",
            ok(&status("Caddy HTTPS                ALLOW       Anywhere\n")),
        );
        let f = check(&p, &m, &ps).steps[4].finding.clone();
        assert_eq!(f.status, Status::Missing);
        assert!(f.detail.unwrap().0.contains("app profile"));
    }

    #[test]
    fn a_unit_that_systemd_reports_as_not_found_is_missing() {
        // systemd 255 answers `not-found` on stdout with exit code 4 (nothing on stderr)
        let ps = params(&[]);
        let m = web();
        let mut r = ok("not-found\n");
        r.code = Some(4);
        let p = complete(&ps).cmd("systemctl is-enabled caddy.service", r);
        let f = check(&p, &m, &ps).steps[3].finding.clone();
        assert_eq!(f.status, Status::Missing);
        assert_eq!(f.detail.unwrap().0, "the unit does not exist");
    }

    #[test]
    fn whether_ufw_is_installed_is_asked_with_presence() {
        let ps = params(&[]);
        let m = web();
        // not installed: ok, and the sentence says so
        let mut p = complete(&ps);
        p.files.remove("/usr/sbin/ufw");
        let f = check(&p, &m, &ps).steps[4].finding.clone();
        assert_eq!(f.status, Status::Ok);
        assert!(f.detail.unwrap().0.contains("not installed"));
        // a folder that cannot be entered is not "not installed"
        let p = complete(&ps).deny("/usr/sbin/ufw");
        let f = check(&p, &m, &ps).steps[4].finding.clone();
        assert_eq!(f.status, Status::NotCollected);
        assert_eq!(f.needs.unwrap().0, "root");
    }

    #[test]
    fn a_required_parameter_may_not_sit_in_an_optional_block_or_be_one() {
        let ps = web().params;
        let e = check_template("{{?domain}}\nx\n{{/}}\n", &ps).unwrap_err();
        assert!(e.contains("required"), "{e}");
        let e = check_template("{{?email}}\n{{domain}}\n{{/}}\n", &ps).unwrap_err();
        assert!(e.contains("required parameter `domain`"), "{e}");
        // at manifest load as well
        let bad = Module::parse(EMBEDDED[0].manifest, &|_| {
            Some(
                "{{?domain}}
x
{{/}}
",
            )
        });
        assert!(bad.unwrap_err().contains("required"));
    }

    #[test]
    fn without_rights_what_cannot_be_read_is_not_collected_never_missing() {
        let ps = params(&[]);
        let m = web();
        let p = complete(&ps)
            .file("/proc/self/status", "Uid:\t1000\t1000\t1000\t1000\n")
            .hide(CADDYFILE)
            .hide(LIST)
            .cmd(
                "ufw status",
                fail(1, "ERROR: You need to be root to run this script"),
            );
        let run = check(&p, &m, &ps);
        assert_eq!(
            statuses(&run),
            [
                ("apt-repo", Status::NotCollected),
                ("package", Status::Ok),
                ("caddyfile", Status::NotCollected),
                ("service", Status::Ok),
                ("firewall-http", Status::NotCollected),
                ("firewall-https", Status::NotCollected),
            ]
        );
        let j = check_json(1, &m, &ps, &run);
        let fw = &j["steps"][4];
        assert_eq!(fw["status"], "not_collected");
        assert_eq!(fw["needs"], "root");
        assert!(fw["reason"].as_str().unwrap().contains("root"));
        assert!(fw["detail"].is_null());
        assert_eq!(j["summary"]["not_collected"], 4);
        assert_eq!(j["summary"]["all_ok"], false);
        assert!(check_text(&m, &ps, &run, Lang::En).contains("not known"));
        // commands that did not answer at all
        let nothing = Fake::default();
        let run = check(&nothing, &m, &ps);
        assert_eq!(run.service.found, None);
        assert_eq!(run.steps[1].finding.status, Status::NotCollected);
        assert_eq!(run.steps[3].finding.status, Status::NotCollected);
    }

    #[test]
    fn a_missing_required_parameter_makes_the_file_check_not_collected() {
        let m = web();
        let ps = resolve_params(&m, &[], false).unwrap();
        let p = complete(&params(&[]));
        let run = check(&p, &m, &ps);
        assert_eq!(run.steps[2].finding.status, Status::NotCollected);
        assert_eq!(run.steps[1].finding.status, Status::Ok);
    }

    #[test]
    fn a_check_and_a_plan_only_run_fixed_read_only_commands() {
        let ps = params(&[]);
        let m = web();
        let p = complete(&ps);
        let _ = plan(&p, &m, &ps).unwrap();
        let allowed = [
            "systemctl list-units",
            "systemctl list-unit-files",
            "systemctl is-enabled caddy.service",
            "systemctl is-active caddy.service",
            "ss -ltn",
            "caddy version",
            "gpg --show-keys --with-colons",
            "dpkg-query -W -f=${Status} caddy",
            "stat -c %a:%U:%G /etc/caddy/Caddyfile",
            "ufw status",
        ];
        for c in p.asked.lock().unwrap().iter() {
            assert!(
                allowed.iter().any(|a| c.starts_with(a)),
                "unexpected command: {c}"
            );
        }
        // the parameter values never reach a command
        assert!(
            !p.asked
                .lock()
                .unwrap()
                .iter()
                .any(|c| c.contains("example.com"))
        );
    }

    // ---- plan and output

    #[test]
    fn a_plan_says_what_changes_and_which_steps_need_root() {
        let ps = params(&["email=admin@example.com"]);
        let m = web();
        let pl = plan(&Fake::default(), &m, &ps).unwrap();
        let j = plan_json(5, &m, &ps, &pl);
        assert_eq!(j["schema"], PLAN_SCHEMA);
        assert_eq!(j["plan_hash"].as_str().unwrap().len(), 64);
        assert_eq!(j["needs_root"], true);
        let steps = j["steps"].as_array().unwrap();
        assert_eq!(steps.len(), 6);
        for s in steps {
            assert_eq!(s["needs_root"], true);
            assert!(s["change"].as_str().unwrap().len() > 5);
            assert!(!s["touches"].as_array().unwrap().is_empty());
        }
        assert_eq!(steps[2]["touches"][0], "path:/etc/caddy/Caddyfile");
        // a complete server needs nothing
        let pl = plan(&complete(&ps), &m, &ps).unwrap();
        let j = plan_json(5, &m, &ps, &pl);
        assert_eq!(j["needs_root"], false);
        assert!(
            j["steps"]
                .as_array()
                .unwrap()
                .iter()
                .all(|s| s["would_change"] == false)
        );
        // the plan needs the required parameter
        assert!(
            plan(
                &Fake::default(),
                &m,
                &resolve_params(&m, &[], false).unwrap()
            )
            .is_err()
        );
    }

    #[test]
    fn the_texts_exist_in_both_languages_and_the_json_does_not_depend_on_them() {
        let ps = params(&[]);
        let m = web();
        let p = complete(&ps).cmd("systemctl is-enabled caddy.service", ok("disabled\n"));
        let run = check(&p, &m, &ps);
        let de = check_text(&m, &ps, &run, Lang::De);
        let en = check_text(&m, &ps, &run, Lang::En);
        assert!(
            de.contains("Es wird nur gelesen") && de.contains("fehlt"),
            "{de}"
        );
        assert!(en.contains("Read only") && en.contains("missing"), "{en}");
        let pl = plan(&p, &m, &ps).unwrap();
        assert!(plan_text(&m, &ps, &pl, Lang::De).contains("braucht root"));
        assert!(plan_text(&m, &ps, &pl, Lang::En).contains("needs root"));
        assert!(
            list_text(Lang::De).contains("Standard") && list_text(Lang::En).contains("default")
        );
        let l = list_json();
        assert_eq!(l["schema"], LIST_SCHEMA);
        assert_eq!(l["modules"][0]["name"], "web");
        assert_eq!(l["modules"][0]["params"][0]["name"], "domain");
        assert_eq!(l["modules"][0]["params"][1]["default"], "127.0.0.1:8080");
    }

    #[test]
    fn every_kind_names_a_service_kind_that_discovery_knows() {
        for e in EMBEDDED {
            let m = load(e.name).unwrap().unwrap();
            assert_eq!(Kind::parse(m.service_kind.as_str()), Some(m.service_kind));
        }
    }
}
