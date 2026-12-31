//! `stonewave setup` and `stonewave revoke`: the deterministic base setup of a server.
//!
//! Every step looks first and changes only what is missing, so a second run changes nothing. All
//! effects go through [`Sys`], so the steps run against a made-up server in the tests and, with
//! `--dry-run`, against the real one without touching it. The trust list of admin devices comes from
//! a file for now (`--trust-file`); Wave does not hand keys over yet.
//!
//! What is set up: an agent user without sudo, a trust list, a second sshd that only listens on
//! 127.0.0.1 and takes certificates for that one user (the server's own sshd stays untouched), the
//! daemon service, an audit log and a health check. Nothing here opens a port to the outside.

use crate::b64;
use crate::doctor::{Check, Level};
use crate::lang::Lang;
use crate::sshport;

pub const BIN: &str = "/usr/local/bin/stonewave";
pub const ETC: &str = "/etc/stonewave";
pub const ETC_SSH: &str = "/etc/stonewave/ssh";
pub const VAR_LIB: &str = "/var/lib/stonewave";
pub const VAR_LOG: &str = "/var/log/stonewave";
pub const AGENT_USER: &str = "stonewave-agent";
pub const AGENT_HOME: &str = "/var/lib/stonewave-agent";
pub const DAEMON_USER: &str = "stonewave";
/// The usual port of the agent sshd. Where somebody else holds it, setup takes another one (see [`crate::sshport`]).
pub const AGENT_PORT: u16 = 2222;

/// Root's note that this server has no SSH for agents (`setup --no-agent-ssh`). Only root can write the folder.
pub const NO_AGENT_SSH: &str = "/etc/stonewave/ssh/no_agent_ssh";
pub const TRUST: &str = "/etc/stonewave/ssh/trusted_admin_cas";
pub const SSHD_CONFIG: &str = "/etc/stonewave/ssh/sshd_config";
pub const PRINCIPALS_DIR: &str = "/etc/stonewave/ssh/principals";
pub const KRL: &str = "/etc/stonewave/ssh/revoked_keys";
/// Certificates revoked one by one, a plain list (`<serial> <fingerprint of the signer>` per line) that the forced command of the agent sshd reads.
/// `stonewave admin revoke-cert` writes it, and the standard revocation list ([`KRL`]) next to it.
pub const REVOKED_SERIALS: &str = "/etc/stonewave/ssh/revoked_serials";
pub const HOST_KEY: &str = "/etc/stonewave/ssh/ssh_host_ed25519_key";
pub const SSHD_UNIT: &str = "/etc/systemd/system/stonewave-sshd.service";
pub const DAEMON_UNIT: &str = "/etc/systemd/system/stonewaved.service";
pub const LOGROTATE: &str = "/etc/logrotate.d/stonewave";
pub const LOGROTATE_OWN: &str = "/etc/logrotate.d/stonewave-logs";
/// The optional own-logs step: where the daemon and the agent sshd write, and the drop-ins that tell systemd so.
pub const DAEMON_LOG: &str = "/var/log/stonewave/stonewaved.log";
pub const SSHD_LOG: &str = "/var/log/stonewave/stonewave-sshd.log";
/// Rotated copies go here: root only, so the agent never reads more than the two live files.
pub const LOG_OLD_DIR: &str = "/var/log/stonewave/old";
pub const DAEMON_DROPIN_DIR: &str = "/etc/systemd/system/stonewaved.service.d";
pub const DAEMON_DROPIN: &str = "/etc/systemd/system/stonewaved.service.d/stonewave-logs.conf";
pub const SSHD_DROPIN_DIR: &str = "/etc/systemd/system/stonewave-sshd.service.d";
pub const SSHD_DROPIN: &str = "/etc/systemd/system/stonewave-sshd.service.d/stonewave-logs.conf";
pub const STATE: &str = "/var/lib/stonewave/state.json";
pub const SERVER_KEY: &str = "/var/lib/stonewave/server.key";
pub const SERVER_IDENTITY: &str = "/var/lib/stonewave/server.json";
pub const AUDIT: &str = "/var/log/stonewave/audit.jsonl";
pub const SSHD_BIN: &str = "/usr/sbin/sshd";

/// What the agent may do right after connecting: read. More only with a signature of an admin device.
pub const DEFAULT_PRINCIPALS: [&str; 3] = ["sw.read", "sw.logs", "sw.health"];
/// Groups that would give the agent user power it must not have.
const FORBIDDEN_GROUPS: [&str; 6] = ["sudo", "admin", "wheel", "root", "adm", "docker"];

// ------------------------------------------------------------------ the machine

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stat {
    pub mode: u32,
    pub user: String,
    pub group: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub ok: bool,
    pub out: String,
}

/// Everything setup does to or asks of the machine.
pub trait Sys {
    fn read(&self, path: &str) -> Option<String>;
    fn exists(&self, path: &str) -> bool;
    fn stat(&self, path: &str) -> Option<Stat>;
    /// Writes the whole file with this mode, never visible half written or with looser rights.
    fn write(&self, path: &str, content: &str, mode: u32) -> Result<(), String>;
    /// Creates the folder (and parents) and sets the mode of the last part.
    fn mkdir(&self, path: &str, mode: u32) -> Result<(), String>;
    fn remove(&self, path: &str);
    fn run(&self, cmd: &str, args: &[&str]) -> Run;
    /// Whether something listens on 127.0.0.1:port.
    fn listening(&self, port: u16) -> bool;
    /// Waits a moment (used between two looks at something that needs time to come up).
    fn pause(&self, ms: u64);
    fn euid(&self) -> u32;
    /// Whether the path itself is a symbolic link (not what it points to).
    fn is_symlink(&self, path: &str) -> bool;
    /// Sets the mode of the regular file at this path, never of whatever a link put there in the meantime: the file is opened
    /// first and must still be the one the path names.
    fn chmod_file(&self, path: &str, mode: u32) -> Result<(), String>;
}

/// One thing setup did, or would do with `--dry-run`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change(pub String);

/// The state of one step after it ran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Was already in place.
    Kept(String),
    /// Changed (or would change) these things.
    Changed(Vec<Change>),
    /// A person has to look at it; nothing was forced.
    Attention(String),
}

pub struct Ctx<'a> {
    pub sys: &'a dyn Sys,
    pub dry: bool,
    /// The language of the lines a person reads (the changes, the errors). Log lines and files are always English.
    pub lang: Lang,
    pub changes: Vec<Change>,
}

type R<T> = Result<T, String>;

impl<'a> Ctx<'a> {
    pub fn new(sys: &'a dyn Sys, dry: bool, lang: Lang) -> Ctx<'a> {
        Ctx {
            sys,
            dry,
            lang,
            changes: Vec::new(),
        }
    }

    pub(crate) fn note(&mut self, what: impl Into<String>) {
        self.changes.push(Change(what.into()));
    }

    /// Runs a command that changes something. In a dry run it is only noted.
    fn act(&mut self, what: impl Into<String>, cmd: &str, args: &[&str]) -> R<()> {
        self.note(what);
        if self.dry {
            return Ok(());
        }
        let r = self.sys.run(cmd, args);
        if r.ok {
            Ok(())
        } else {
            Err(format!("{cmd} {}: {}", args.join(" "), first_line(&r.out)))
        }
    }

    /// chmod on an opened file, so a link swapped in after the check changes nothing else.
    fn chmod(&mut self, what: impl Into<String>, mode: u32, path: &str) -> R<()> {
        self.note(what);
        if self.dry {
            return Ok(());
        }
        self.sys
            .chmod_file(path, mode)
            .map_err(|e| format!("chmod {mode:04o} {path}: {e}"))
    }

    /// Setup runs as root and some of the folders it works in belong to the daemon's user. A link planted there must never
    /// make root change the owner or mode of something else, so such a path is refused.
    fn refuse_symlink(&self, path: &str) -> R<()> {
        if self.sys.is_symlink(path) {
            return Err(self.lang.pick(
                format!("{path} ist ein symbolischer Link: abgelehnt (entferne ihn und starte noch einmal)"),
                format!("{path} is a symbolic link: refused (remove it and run again)"),
            ));
        }
        Ok(())
    }

    /// chown that never follows a link.
    fn chown(&self, who: &str, path: &str) -> R<()> {
        self.refuse_symlink(path)?;
        let r = self.sys.run("chown", &["-h", who, path]);
        if r.ok {
            Ok(())
        } else {
            Err(format!("chown {who} {path}: {}", first_line(&r.out)))
        }
    }

    fn matches(&self, path: &str, mode: u32, owner: (&str, &str)) -> bool {
        self.sys
            .stat(path)
            .is_some_and(|s| s.mode == mode && s.user == owner.0 && s.group == owner.1)
    }

    /// The file has exactly this content, mode and owner. Returns whether it had to change.
    pub(crate) fn file(
        &mut self,
        path: &str,
        content: &str,
        mode: u32,
        owner: (&str, &str),
    ) -> R<bool> {
        let same = self.sys.read(path).as_deref() == Some(content);
        if same && self.matches(path, mode, owner) {
            return Ok(false);
        }
        let exists = self.sys.exists(path);
        self.note(match (exists, self.lang) {
            (true, Lang::De) => format!("aktualisieren: {path}"),
            (false, Lang::De) => format!("anlegen: {path}"),
            (true, Lang::En) => format!("update {path}"),
            (false, Lang::En) => format!("create {path}"),
        });
        if self.dry {
            return Ok(true);
        }
        self.sys.write(path, content, mode)?;
        self.chown(&format!("{}:{}", owner.0, owner.1), path)?;
        Ok(true)
    }

    /// Like [`file`], but a candidate is tested with `check` first and the old file stays when it fails.
    fn file_checked(
        &mut self,
        path: &str,
        content: &str,
        mode: u32,
        owner: (&str, &str),
        check: &dyn Fn(&str) -> Run,
    ) -> R<bool> {
        if self.sys.read(path).as_deref() == Some(content) && self.matches(path, mode, owner) {
            return Ok(false);
        }
        if self.dry {
            return self.file(path, content, mode, owner);
        }
        let candidate = format!("{path}.new");
        self.sys.write(&candidate, content, 0o600)?;
        let tested = check(&candidate);
        if !tested.ok {
            self.sys.remove(&candidate);
            return Err(self.lang.pick(
                format!(
                    "die neue Datei {path} besteht ihre Prüfung nicht: {}",
                    first_line(&tested.out)
                ),
                format!(
                    "the new {path} does not pass its check: {}",
                    first_line(&tested.out)
                ),
            ));
        }
        self.sys.remove(&candidate);
        self.file(path, content, mode, owner)
    }

    pub(crate) fn dir(&mut self, path: &str, mode: u32, owner: (&str, &str)) -> R<bool> {
        if self.sys.exists(path) && self.matches(path, mode, owner) {
            return Ok(false);
        }
        let exists = self.sys.exists(path);
        self.note(match (exists, self.lang) {
            (true, Lang::De) => format!("Rechte korrigieren: {path}/"),
            (false, Lang::De) => format!("anlegen: {path}/"),
            (true, Lang::En) => format!("fix rights of {path}/"),
            (false, Lang::En) => format!("create {path}/"),
        });
        if self.dry {
            return Ok(true);
        }
        self.refuse_symlink(path)?;
        self.sys.mkdir(path, mode)?;
        self.chown(&format!("{}:{}", owner.0, owner.1), path)?;
        Ok(true)
    }
}

pub(crate) fn first_line(s: &str) -> String {
    s.lines().next().unwrap_or("").chars().take(200).collect()
}

pub(crate) fn finish(ctx: Ctx<'_>, kept: &str) -> Outcome {
    if ctx.changes.is_empty() {
        Outcome::Kept(kept.to_owned())
    } else {
        Outcome::Changed(ctx.changes)
    }
}

// ------------------------------------------------------------------ the trust list

/// A public key an admin device is known by. Only these two key types: they are what the devices make
/// (P-256 in a secure chip, or Ed25519 elsewhere) and what sshd takes as a certificate authority.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustKey {
    pub kind: String,
    pub key: String,
    pub device: String,
}

const KEY_TYPES: [&str; 2] = ["ecdsa-sha2-nistp256", "ssh-ed25519"];
const DEVICE_PREFIX: &str = "stonewave-device:";

fn clean_device(raw: &str) -> String {
    let s: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || " ._-".contains(c) {
                c
            } else {
                '_'
            }
        })
        .take(60)
        .collect();
    s.trim().to_owned()
}

/// `type base64 [device name]`. The key is checked for real: its own length-prefixed type name must
/// match the type in front of it, so a line cannot carry something else than it says.
pub fn parse_key_line(line: &str, fallback_name: &str) -> R<TrustKey> {
    parse_key_line_in(line, fallback_name, Lang::En)
}

/// [`parse_key_line`] with the reason in the reader's language.
pub fn parse_key_line_in(line: &str, fallback_name: &str, lang: Lang) -> R<TrustKey> {
    let mut parts = line.split_whitespace();
    let kind = parts
        .next()
        .ok_or_else(|| lang.pick("leere Zeile", "empty line").to_owned())?;
    let key = parts.next().ok_or_else(|| {
        lang.pick(
            "nach dem Schlüsseltyp fehlt der Schlüssel",
            "no key after the key type",
        )
        .to_owned()
    })?;
    if !KEY_TYPES.contains(&kind) {
        return Err(lang.pick(
            format!(
                "Schlüsseltyp {kind} ist nicht erlaubt (nur ecdsa-sha2-nistp256 oder ssh-ed25519)"
            ),
            format!("key type {kind} is not allowed (ecdsa-sha2-nistp256 or ssh-ed25519 only)"),
        ));
    }
    let blob = b64::decode(key).ok_or_else(|| {
        lang.pick(
            "der Schlüssel ist kein gültiges Base64",
            "the key is not valid base64",
        )
        .to_owned()
    })?;
    if blob.len() < 4 {
        return Err(lang
            .pick("der Schlüssel ist zu kurz", "the key is too short")
            .to_owned());
    }
    let n = u32::from_be_bytes([blob[0], blob[1], blob[2], blob[3]]) as usize;
    if blob.get(4..4 + n) != Some(kind.as_bytes()) {
        return Err(lang
            .pick(
                "der Schlüssel passt nicht zu seinem Schlüsseltyp",
                "the key does not belong to its key type",
            )
            .to_owned());
    }
    let rest: Vec<&str> = parts.collect();
    let joined = rest.join(" ");
    let mut name = clean_device(joined.strip_prefix(DEVICE_PREFIX).unwrap_or(&joined));
    if name.is_empty() {
        name = fallback_name.to_owned();
    }
    Ok(TrustKey {
        kind: kind.to_owned(),
        key: key.to_owned(),
        device: name,
    })
}

/// A file with one public key per line (`#` starts a comment).
pub fn parse_trust_file(text: &str, lang: Lang) -> R<Vec<TrustKey>> {
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let k =
            parse_key_line_in(line, &format!("device-{}", out.len() + 1), lang).map_err(|e| {
                lang.pick(
                    format!("Zeile {}: {e}", i + 1),
                    format!("line {}: {e}", i + 1),
                )
            })?;
        out.push(k);
    }
    Ok(out)
}

fn render_key(k: &TrustKey) -> String {
    format!("{} {} {DEVICE_PREFIX}{}", k.kind, k.key, k.device)
}

/// The trust list file as it is on the server. Lines that do not parse are dropped, never kept blindly.
pub fn read_trust(text: &str) -> Vec<TrustKey> {
    text.lines()
        .filter(|l| !l.trim().is_empty() && !l.trim().starts_with('#'))
        .filter_map(|l| parse_key_line(l, "device").ok())
        .collect()
}

/// Numbers of the lines in the trust file that stonewave cannot read (other key types, options, typos). Setup and revoke
/// rewrite the file from what they understand, so they must not touch a file that holds something else.
pub fn foreign_lines(text: &str) -> Vec<usize> {
    text.lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty() && !l.trim().starts_with('#'))
        .filter(|(_, l)| parse_key_line(l, "device").is_err())
        .map(|(i, _)| i + 1)
        .collect()
}

/// The trust file has lines stonewave cannot read. `revoking`: the step is a revoke, which keeps those lines and says that this server
/// still trusts them.
pub(crate) fn foreign_message(lines: &[usize], lang: Lang, revoking: bool) -> String {
    let nums = lines
        .iter()
        .map(usize::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    match (lang, revoking) {
        (Lang::De, false) => format!(
            "In {TRUST} stehen Zeilen ({nums}), die Stonewave nicht versteht (kein ssh-ed25519- oder ecdsa-sha2-nistp256-Schlüssel ohne Optionen). Die Datei wurde nicht verändert: korrigiere oder entferne sie von Hand"
        ),
        (Lang::De, true) => format!(
            "In {TRUST} stehen Zeilen ({nums}), die Stonewave nicht versteht (kein ssh-ed25519- oder ecdsa-sha2-nistp256-Schlüssel ohne Optionen). Sie wurden behalten: korrigiere oder entferne sie von Hand; bis dahin akzeptiert dieser Server weiter Anmeldungen, die mit diesen Zeilen unterschrieben wurden"
        ),
        (Lang::En, false) => format!(
            "{TRUST} has line(s) {nums} that stonewave does not understand (not an ssh-ed25519 or ecdsa-sha2-nistp256 key without options). It was left as it is: fix or remove them by hand"
        ),
        (Lang::En, true) => format!(
            "{TRUST} has line(s) {nums} that stonewave does not understand (not an ssh-ed25519 or ecdsa-sha2-nistp256 key without options). They were kept: fix or remove them by hand; until then this server still trusts them as certificate authorities"
        ),
    }
}

/// "1 Admin-Gerät" / "2 Admin-Geräte" (English: "admin device(s)").
fn admin_devices(n: usize, lang: Lang) -> String {
    match (lang, n) {
        (Lang::De, 1) => "1 Admin-Gerät".to_owned(),
        (Lang::De, n) => format!("{n} Admin-Geräte"),
        (Lang::En, n) => format!("{n} admin device(s)"),
    }
}

/// The trust file without the keys stonewave itself manages; comments and every line it does not understand stay.
fn without_our_keys(text: &str) -> String {
    let mut out = String::new();
    for l in text.lines() {
        let t = l.trim();
        if t.is_empty() || t.starts_with('#') || parse_key_line(l, "device").is_err() {
            out.push_str(l);
            out.push('\n');
        }
    }
    out
}

pub(crate) fn render_trust(keys: &[TrustKey]) -> String {
    let mut s = String::from(
        "# Admin devices this server trusts as certificate authorities (one public key per line).\n\
         # Managed by stonewave; `sudo stonewave revoke` empties it.\n",
    );
    for k in keys {
        s.push_str(&render_key(k));
        s.push('\n');
    }
    s
}

// ------------------------------------------------------------------ generated files

pub fn sshd_config(port: u16) -> String {
    format!(
        "# Stonewave agent SSH. Written by `stonewave setup`; changes are overwritten.\n\
         # Only listens on this machine; the daemon connects outbound and hands connections to it.\n\
         Port {port}\n\
         ListenAddress 127.0.0.1\n\
         HostKey {HOST_KEY}\n\
         PidFile /run/stonewave-sshd.pid\n\
         AllowUsers {AGENT_USER}\n\
         AuthorizedKeysFile none\n\
         PermitUserRC no\n\
         PermitRootLogin no\n\
         PasswordAuthentication no\n\
         KbdInteractiveAuthentication no\n\
         PubkeyAuthentication yes\n\
         AuthenticationMethods publickey\n\
         PermitEmptyPasswords no\n\
         TrustedUserCAKeys {TRUST}\n\
         AuthorizedPrincipalsFile {PRINCIPALS_DIR}/%u\n\
         RevokedKeys {KRL}\n\
         ExposeAuthInfo yes\n\
         ForceCommand {BIN} agent-shell\n\
         PermitTTY no\n\
         X11Forwarding no\n\
         AllowTcpForwarding no\n\
         DisableForwarding yes\n\
         AllowAgentForwarding no\n\
         PermitTunnel no\n\
         GatewayPorts no\n\
         PermitUserEnvironment no\n\
         MaxAuthTries 3\n\
         LoginGraceTime 20\n\
         ClientAliveInterval 30\n\
         ClientAliveCountMax 3\n\
         LogLevel VERBOSE\n\
         UsePAM yes\n"
    )
}

pub fn principals() -> String {
    let mut s =
        String::from("# Rights an agent certificate may carry on this server (upper limit).\n");
    for p in DEFAULT_PRINCIPALS {
        s.push_str(p);
        s.push('\n');
    }
    s
}

pub fn sshd_unit() -> String {
    format!(
        "[Unit]\n\
         Description=Stonewave agent SSH (127.0.0.1 only, certificates only)\n\
         After=network.target\n\
         StartLimitIntervalSec=300\n\
         StartLimitBurst=10\n\
         \n\
         [Service]\n\
         ExecStartPre=/usr/bin/install -d -m 0755 /run/sshd\n\
         ExecStartPre={SSHD_BIN} -t -f {SSHD_CONFIG}\n\
         ExecStart={SSHD_BIN} -D -e -f {SSHD_CONFIG}\n\
         Restart=on-failure\n\
         RestartSec=3\n\
         \n\
         [Install]\n\
         WantedBy=multi-user.target\n"
    )
}

pub fn daemon_unit() -> String {
    format!(
        "[Unit]\n\
         Description=Stonewave daemon (only connects outbound, executes nothing)\n\
         After=network-online.target\n\
         Wants=network-online.target\n\
         \n\
         [Service]\n\
         User={DAEMON_USER}\n\
         Group={DAEMON_USER}\n\
         ExecStart={BIN} daemon\n\
         Restart=always\n\
         RestartSec=5\n\
         RestartPreventExitStatus=78\n\
         NoNewPrivileges=yes\n\
         CapabilityBoundingSet=\n\
         AmbientCapabilities=\n\
         ProtectSystem=strict\n\
         ReadWritePaths={VAR_LIB} {ETC_SSH}\n\
         ProtectHome=yes\n\
         PrivateTmp=yes\n\
         PrivateDevices=yes\n\
         ProtectKernelTunables=yes\n\
         ProtectKernelModules=yes\n\
         ProtectControlGroups=yes\n\
         RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX\n\
         RestrictNamespaces=yes\n\
         RestrictSUIDSGID=yes\n\
         LockPersonality=yes\n\
         SystemCallArchitectures=native\n\
         UMask=0077\n\
         \n\
         [Install]\n\
         WantedBy=multi-user.target\n"
    )
}

pub fn logrotate() -> String {
    format!(
        "{AUDIT} {{\n    weekly\n    rotate 52\n    compress\n    delaycompress\n    missingok\n    notifempty\n    create 0640 {AGENT_USER} {DAEMON_USER}\n}}\n"
    )
}

/// Drop-in for the daemon: its output goes to a file (and no longer to the journal).
pub fn daemon_logs_dropin() -> String {
    format!(
        "# Written by `stonewave setup` (optional own-logs step). Removed by `stonewave revoke`.\n\
         [Service]\n\
         StandardOutput=append:{DAEMON_LOG}\n\
         StandardError=append:{DAEMON_LOG}\n"
    )
}

/// Drop-in for the agent sshd: `-E` instead of `-e`, so its log goes to a file (and no longer to the journal).
pub fn sshd_logs_dropin() -> String {
    format!(
        "# Written by `stonewave setup` (optional own-logs step). Removed by `stonewave revoke`.\n\
         [Service]\n\
         ExecStart=\n\
         ExecStart={SSHD_BIN} -D -E {SSHD_LOG} -f {SSHD_CONFIG}\n"
    )
}

/// Rotation of the two files: daily, and at once when one is over 5 MB at the daily check, seven copies kept, packed. `copytruncate`
/// loses nothing a restart would, and the copies go to a folder only root can open.
pub fn logrotate_own() -> String {
    format!(
        "{DAEMON_LOG} {SSHD_LOG} {{\n    daily\n    maxsize 5M\n    rotate 7\n    compress\n    delaycompress\n    copytruncate\n    missingok\n    notifempty\n    olddir {LOG_OLD_DIR}\n    su root root\n}}\n"
    )
}

pub fn state_json(version: &str, revoked: bool, port: u16) -> String {
    serde_json::json!({
        "version": version,
        "revoked": revoked,
        "agent_user": AGENT_USER,
        "agent_port": port,
    })
    .to_string()
        + "\n"
}

// ------------------------------------------------------------------ steps

/// What a run of setup is asked to do.
pub struct Config<'a> {
    /// The language of what a person reads.
    pub lang: Lang,
    pub version: &'a str,
    /// Keys to add to the trust list (the list on the server is never shortened here).
    pub trust: Vec<TrustKey>,
    /// The server key or identity was just replaced (`connect`): a running daemon has the old ones in memory and must restart.
    pub restart_daemon: bool,
    /// `--no-agent-ssh` is `Some(false)`, `--agent-ssh` is `Some(true)`; `None` keeps what this server was set up with.
    pub agent_ssh: Option<bool>,
}

pub const STEP_NAMES: [&str; 8] = [
    "Precheck",
    "Users",
    "Admin keys",
    "Agent SSH",
    "Daemon",
    "Firewall",
    "Logbook",
    "Health",
];

/// The name of a step in the reader's language. The reports carry the English name; the screens say this one.
pub fn step_name(lang: Lang, en: &str) -> &'static str {
    let (de, en) = match en {
        "Precheck" => ("Vorprüfung", "Precheck"),
        "Users" => ("Benutzer", "Users"),
        "Admin keys" => ("Admin-Schlüssel", "Admin keys"),
        "Agent SSH" => ("Zugang für Agenten (SSH)", "Agent SSH"),
        "Daemon" => ("Stonewave-Dienst", "Daemon"),
        "Firewall" => ("Firewall", "Firewall"),
        "Logbook" => ("Protokoll", "Logbook"),
        "Health" => ("Funktionsprüfung", "Health"),
        "Own logs" => ("Eigene Logs", "Own logs"),
        "Services" => ("Dienste", "Services"),
        "Agent sessions" => ("Agenten-Sitzungen", "Agent sessions"),
        "Agent user" => ("Agenten-Benutzer", "Agent user"),
        "Audit log" => ("Protokoll", "Audit log"),
        _ => ("", ""),
    };
    if de.is_empty() {
        "?"
    } else {
        lang.pick(de, en)
    }
}

/// Step 0. Changes nothing. Outbound access is not needed for the local setup: the account and the
/// relay are only needed once the server connects, so a failed `outbound` is only a note here.
pub fn precheck(checks: &[Check], lang: Lang) -> Outcome {
    let blocking: Vec<String> = checks
        .iter()
        .filter(|c| c.level == Level::Fail && c.id != "outbound")
        .map(|c| match lang {
            Lang::De => format!("{}: {}", c.label_de, c.detail_de),
            Lang::En => format!("{}: {}", c.label, c.detail),
        })
        .collect();
    if !blocking.is_empty() {
        return Outcome::Attention(blocking.join("; "));
    }
    let warns = checks
        .iter()
        .filter(|c| c.level == Level::Warn && c.id != "outbound")
        .count();
    Outcome::Kept(match (warns, lang) {
        (0, _) => lang
            .pick(
                "dieser Server lässt sich einrichten",
                "this server can be set up",
            )
            .to_owned(),
        (1, Lang::De) => {
            "lässt sich einrichten · 1 Punkt sollte angesehen werden (stonewave doctor)".to_owned()
        }
        (n, Lang::De) => {
            format!(
                "lässt sich einrichten · {n} Punkte sollten angesehen werden (stonewave doctor)"
            )
        }
        (1, Lang::En) => "can be set up · 1 thing worth a look (stonewave doctor)".to_owned(),
        (n, Lang::En) => format!("can be set up · {n} things worth a look (stonewave doctor)"),
    })
}

fn user_exists(sys: &dyn Sys, name: &str) -> bool {
    sys.run("id", &["-u", name]).ok
}

fn passwd_field(sys: &dyn Sys, name: &str, index: usize) -> Option<String> {
    let r = sys.run("getent", &["passwd", name]);
    if !r.ok {
        return None;
    }
    r.out.trim().split(':').nth(index).map(str::to_owned)
}

/// Step 1: the agent user (no password, no sudo) and the daemon user.
/// No shell and an expired account: nothing lets the agent user in any more, whatever it may have left in its home.
fn lock_agent_user(ctx: &mut Ctx<'_>) -> R<()> {
    if user_exists(ctx.sys, AGENT_USER)
        && passwd_field(ctx.sys, AGENT_USER, 6).is_none_or(|s| s != "/usr/sbin/nologin")
    {
        ctx.act(
            ctx.lang.pick(
                format!("{AGENT_USER} sperren (keine Shell, Konto abgelaufen)"),
                format!("lock {AGENT_USER} (no shell, account expired)"),
            ),
            "usermod",
            &[
                "--shell",
                "/usr/sbin/nologin",
                "--expiredate",
                "1",
                "--lock",
                AGENT_USER,
            ],
        )?;
    }
    Ok(())
}

/// `door`: whether this server has SSH for agents. Without it the agent user is kept locked.
pub fn users(sys: &dyn Sys, dry: bool, door: bool, lang: Lang) -> R<Outcome> {
    let mut ctx = Ctx::new(sys, dry, lang);
    if !user_exists(sys, DAEMON_USER) {
        ctx.act(
            lang.pick(
                format!(
                    "Benutzer {DAEMON_USER} anlegen (keine Shell, kein Home-Ordner, kein sudo)"
                ),
                format!("create user {DAEMON_USER} (no shell, no home, no sudo)"),
            ),
            "useradd",
            &[
                "--system",
                "--user-group",
                "--no-create-home",
                "--home-dir",
                VAR_LIB,
                "--shell",
                "/usr/sbin/nologin",
                "--comment",
                "Stonewave daemon",
                DAEMON_USER,
            ],
        )?;
    }
    if !user_exists(sys, AGENT_USER) {
        ctx.act(
            lang.pick(
                format!("Benutzer {AGENT_USER} anlegen (kein Passwort, kein sudo)"),
                format!("create user {AGENT_USER} (no password, no sudo)"),
            ),
            "useradd",
            &[
                "--system",
                "--user-group",
                "--create-home",
                "--home-dir",
                AGENT_HOME,
                "--shell",
                "/bin/sh",
                "--comment",
                "Stonewave agent",
                AGENT_USER,
            ],
        )?;
    } else if door {
        // A locked user (nologin shell, expired account) is opened again by a new setup.
        if passwd_field(sys, AGENT_USER, 6).is_some_and(|s| s != "/bin/sh") {
            ctx.act(
                lang.pick(
                    format!("Shell von {AGENT_USER} wiederherstellen (sie war gesperrt)"),
                    format!("restore the shell of {AGENT_USER} (it was locked)"),
                ),
                "usermod",
                &["--shell", "/bin/sh", AGENT_USER],
            )?;
        }
        let chage = sys.run("chage", &["-l", AGENT_USER]);
        let expired = chage.ok
            && chage
                .out
                .lines()
                .find(|l| l.starts_with("Account expires"))
                .is_some_and(|l| !l.contains("never"));
        if expired {
            ctx.act(
                lang.pick(
                    format!("Ablaufdatum von {AGENT_USER} löschen (er war gesperrt)"),
                    format!("clear the expiry of {AGENT_USER} (it was locked)"),
                ),
                "usermod",
                &["--expiredate", "", AGENT_USER],
            )?;
        }
    }
    // The agent must never get power through a group, whatever else an admin did to the user.
    let groups = sys.run("id", &["-nG", AGENT_USER]);
    if groups.ok {
        let bad: Vec<&str> = groups
            .out
            .split_whitespace()
            .filter(|g| FORBIDDEN_GROUPS.contains(g))
            .collect();
        if !bad.is_empty() {
            return Ok(Outcome::Attention(lang.pick(
                format!(
                    "{AGENT_USER} gehört zu diesen Gruppen: {}. Damit hätte er mehr als Leserechte. Nimm ihn aus diesen Gruppen heraus",
                    bad.join(", ")
                ),
                format!(
                    "{AGENT_USER} is in group(s) {}: it would have more than reading rights. Remove it from them",
                    bad.join(", ")
                ),
            )));
        }
    }
    if user_exists(sys, AGENT_USER) || !dry {
        ctx.dir(AGENT_HOME, 0o700, (AGENT_USER, AGENT_USER))?;
    }
    if !door {
        lock_agent_user(&mut ctx)?;
    }
    Ok(finish(
        ctx,
        lang.pick("Benutzer sind eingerichtet", "users in place"),
    ))
}

/// Step 2: the trust list. Keys are added, never taken away here (that is `revoke`).
pub fn admin_keys(sys: &dyn Sys, dry: bool, wanted: &[TrustKey], lang: Lang) -> R<Outcome> {
    let mut ctx = Ctx::new(sys, dry, lang);
    ctx.dir(ETC, 0o755, ("root", "root"))?;
    ctx.dir(ETC_SSH, 0o755, ("root", "root"))?;
    let existing_text = sys.read(TRUST).unwrap_or_default();
    let foreign = foreign_lines(&existing_text);
    if !foreign.is_empty() {
        return Ok(Outcome::Attention(foreign_message(&foreign, lang, false)));
    }
    let mut keys = read_trust(&existing_text);
    for k in wanted {
        if keys.iter().any(|e| e.key == k.key) {
            continue;
        }
        keys.push(k.clone());
        ctx.note(lang.pick(
            format!(
                "Admin-Gerät „{}“ eintragen (darf Zugänge freigeben)",
                k.device
            ),
            format!("trust admin device \"{}\"", k.device),
        ));
    }
    ctx.file(TRUST, &render_trust(&keys), 0o644, ("root", "root"))?;
    if keys.is_empty() {
        let msg = lang.pick(
            "noch kein Admin-Gerät eingetragen · der Agent kann sich erst anmelden, wenn eines eingetragen ist (stonewave setup --trust-file <Datei>)",
            "no admin device is trusted yet · the agent cannot log in until one is added (stonewave setup --trust-file <file>)",
        );
        if ctx.changes.is_empty() {
            return Ok(Outcome::Kept(msg.into()));
        }
        ctx.note(format!("{}: {msg}", lang.pick("Hinweis", "note")));
    }
    let kept = match lang {
        Lang::De => format!("{} eingetragen", admin_devices(keys.len(), lang)),
        Lang::En => format!("{} trusted", admin_devices(keys.len(), lang)),
    };
    Ok(finish(ctx, &kept))
}

fn is_active(sys: &dyn Sys, unit: &str) -> bool {
    sys.run("systemctl", &["is-active", "--quiet", unit]).ok
}

fn is_enabled(sys: &dyn Sys, unit: &str) -> bool {
    sys.run("systemctl", &["is-enabled", "--quiet", unit]).ok
}

/// The port of the agent sshd as it is configured now.
fn agent_port(sys: &dyn Sys) -> u16 {
    sshport::in_config(sys.read(SSHD_CONFIG).as_deref())
}

/// Whether what listens on the port is our own sshd. Only asked while its unit is up; who may not see process ids takes the unit's word.
fn own_listener(sys: &dyn Sys, port: u16) -> bool {
    if !is_active(sys, "stonewave-sshd") {
        return false;
    }
    let run = |cmd: &str, args: &[&str]| {
        let r = sys.run(cmd, args);
        r.ok.then_some(r.out)
    };
    let pids = sshport::pids(&run, port);
    let main = run(
        "systemctl",
        &["show", "-p", "MainPID", "--value", "stonewave-sshd"],
    )
    .and_then(|out| out.trim().parse::<u32>().ok());
    pids.is_empty() || main.is_none_or(|main| pids.contains(&main))
}

/// How many ports from the usual one on are looked at for a free one.
const PORTS_TRIED: u16 = 100;

/// The port the agent sshd gets: the one it has, as long as it can have it, else the next free one, with the name of who holds the old one.
fn choose_port(sys: &dyn Sys, had: Option<u16>, lang: Lang) -> R<(u16, Option<String>)> {
    let wanted = had.unwrap_or(AGENT_PORT);
    if !sys.listening(wanted) || (had.is_some() && own_listener(sys, wanted)) {
        return Ok((wanted, None));
    }
    let free = (AGENT_PORT..AGENT_PORT + PORTS_TRIED)
        .find(|port| *port != wanted && !sys.listening(*port))
        .ok_or_else(|| {
            lang.pick(
                format!("kein freier Port für den SSH-Zugang der Agenten ab {AGENT_PORT}"),
                format!("no free port for the agent sshd from {AGENT_PORT} on"),
            )
        })?;
    let run = |cmd: &str, args: &[&str]| {
        let r = sys.run(cmd, args);
        r.ok.then_some(r.out)
    };
    let holder = sshport::holder(&run, wanted).unwrap_or_else(|| {
        lang.pick("einem anderen Programm", "another program")
            .to_owned()
    });
    Ok((free, Some(holder)))
}

/// The daemon reads how to reach the agent sshd when it starts: one that runs already has to start again.
fn daemon_starts_again(ctx: &mut Ctx<'_>) -> R<()> {
    if !ctx.sys.exists(DAEMON_UNIT) {
        return Ok(());
    }
    ctx.act(
        ctx.lang.pick(
            "stonewaved neu starten, falls er läuft (anderer SSH-Zugang)",
            "restart stonewaved if it runs (the agent SSH changed)",
        ),
        "systemctl",
        &["try-restart", "stonewaved"],
    )
}

/// Step 3 on a server without SSH for agents: nothing is set up, and what an earlier run set up is switched off.
fn no_agent_ssh(sys: &dyn Sys, dry: bool, lang: Lang) -> R<Outcome> {
    let mut ctx = Ctx::new(sys, dry, lang);
    let name = "stonewave-sshd";
    if !dry {
        ctx.dir(ETC, 0o755, ("root", "root"))?;
        ctx.dir(ETC_SSH, 0o755, ("root", "root"))?;
    }
    let note_is_new = ctx.file(
        NO_AGENT_SSH,
        "# Written by `stonewave setup --no-agent-ssh`: this server has no SSH for agents. `stonewave setup --agent-ssh` brings it back.\n",
        0o644,
        ("root", "root"),
    )?;
    let was_on = is_active(sys, name) || is_enabled(sys, name);
    if was_on {
        ctx.act(
            lang.pick(format!("{name} ausschalten"), format!("switch {name} off")),
            "systemctl",
            &["disable", "--now", name],
        )?;
    }
    // also when an earlier run wrote the note and then could not switch the unit off
    if note_is_new || was_on {
        daemon_starts_again(&mut ctx)?;
    }
    lock_agent_user(&mut ctx)?;
    // A session that is open would outlive the door it came through. Looked at on every run: one that would not end is tried again.
    match end_agent_sessions(sys, dry, lang).outcome {
        Outcome::Changed(changes) => ctx.changes.extend(changes),
        Outcome::Attention(why) => return Ok(Outcome::Attention(why)),
        Outcome::Kept(_) => {}
    }
    Ok(finish(
        ctx,
        lang.pick(
            "kein SSH-Zugang für Agenten auf diesem Server (so eingerichtet)",
            "no agent SSH on this server (set up this way)",
        ),
    ))
}

/// Step 3: the agent sshd on 127.0.0.1, with its own host key, principals file, revocation list and unit.
pub fn agent_ssh(sys: &dyn Sys, dry: bool, wanted: Option<bool>, lang: Lang) -> R<Outcome> {
    if !wanted.unwrap_or_else(|| !sys.exists(NO_AGENT_SSH)) {
        return no_agent_ssh(sys, dry, lang);
    }
    let mut ctx = Ctx::new(sys, dry, lang);
    if !sys.exists(SSHD_BIN) {
        return Ok(Outcome::Attention(
            lang.pick(
                "kein OpenSSH-Server installiert · installiere ihn zuerst (apt install openssh-server)",
                "no OpenSSH server installed · install it first (apt install openssh-server)",
            )
            .into(),
        ));
    }
    if sys.exists(NO_AGENT_SSH) {
        ctx.note(lang.pick(
            "SSH-Zugang der Agenten wieder einschalten",
            "switch the agent SSH on again",
        ));
        if !dry {
            sys.remove(NO_AGENT_SSH);
        }
        daemon_starts_again(&mut ctx)?;
    }
    ctx.dir(PRINCIPALS_DIR, 0o755, ("root", "root"))?;
    ctx.file(
        &format!("{PRINCIPALS_DIR}/{AGENT_USER}"),
        &principals(),
        0o644,
        ("root", "root"),
    )?;
    if !sys.exists(HOST_KEY) {
        ctx.act(
            lang.pick(
                "Host-Schlüssel für den SSH-Zugang der Agenten erzeugen (ed25519, ein eigener, nicht der des Servers)",
                "make the host key of the agent sshd (ed25519, own key, not the server's)",
            ),
            "ssh-keygen",
            &[
                "-q",
                "-t",
                "ed25519",
                "-N",
                "",
                "-C",
                "stonewave-agent-sshd",
                "-f",
                HOST_KEY,
            ],
        )?;
    }
    if !sys.exists(KRL) {
        ctx.act(
            lang.pick("leere Sperrliste anlegen", "make an empty revocation list"),
            "ssh-keygen",
            &["-q", "-k", "-f", KRL],
        )?;
    }
    let had = sys.read(SSHD_CONFIG).map(|c| sshport::in_config(Some(&c)));
    let (port, holder) = choose_port(sys, had, lang)?;
    let before = had.unwrap_or(AGENT_PORT);
    if let Some(holder) = holder {
        ctx.note(lang.pick(
            format!("Port {before} gehört schon {holder}: der SSH-Zugang der Agenten nimmt {port}"),
            format!("port {before} already belongs to {holder}: the agent sshd takes {port}"),
        ));
    }
    // `sshd -t` needs its privilege separation folder. The server's own ssh service makes it only while it runs, and
    // our unit makes it at start (`install -d`), so a first setup has to make it for the check (found on a real Ubuntu).
    ctx.dir("/run/sshd", 0o755, ("root", "root"))?;
    let config_changed = ctx.file_checked(
        SSHD_CONFIG,
        &sshd_config(port),
        0o644,
        ("root", "root"),
        &|path| sys.run(SSHD_BIN, &["-t", "-f", path]),
    )?;
    if port != before {
        daemon_starts_again(&mut ctx)?;
    }
    let unit_changed = ctx.file(SSHD_UNIT, &sshd_unit(), 0o644, ("root", "root"))?;
    if unit_changed {
        ctx.act(
            lang.pick("systemd neu laden", "reload systemd"),
            "systemctl",
            &["daemon-reload"],
        )?;
    }
    let name = "stonewave-sshd";
    if !is_enabled(sys, name) || !is_active(sys, name) {
        if !is_enabled(sys, name) {
            ctx.note(lang.pick(format!("{name} einschalten"), format!("enable {name}")));
        }
        if !is_active(sys, name) {
            ctx.note(lang.pick(format!("{name} starten"), format!("start {name}")));
        }
        if !dry {
            // one that failed too often in a row stays down until that is forgotten
            if sys.run("systemctl", &["is-failed", "--quiet", name]).ok {
                sys.run("systemctl", &["reset-failed", name]);
            }
            let r = sys.run("systemctl", &["enable", "--now", name]);
            if !r.ok {
                return Err(lang.pick(
                    format!("{name} ließ sich nicht starten: {}", first_line(&r.out)),
                    format!("could not start {name}: {}", first_line(&r.out)),
                ));
            }
        }
    } else if config_changed || unit_changed {
        ctx.act(
            lang.pick(
                format!("{name} neu starten (neue Konfiguration)"),
                format!("restart {name} for the new configuration"),
            ),
            "systemctl",
            &["restart", name],
        )?;
    }
    Ok(finish(
        ctx,
        &lang.pick(
            format!("SSH-Zugang der Agenten ist eingerichtet auf 127.0.0.1:{port}"),
            format!("agent sshd in place on 127.0.0.1:{port}"),
        ),
    ))
}

/// Step 4: the daemon service. It runs from the installed binary, so that one has to exist.
pub fn daemon(sys: &dyn Sys, dry: bool, version: &str, restart: bool, lang: Lang) -> R<Outcome> {
    let mut ctx = Ctx::new(sys, dry, lang);
    if !sys.exists(BIN) {
        return Ok(Outcome::Attention(lang.pick(
            format!("Unter {BIN} fehlt stonewave: installiere es mit dem Befehl aus Wave (install.sh) und starte setup danach noch einmal"),
            format!("stonewave is not installed at {BIN} · install it with the command from Wave (install.sh), then run setup again"),
        )));
    }
    ctx.dir(VAR_LIB, 0o750, (DAEMON_USER, DAEMON_USER))?;
    // The server key and the identity are made by `connect` as root; the daemon runs as its own user and must be able to read
    // them, and nobody else may.
    for file in [SERVER_KEY, SERVER_IDENTITY] {
        if sys.exists(file) && !ctx.matches(file, 0o600, (DAEMON_USER, DAEMON_USER)) {
            // This folder belongs to the daemon's user: a link planted there must not make root change another file.
            ctx.refuse_symlink(file)?;
            ctx.act(
                lang.pick(
                    format!("{file} an {DAEMON_USER} übergeben (Modus 600)"),
                    format!("give {file} to {DAEMON_USER} (mode 600)"),
                ),
                "chown",
                &["-h", &format!("{DAEMON_USER}:{DAEMON_USER}"), file],
            )?;
            ctx.chmod(
                lang.pick(
                    format!("{file} für alle anderen schließen"),
                    format!("close {file} to everybody else"),
                ),
                0o600,
                file,
            )?;
        }
    }
    let unit_changed = ctx.file(DAEMON_UNIT, &daemon_unit(), 0o644, ("root", "root"))?;
    if unit_changed {
        ctx.act(
            lang.pick("systemd neu laden", "reload systemd"),
            "systemctl",
            &["daemon-reload"],
        )?;
    }
    // The running daemon must be the installed version.
    let installed_version = sys
        .read(STATE)
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v["version"].as_str().map(str::to_owned));
    let outdated = installed_version.as_deref() != Some(version);
    let name = "stonewaved";
    if !is_enabled(sys, name) || !is_active(sys, name) {
        if !is_enabled(sys, name) {
            ctx.note(lang.pick(format!("{name} einschalten"), format!("enable {name}")));
        }
        if !is_active(sys, name) {
            ctx.note(lang.pick(format!("{name} starten"), format!("start {name}")));
        }
        if !dry {
            let r = sys.run("systemctl", &["enable", "--now", name]);
            if !r.ok {
                return Err(lang.pick(
                    format!("{name} ließ sich nicht starten: {}", first_line(&r.out)),
                    format!("could not start {name}: {}", first_line(&r.out)),
                ));
            }
        }
    } else if unit_changed || outdated || restart {
        ctx.act(
            lang.pick(
                format!("{name} neu starten (neue Dienstdatei, neue Version oder neuer Server-Schlüssel)"),
                format!("restart {name} (new unit, new version or new server key)"),
            ),
            "systemctl",
            &["restart", name],
        )?;
    }
    Ok(finish(
        ctx,
        lang.pick("Stonewave-Dienst ist eingerichtet", "daemon in place"),
    ))
}

/// Step 5: the firewall. This build never changes it: a wrong rule can lock the admin out of their
/// own server, and the daemon needs no inbound port. It says what it found.
pub fn firewall(sys: &dyn Sys, lang: Lang) -> Outcome {
    let ufw = sys.read("/etc/ufw/ufw.conf").unwrap_or_default();
    if ufw
        .lines()
        .any(|l| l.trim().eq_ignore_ascii_case("ENABLED=yes"))
    {
        Outcome::Kept(
            lang.pick(
                "ufw ist an · bleibt, wie es ist",
                "ufw is on · left as it is",
            )
            .into(),
        )
    } else {
        Outcome::Kept(
            lang.pick(
                "keine aktive Firewall gefunden · diese Version ändert nichts daran; der SSH-Zugang der Agenten lauscht nur auf 127.0.0.1",
                "no active firewall seen · not changed by this build; the agent sshd listens on 127.0.0.1 only",
            )
            .into(),
        )
    }
}

/// Step 6: the audit log and its rotation. The log stays after a revoke.
pub fn logbook(sys: &dyn Sys, dry: bool, lang: Lang) -> R<Outcome> {
    let mut ctx = Ctx::new(sys, dry, lang);
    ctx.dir(VAR_LOG, 0o755, ("root", "root"))?;
    // The agent shell appends to it as its own user; the daemon reads it through the group.
    if !sys.exists(AUDIT) {
        ctx.file(AUDIT, "", 0o640, (AGENT_USER, DAEMON_USER))?;
    } else if !ctx.matches(AUDIT, 0o640, (AGENT_USER, DAEMON_USER)) {
        ctx.refuse_symlink(AUDIT)?;
        ctx.act(
            lang.pick(
                format!("Rechte von {AUDIT} korrigieren"),
                format!("fix rights of {AUDIT}"),
            ),
            "chown",
            &["-h", &format!("{AGENT_USER}:{DAEMON_USER}"), AUDIT],
        )?;
        ctx.chmod(
            lang.pick(
                format!("Modus von {AUDIT} korrigieren"),
                format!("fix mode of {AUDIT}"),
            ),
            0o640,
            AUDIT,
        )?;
    }
    ctx.file(LOGROTATE, &logrotate(), 0o644, ("root", "root"))?;
    Ok(finish(
        ctx,
        lang.pick("Protokoll ist eingerichtet", "audit log in place"),
    ))
}

/// Whether the optional own-logs step is in place (its drop-ins exist).
pub fn own_logs_enabled(sys: &dyn Sys) -> bool {
    sys.exists(DAEMON_DROPIN) || sys.exists(SSHD_DROPIN)
}

/// Makes sure a log file exists, owned by root, readable by the agent user's group and nobody else. Never truncates an existing file.
fn own_log_file(ctx: &mut Ctx<'_>, path: &str) -> R<()> {
    if !ctx.sys.exists(path) {
        ctx.file(path, "", 0o640, ("root", AGENT_USER))?;
    } else if !ctx.matches(path, 0o640, ("root", AGENT_USER)) {
        ctx.refuse_symlink(path)?;
        let lang = ctx.lang;
        ctx.act(
            lang.pick(
                format!("Rechte von {path} korrigieren"),
                format!("fix rights of {path}"),
            ),
            "chown",
            &["-h", &format!("root:{AGENT_USER}"), path],
        )?;
        ctx.chmod(
            lang.pick(
                format!("Modus von {path} korrigieren"),
                format!("fix mode of {path}"),
            ),
            0o640,
            path,
        )?;
    }
    Ok(())
}

/// The optional step "own logs": the daemon and the agent sshd write to `/var/log/stonewave/`, rotated, readable for the agent user's
/// group only, so `agent-shell logs` can show them. Not a part of [`run_steps`]: it is a question with *no* as the answer. `want` is the
/// answer; a step that is already in place is kept up to date whatever `want` says (and `revoke` takes it away again).
pub fn own_logs(sys: &dyn Sys, dry: bool, want: bool, lang: Lang) -> R<StepReport> {
    let name = "Own logs";
    let report = |outcome| StepReport { name, outcome };
    if !want && !own_logs_enabled(sys) {
        return Ok(report(Outcome::Kept(
            lang.pick(
                "aus (freiwillig) · der Agent liest nur audit.jsonl",
                "off (optional) · the agent reads only audit.jsonl",
            )
            .into(),
        )));
    }
    if !dry && !user_exists(sys, AGENT_USER) {
        return Ok(report(Outcome::Attention(lang.pick(
            format!("{AGENT_USER} gibt es noch nicht: starte zuerst setup"),
            format!("{AGENT_USER} does not exist yet: run setup first"),
        ))));
    }
    let mut ctx = Ctx::new(sys, dry, lang);
    ctx.dir(VAR_LOG, 0o755, ("root", "root"))?;
    ctx.dir(LOG_OLD_DIR, 0o700, ("root", "root"))?;
    own_log_file(&mut ctx, DAEMON_LOG)?;
    own_log_file(&mut ctx, SSHD_LOG)?;
    let mut units_changed = false;
    for (dir, file, text) in [
        (DAEMON_DROPIN_DIR, DAEMON_DROPIN, daemon_logs_dropin()),
        (SSHD_DROPIN_DIR, SSHD_DROPIN, sshd_logs_dropin()),
    ] {
        ctx.dir(dir, 0o755, ("root", "root"))?;
        units_changed |= ctx.file(file, &text, 0o644, ("root", "root"))?;
    }
    ctx.file(LOGROTATE_OWN, &logrotate_own(), 0o644, ("root", "root"))?;
    if units_changed {
        ctx.act(
            lang.pick("systemd neu laden", "reload systemd"),
            "systemctl",
            &["daemon-reload"],
        )?;
        for unit in ["stonewaved", "stonewave-sshd"] {
            if dry || is_active(sys, unit) {
                ctx.act(
                    lang.pick(
                        format!(
                            "{unit} neu starten (wenn er läuft), damit er in seine Datei schreibt"
                        ),
                        format!("restart {unit} (if it runs) so that it writes to its file"),
                    ),
                    "systemctl",
                    &["restart", unit],
                )?;
            }
        }
    }
    Ok(report(finish(
        ctx,
        lang.pick("eigene Logs sind eingerichtet", "own logs in place"),
    )))
}

/// What `revoke` does to the own-logs step: the drop-ins and the rotation go, the two files stay, and only root can read them.
fn revoke_own_logs(sys: &dyn Sys, dry: bool, lang: Lang) -> R<StepReport> {
    let mut ctx = Ctx::new(sys, dry, lang);
    let mut removed = false;
    for f in [DAEMON_DROPIN, SSHD_DROPIN, LOGROTATE_OWN] {
        if sys.exists(f) {
            ctx.note(lang.pick(format!("entfernen: {f}"), format!("remove {f}")));
            if !dry {
                sys.remove(f);
            }
            removed = true;
        }
    }
    if removed {
        ctx.act(
            lang.pick("systemd neu laden", "reload systemd"),
            "systemctl",
            &["daemon-reload"],
        )?;
    }
    for f in [DAEMON_LOG, SSHD_LOG] {
        if sys.exists(f) && !ctx.matches(f, 0o600, ("root", "root")) {
            ctx.refuse_symlink(f)?;
            ctx.act(
                lang.pick(
                    format!("{AGENT_USER} das Leserecht an {f} nehmen (die Datei bleibt)"),
                    format!("take the read right of {AGENT_USER} from {f} (the file stays)"),
                ),
                "chown",
                &["-h", "root:root", f],
            )?;
            ctx.chmod(
                lang.pick(
                    format!("{f} für alle außer root schließen"),
                    format!("close {f} to everybody but root"),
                ),
                0o600,
                f,
            )?;
        }
    }
    Ok(StepReport {
        name: "Own logs",
        outcome: finish(
            ctx,
            lang.pick(
                "keine Rechte an eigenen Logs zurückzunehmen",
                "no own-log rights to take back",
            ),
        ),
    })
}

/// How often, and how long between looks, health waits for the agent sshd to listen.
const LISTEN_LOOKS: u32 = 20;
const LISTEN_PAUSE_MS: u64 = 250;

/// Whether something listens on the port, waiting a bounded time (about five seconds) for it.
/// `systemctl restart` returns before sshd has bound its port, so a single look right after setup
/// restarted it can say "nothing listens" although it is only a moment away from listening, and
/// a "ready" that comes earlier than the port would send the next ssh into "connection refused".
fn listens_soon(sys: &dyn Sys, port: u16) -> bool {
    for look in 0..LISTEN_LOOKS {
        if sys.listening(port) {
            return true;
        }
        if look + 1 < LISTEN_LOOKS {
            sys.pause(LISTEN_PAUSE_MS);
        }
    }
    false
}

/// Step 7: does it work? Reads only (it only waits for the port).
pub fn health(sys: &dyn Sys, checks: &[Check], lang: Lang) -> Outcome {
    let mut problems = Vec::new();
    let door = !sys.exists(NO_AGENT_SSH);
    for unit in ["stonewave-sshd", "stonewaved"] {
        if (door || unit != "stonewave-sshd") && !is_active(sys, unit) {
            problems.push(lang.pick(
                format!("{unit} läuft nicht"),
                format!("{unit} is not running"),
            ));
        }
    }
    let port = agent_port(sys);
    if door && !listens_soon(sys, port) {
        problems.push(lang.pick(
            format!("nichts lauscht auf 127.0.0.1:{port}"),
            format!("nothing listens on 127.0.0.1:{port}"),
        ));
    }
    if door && !sys.run(SSHD_BIN, &["-t", "-f", SSHD_CONFIG]).ok {
        problems.push(
            lang.pick(
                "die Konfiguration des SSH-Zugangs für Agenten besteht sshd -t nicht",
                "the agent sshd configuration does not pass sshd -t",
            )
            .into(),
        );
    }
    for c in checks {
        if (c.id == "disk" || c.id == "clock") && c.level != Level::Ok {
            problems.push(match lang {
                Lang::De => format!("{}: {}", c.label_de, c.detail_de),
                Lang::En => format!("{}: {}", c.label, c.detail),
            });
        }
    }
    if problems.is_empty() {
        Outcome::Kept(
            if door {
                lang.pick(
                    "SSH-Zugang der Agenten und Stonewave-Dienst laufen · Festplatte und Uhr in Ordnung",
                    "agent sshd and daemon run · disk and clock fine",
                )
            } else {
                lang.pick(
                    "Stonewave-Dienst läuft, ohne SSH-Zugang für Agenten · Festplatte und Uhr in Ordnung",
                    "the daemon runs, without agent SSH · disk and clock fine",
                )
            }
            .into(),
        )
    } else {
        Outcome::Attention(problems.join("; "))
    }
}

/// Writes the state file at the end of a successful apply.
pub fn write_state(sys: &dyn Sys, version: &str, lang: Lang) -> R<()> {
    let mut ctx = Ctx::new(sys, false, lang);
    ctx.file(
        STATE,
        &state_json(version, false, agent_port(sys)),
        0o640,
        (DAEMON_USER, DAEMON_USER),
    )?;
    Ok(())
}

/// One reported step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepReport {
    pub name: &'static str,
    pub outcome: Outcome,
}

/// Runs all steps in order. Stops at the first error (an `Attention` does not stop a dry run, but
/// a real run stops there as well: later steps depend on it).
fn needs_a_look_first(lang: Lang, name: &'static str) -> String {
    lang.pick(
        format!(
            "{}: das muss zuerst angesehen werden",
            step_name(lang, name)
        ),
        format!("{name} needs a look first"),
    )
}

pub fn run_steps(
    sys: &dyn Sys,
    dry: bool,
    cfg: &Config<'_>,
    checks: &[Check],
    mut on_step: impl FnMut(&StepReport),
) -> Result<Vec<StepReport>, (Vec<StepReport>, String)> {
    let mut reports: Vec<StepReport> = Vec::new();
    let lang = cfg.lang;
    let door = cfg.agent_ssh.unwrap_or_else(|| !sys.exists(NO_AGENT_SSH));
    // `--no-agent-ssh` closes before anything that could stop the run: a later plain `setup` must find the note, and an open door
    // must not wait for an unrelated thing to be sorted out.
    let closed_first = !dry && cfg.agent_ssh == Some(false);
    if closed_first {
        let name = STEP_NAMES[3];
        let outcome = agent_ssh(sys, false, cfg.agent_ssh, lang)
            .map_err(|e| (Vec::new(), format!("{}: {e}", step_name(lang, name))))?;
        let stop = matches!(outcome, Outcome::Attention(_));
        let r = StepReport { name, outcome };
        on_step(&r);
        reports.push(r);
        if stop {
            return Err((reports, needs_a_look_first(lang, name)));
        }
    }
    for (i, name) in STEP_NAMES.iter().enumerate() {
        if closed_first && i == 3 {
            continue;
        }
        let result = match i {
            0 => Ok(precheck(checks, lang)),
            1 => users(sys, dry, door, lang),
            2 => admin_keys(sys, dry, &cfg.trust, lang),
            3 => agent_ssh(sys, dry, cfg.agent_ssh, lang),
            4 => daemon(sys, dry, cfg.version, cfg.restart_daemon, lang),
            5 => Ok(firewall(sys, lang)),
            6 => logbook(sys, dry, lang),
            _ => Ok(if dry {
                Outcome::Kept(
                    lang.pick(
                        "wird nach den Änderungen geprüft (nicht bei --dry-run)",
                        "checked after the changes (not in a dry run)",
                    )
                    .into(),
                )
            } else {
                health(sys, checks, lang)
            }),
        };
        match result {
            Ok(outcome) => {
                let stop = matches!(outcome, Outcome::Attention(_)) && !dry && i < 7;
                let r = StepReport { name, outcome };
                on_step(&r);
                reports.push(r);
                if stop {
                    return Err((reports, needs_a_look_first(lang, name)));
                }
            }
            Err(e) => return Err((reports, format!("{}: {e}", step_name(lang, name)))),
        }
    }
    if !dry {
        write_state(sys, cfg.version, lang).map_err(|e| {
            (
                reports.clone(),
                lang.pick(format!("Statusdatei: {e}"), format!("state file: {e}")),
            )
        })?;
    }
    Ok(reports)
}

/// Whether any step wants to change something.
pub fn has_changes(reports: &[StepReport]) -> bool {
    reports
        .iter()
        .any(|r| matches!(r.outcome, Outcome::Changed(_)))
}

// ------------------------------------------------------------------ revoke

/// The local kill switch: ends agent sessions, empties the trust list (or removes one device), stops
/// the services and locks the agent user. The audit log stays. Needs no internet.
pub fn revoke(sys: &dyn Sys, dry: bool, device: Option<&str>, lang: Lang) -> R<Vec<StepReport>> {
    let mut reports = Vec::new();
    if let Some(name) = device {
        let mut ctx = Ctx::new(sys, dry, lang);
        let text = sys.read(TRUST).unwrap_or_default();
        let foreign = foreign_lines(&text);
        if !foreign.is_empty() {
            return Err(foreign_message(&foreign, lang, false));
        }
        let mut keys = read_trust(&text);
        let before = keys.len();
        keys.retain(|k| !k.device.eq_ignore_ascii_case(name));
        if keys.len() == before {
            return Err(lang.pick(
                format!("in der Liste gibt es kein Admin-Gerät namens „{name}“"),
                format!("no admin device called \"{name}\" in the trust list"),
            ));
        }
        ctx.note(lang.pick(
            format!("Admin-Gerät „{name}“ aus der Liste entfernen"),
            format!("remove admin device \"{name}\" from the trust list"),
        ));
        if !dry {
            ctx.file(TRUST, &render_trust(&keys), 0o644, ("root", "root"))?;
            // sshd reads the trust list on every login: nothing to restart. Sessions this device
            // signed keep running until their certificate ends (at most one hour).
        }
        let logged = audit(sys, dry, &format!("revoke-device {name}"), lang);
        reports.push(StepReport {
            name: "Admin keys",
            outcome: Outcome::Changed(ctx.changes),
        });
        if let Err(e) = logged {
            reports.push(StepReport {
                name: "Audit log",
                outcome: Outcome::Attention(lang.pick(
                    format!(
                        "das Gerät ist entfernt, aber im Protokoll steht keine Zeile dazu: {e}"
                    ),
                    format!("the device is removed, but the log has no line about it: {e}"),
                )),
            });
        }
        return Ok(reports);
    }

    // 1. Stop the way in first, then end what is open.
    let mut ctx = Ctx::new(sys, dry, lang);
    for unit in ["stonewaved", "stonewave-sshd"] {
        if is_active(sys, unit) || is_enabled(sys, unit) {
            ctx.act(
                lang.pick(
                    format!("{unit} anhalten und ausschalten"),
                    format!("stop and disable {unit}"),
                ),
                "systemctl",
                &["disable", "--now", unit],
            )?;
        }
    }
    reports.push(StepReport {
        name: "Services",
        outcome: finish(
            ctx,
            lang.pick(
                "Stonewave-Dienst und SSH-Zugang der Agenten sind schon angehalten",
                "daemon and agent sshd already stopped",
            ),
        ),
    });

    reports.push(end_agent_sessions(sys, dry, lang));

    // 2. Empty the trust list.
    let mut ctx = Ctx::new(sys, dry, lang);
    let trust_text = sys.read(TRUST).unwrap_or_default();
    // Hand-added lines (someone's work, or a key type stonewave does not know) are kept as they are, and the kill switch is
    // not complete while they stand: our own keys go, the rest stays, and the step says it needs a look.
    let foreign = foreign_lines(&trust_text);
    let keys = read_trust(&trust_text);
    if !foreign.is_empty() {
        if !keys.is_empty() {
            ctx.note(lang.pick(
                format!(
                    "{} aus der Liste entfernen, die Zeilen behalten, die Stonewave nicht kennt",
                    admin_devices(keys.len(), lang)
                ),
                format!(
                    "remove {} from the trust list, keep the line(s) stonewave does not know",
                    admin_devices(keys.len(), lang)
                ),
            ));
            if !dry {
                ctx.file(
                    TRUST,
                    &without_our_keys(&trust_text),
                    0o644,
                    ("root", "root"),
                )?;
            }
        }
        reports.push(StepReport {
            name: "Admin keys",
            outcome: Outcome::Attention(foreign_message(&foreign, lang, true)),
        });
    } else if !keys.is_empty() {
        ctx.note(lang.pick(
            format!(
                "{} aus der Liste entfernen",
                admin_devices(keys.len(), lang)
            ),
            format!(
                "remove {} from the trust list",
                admin_devices(keys.len(), lang)
            ),
        ));
        if !dry {
            ctx.file(TRUST, &render_trust(&[]), 0o644, ("root", "root"))?;
        }
    }
    if foreign.is_empty() {
        reports.push(StepReport {
            name: "Admin keys",
            outcome: finish(
                ctx,
                lang.pick("die Liste ist schon leer", "trust list already empty"),
            ),
        });
    }

    // 3. Lock the agent user.
    let mut ctx = Ctx::new(sys, dry, lang);
    lock_agent_user(&mut ctx)?;
    reports.push(StepReport {
        name: "Agent user",
        outcome: finish(
            ctx,
            lang.pick(
                "der Agenten-Benutzer ist schon gesperrt",
                "agent user already locked",
            ),
        ),
    });

    // 3b. Take the read right on our own log files away (the files stay).
    reports.push(revoke_own_logs(sys, dry, lang)?);

    // 4. Note it in the log, which stays.
    let logged = audit(sys, dry, "revoke-all", lang);
    if !dry && sys.exists(STATE) {
        let mut ctx = Ctx::new(sys, false, lang);
        let version = sys
            .read(STATE)
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .and_then(|v| v["version"].as_str().map(str::to_owned))
            .unwrap_or_default();
        ctx.file(
            STATE,
            &state_json(&version, true, agent_port(sys)),
            0o640,
            (DAEMON_USER, DAEMON_USER),
        )?;
    }
    reports.push(StepReport {
        name: "Audit log",
        outcome: match logged {
            Ok(()) => Outcome::Kept(
                lang.pick(
                    "revoke ist vermerkt · das Protokoll bleibt",
                    "revoke noted · log kept",
                )
                .into(),
            ),
            Err(e) => Outcome::Attention(lang.pick(
                format!("alles ist widerrufen, aber im Protokoll steht keine Zeile dazu: {e}"),
                format!("everything is revoked, but the log has no line about it: {e}"),
            )),
        },
    });
    Ok(reports)
}

/// How long `revoke` waits for the agent's processes to be gone after the kill: 20 looks, half a second apart.
const WAIT_LOOKS: u32 = 20;
const WAIT_STEP: &str = "0.5";

/// Runs one command of the agent-sessions step. A failure does not stop the kill switch: it is kept, the next step still runs,
/// and the step ends with "needs a look". Every command that ran is one line in the audit log.
fn soft_step(
    sys: &dyn Sys,
    ctx: &mut Ctx,
    problems: &mut Vec<String>,
    what: (String, String),
    cmd: &str,
    args: &[&str],
) {
    let (en, de) = what;
    let lang = ctx.lang;
    ctx.note(lang.pick(de.clone(), en.clone()));
    if ctx.dry {
        return;
    }
    let r = sys.run(cmd, args);
    let line = if r.ok {
        format!("revoke: {en}")
    } else {
        problems.push(lang.pick(
            format!("{de} ist fehlgeschlagen: {}", first_line(&r.out)),
            format!("{en} failed: {}", first_line(&r.out)),
        ));
        format!("revoke: {en} FAILED")
    };
    // A missing log line must not stop the kill switch; the last step of revoke says so.
    let _ = audit(sys, false, &line, Lang::En);
}

/// Why a look at the machine failed: the command and what it said (nothing, when it said nothing).
type Why = (String, String);

fn could_not(cmd: &str, r: &Run) -> Why {
    (cmd.to_owned(), first_line(&r.out))
}

/// [`Why`] in one line: what the command said, or that it failed.
fn why_text(w: &Why, lang: Lang) -> String {
    if w.1.trim().is_empty() {
        lang.pick(format!("{} fehlgeschlagen", w.0), format!("{} failed", w.0))
    } else {
        w.1.clone()
    }
}

/// The agent's processes. pgrep answers "none" with a failure and no output at all; any other failure (an error, no pgrep,
/// a timeout) leaves a message and is `Err`: not being able to look never counts as "no processes".
fn agent_pids(sys: &dyn Sys) -> Result<Vec<String>, Why> {
    let r = sys.run("pgrep", &["-u", AGENT_USER]);
    if r.ok {
        Ok(r.out.split_whitespace().map(str::to_owned).collect())
    } else if r.out.trim().is_empty() {
        Ok(Vec::new())
    } else {
        Err(could_not("pgrep", &r))
    }
}

/// Whether the agent has a login session. `Err` when loginctl could not tell: that never counts as "no session".
fn agent_has_session(sys: &dyn Sys) -> Result<bool, Why> {
    let r = sys.run("loginctl", &["list-sessions", "--no-legend"]);
    if r.ok {
        Ok(r.out.contains(AGENT_USER))
    } else {
        Err(could_not("loginctl", &r))
    }
}

/// Whether the agent's user manager runs. `systemctl is-active --quiet` says "not running" with a failure and no output;
/// a failure with a message (no systemd bus, a timeout) is `Err`.
fn user_manager_state(sys: &dyn Sys, unit: &str) -> Result<bool, Why> {
    let r = sys.run("systemctl", &["is-active", "--quiet", unit]);
    if r.ok {
        Ok(true)
    } else if r.out.trim().is_empty() {
        Ok(false)
    } else {
        Err(could_not("systemctl", &r))
    }
}

/// What of the agent user is still there: processes, a login session, its systemd user manager. Whatever could not be
/// looked at is named too, so `revoke` never says "nothing left" without having seen it.
/// Each thing that is left, in English (for the audit log) and in the reader's language.
fn agent_leftovers(sys: &dyn Sys, manager: Option<&str>, lang: Lang) -> Vec<(String, String)> {
    let mut left: Vec<(String, String)> = Vec::new();
    match agent_pids(sys) {
        Ok(pids) if pids.is_empty() => {}
        Ok(pids) => left.push((
            format!("processes still running (pid {})", pids.join(", ")),
            format!("Prozesse laufen noch (pid {})", pids.join(", ")),
        )),
        Err(e) => left.push((
            format!("could not check for processes ({})", why_text(&e, Lang::En)),
            format!("Prozesse ließen sich nicht prüfen ({})", why_text(&e, lang)),
        )),
    }
    match agent_has_session(sys) {
        Ok(false) => {}
        Ok(true) => left.push((
            "a login session is still open".to_owned(),
            "eine Anmeldung ist noch offen".to_owned(),
        )),
        Err(e) => left.push((
            format!(
                "could not check for login sessions ({})",
                why_text(&e, Lang::En)
            ),
            format!(
                "Anmeldungen ließen sich nicht prüfen ({})",
                why_text(&e, lang)
            ),
        )),
    }
    match manager.map(|unit| (unit, user_manager_state(sys, unit))) {
        Some((_, Ok(false))) => {}
        Some((unit, Ok(true))) => left.push((
            format!("the user manager {unit} is still running"),
            format!("der Benutzer-Manager {unit} läuft noch"),
        )),
        Some((unit, Err(e))) => left.push((
            format!(
                "could not check the user manager {unit} ({})",
                why_text(&e, Lang::En)
            ),
            format!(
                "der Benutzer-Manager {unit} ließ sich nicht prüfen ({})",
                why_text(&e, lang)
            ),
        )),
        None => left.push((
            format!(
                "could not find the user id of {AGENT_USER}, so its user manager was not checked"
            ),
            format!(
                "die Benutzer-ID von {AGENT_USER} wurde nicht gefunden, darum wurde sein Benutzer-Manager nicht geprüft"
            ),
        )),
    }
    left
}

/// The "Agent sessions" step of `revoke`. Order matters: the way in is already shut (services stopped), then lingering goes, the
/// systemd user manager of the agent stops (it would start processes again), the sessions end, only then `pkill`, then a bounded
/// wait until no process is left. Only a look at the real state, after all that, decides what is reported.
fn end_agent_sessions(sys: &dyn Sys, dry: bool, lang: Lang) -> StepReport {
    let mut ctx = Ctx::new(sys, dry, lang);
    let name = "Agent sessions";
    let none_open = lang.pick("keine Agenten-Sitzung offen", "no agent session open");
    if !user_exists(sys, AGENT_USER) {
        return StepReport {
            name,
            outcome: finish(ctx, none_open),
        };
    }
    let manager = passwd_field(sys, AGENT_USER, 2).map(|uid| format!("user@{uid}.service"));
    // Whatever cannot be looked at counts as "there": the steps run, and the last look names it.
    let manager_running = manager
        .as_deref()
        .is_none_or(|u| user_manager_state(sys, u).unwrap_or(true));
    let linger_file = format!("/var/lib/systemd/linger/{AGENT_USER}");
    let lingering = sys.exists(&linger_file);
    let has_session = agent_has_session(sys).unwrap_or(true);
    let had_procs = agent_pids(sys).map_or(true, |p| !p.is_empty());
    if !(manager_running || lingering || has_session || had_procs) {
        return StepReport {
            name,
            outcome: finish(ctx, none_open),
        };
    }
    let mut problems = Vec::new();
    if lingering {
        soft_step(
            sys,
            &mut ctx,
            &mut problems,
            (
                format!("turn off lingering for {AGENT_USER}"),
                format!("Weiterlaufen nach dem Abmelden (Lingering) für {AGENT_USER} ausschalten"),
            ),
            "loginctl",
            &["disable-linger", AGENT_USER],
        );
    }
    if let (true, Some(unit)) = (manager_running, manager.as_deref()) {
        soft_step(
            sys,
            &mut ctx,
            &mut problems,
            (
                format!("stop the user manager {unit}"),
                format!("den Benutzer-Manager {unit} anhalten"),
            ),
            "systemctl",
            &["stop", unit],
        );
    }
    if has_session || (!dry && agent_has_session(sys).unwrap_or(true)) {
        soft_step(
            sys,
            &mut ctx,
            &mut problems,
            (
                format!("end the login sessions of {AGENT_USER}"),
                format!("die Anmeldungen von {AGENT_USER} beenden"),
            ),
            "loginctl",
            &["terminate-user", AGENT_USER],
        );
    }
    // Exactly this user's processes, nothing else. pkill answers "nothing matched" with a failure too, so it is never
    // trusted: the real state is looked at afterwards.
    if dry {
        if had_procs {
            ctx.note(lang.pick(
                format!("die Prozesse von {AGENT_USER} beenden"),
                format!("end the processes of {AGENT_USER}"),
            ));
        }
    } else if agent_pids(sys).map_or(true, |p| !p.is_empty()) {
        ctx.note(lang.pick(
            format!("die Prozesse von {AGENT_USER} beenden"),
            format!("end the processes of {AGENT_USER}"),
        ));
        let killed = sys.run("pkill", &["-KILL", "-u", AGENT_USER]);
        let _ = audit(
            sys,
            false,
            &format!(
                "revoke: pkill -KILL -u {AGENT_USER} ({})",
                killed.out.trim()
            ),
            Lang::En,
        );
        for _ in 0..WAIT_LOOKS {
            if agent_pids(sys).is_ok_and(|p| p.is_empty()) {
                break;
            }
            sys.run("sleep", &[WAIT_STEP]);
        }
    }
    if !dry {
        let left = agent_leftovers(sys, manager.as_deref(), lang);
        let left_en: Vec<&str> = left.iter().map(|l| l.0.as_str()).collect();
        let left_shown: Vec<&str> = left
            .iter()
            .map(|l| lang.pick(l.1.as_str(), l.0.as_str()))
            .collect();
        let _ = audit(
            sys,
            false,
            &if left.is_empty() {
                "revoke: agent sessions ended, nothing left".to_owned()
            } else {
                format!("revoke: left after all steps: {}", left_en.join("; "))
            },
            Lang::En,
        );
        if !left.is_empty() || !problems.is_empty() {
            let mut text = String::new();
            if !left.is_empty() {
                text.push_str(&lang.pick(
                    format!(
                        "von {AGENT_USER} ist noch etwas übrig: {}; beende es von Hand",
                        left_shown.join("; ")
                    ),
                    format!(
                        "still left of {AGENT_USER}: {}; end them by hand",
                        left_shown.join("; ")
                    ),
                ));
            }
            if !problems.is_empty() {
                if !text.is_empty() {
                    text.push_str(" · ");
                }
                text.push_str(&problems.join("; "));
            }
            return StepReport {
                name,
                outcome: Outcome::Attention(text),
            };
        }
    }
    StepReport {
        name,
        outcome: finish(ctx, none_open),
    }
}

/// Whether any step wants a person to look at it (the summary must not say "revoked" then).
pub fn needs_a_look(reports: &[StepReport]) -> bool {
    reports
        .iter()
        .any(|r| matches!(r.outcome, Outcome::Attention(_)))
}

/// Appends one line to the audit log. A revoke must not fail because of the log, so the caller decides what to do with
/// the error (revoke reports it as a step that needs a look instead of saying "done").
pub fn audit(sys: &dyn Sys, dry: bool, event: &str, lang: Lang) -> Result<(), String> {
    audit_value(
        sys,
        dry,
        serde_json::json!({ "event": event, "by": "stonewave-cli" }),
        lang,
    )
}

/// [`audit`] with a line of the caller's own fields (`admin trust` writes the fingerprint and the time).
pub fn audit_value(
    sys: &dyn Sys,
    dry: bool,
    event: serde_json::Value,
    lang: Lang,
) -> Result<(), String> {
    if dry || !sys.exists(AUDIT) {
        return Ok(());
    }
    let line = event.to_string();
    let old = sys.read(AUDIT).unwrap_or_default();
    let mode = sys.stat(AUDIT).map_or(0o640, |s| s.mode);
    sys.write(
        AUDIT,
        &format!(
            "{old}{line}
"
        ),
        mode,
    )
    .map_err(|e| {
        lang.pick(
            format!("konnte {AUDIT} nicht schreiben: {e}"),
            format!("could not write {AUDIT}: {e}"),
        )
    })?;
    if !sys.is_symlink(AUDIT) {
        let r = sys.run(
            "chown",
            &["-h", &format!("{AGENT_USER}:{DAEMON_USER}"), AUDIT],
        );
        if !r.ok {
            return Err(lang.pick(
                format!(
                    "konnte {AUDIT} nicht an den Stonewave-Dienst zurückgeben: {}",
                    r.out.trim()
                ),
                format!(
                    "could not give {AUDIT} back to the daemon: {}",
                    r.out.trim()
                ),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
pub mod fake {
    //! A made-up server: files, users and services in memory.
    use super::*;
    use std::cell::RefCell;
    use std::collections::{BTreeMap, BTreeSet};

    #[derive(Default)]
    pub struct Fake {
        pub files: RefCell<BTreeMap<String, (String, u32, String, String)>>,
        pub dirs: RefCell<BTreeMap<String, (u32, String, String)>>,
        pub users: RefCell<BTreeMap<String, String>>, // name -> shell
        pub groups_of: RefCell<BTreeMap<String, String>>, // name -> "g1 g2"
        pub expired: RefCell<BTreeSet<String>>,
        pub active: RefCell<BTreeSet<String>>,
        pub enabled: RefCell<BTreeSet<String>>,
        pub log: RefCell<Vec<String>>,
        pub no_sshd: bool,
        pub bad_sshd_config: bool,
        pub no_bin: bool,
        pub fail_pkill: bool,
        /// The user manager cannot be stopped.
        pub fail_stop_manager: bool,
        /// pgrep cannot look (an error with a message, not "none").
        pub fail_pgrep: bool,
        /// `loginctl list-sessions` fails.
        pub fail_list_sessions: bool,
        /// `getent passwd` fails although the user exists.
        pub fail_getent: bool,
        /// After pkill the processes need this many more looks (pgrep calls) to be gone.
        pub dying: RefCell<u32>,
        pub killed: RefCell<bool>,
        pub fail_write: RefCell<Option<String>>,
        pub sessions: RefCell<bool>,
        pub procs: RefCell<bool>,
        pub euid: u32,
        pub links: RefCell<BTreeSet<String>>,
        /// The agent sshd is active, but only listens after this many more looks (a restart is not instant).
        pub listen_after: RefCell<u32>,
        /// How often health paused to wait for the port.
        pub pauses: RefCell<u32>,
        /// Ports other socket units listen on: port -> unit.
        pub taken: RefCell<BTreeMap<u16, String>>,
        /// Units that failed too often in a row.
        pub failed: RefCell<BTreeSet<String>>,
    }

    impl Fake {
        pub fn new() -> Fake {
            let f = Fake::default();
            f.files.borrow_mut().insert(
                SSHD_BIN.into(),
                (String::new(), 0o755, "root".into(), "root".into()),
            );
            f.files.borrow_mut().insert(
                BIN.into(),
                (String::new(), 0o755, "root".into(), "root".into()),
            );
            f
        }
        pub fn commands(&self) -> Vec<String> {
            self.log.borrow().clone()
        }
        pub fn clear_log(&self) {
            self.log.borrow_mut().clear();
        }
        pub fn file(&self, p: &str) -> Option<String> {
            self.files.borrow().get(p).map(|f| f.0.clone())
        }
        pub fn set_file(&self, p: &str, content: &str, mode: u32, user: &str, group: &str) {
            self.files
                .borrow_mut()
                .insert(p.into(), (content.into(), mode, user.into(), group.into()));
        }
    }

    impl Sys for Fake {
        fn read(&self, path: &str) -> Option<String> {
            self.files.borrow().get(path).map(|f| f.0.clone())
        }
        fn exists(&self, path: &str) -> bool {
            if self.no_sshd && path == SSHD_BIN {
                return false;
            }
            if self.no_bin && path == BIN {
                return false;
            }
            self.files.borrow().contains_key(path) || self.dirs.borrow().contains_key(path)
        }
        fn stat(&self, path: &str) -> Option<Stat> {
            if let Some(f) = self.files.borrow().get(path) {
                return Some(Stat {
                    mode: f.1,
                    user: f.2.clone(),
                    group: f.3.clone(),
                });
            }
            self.dirs.borrow().get(path).map(|d| Stat {
                mode: d.0,
                user: d.1.clone(),
                group: d.2.clone(),
            })
        }
        fn write(&self, path: &str, content: &str, mode: u32) -> Result<(), String> {
            self.log.borrow_mut().push(format!("write {path} {mode:o}"));
            if self.fail_write.borrow().as_deref() == Some(path) {
                return Err("Read-only file system".into());
            }
            let (u, g) = self
                .files
                .borrow()
                .get(path)
                .map_or(("root".to_owned(), "root".to_owned()), |f| {
                    (f.2.clone(), f.3.clone())
                });
            self.files
                .borrow_mut()
                .insert(path.into(), (content.into(), mode, u, g));
            Ok(())
        }
        fn chmod_file(&self, path: &str, mode: u32) -> Result<(), String> {
            self.log
                .borrow_mut()
                .push(format!("chmod {mode:04o} {path}"));
            if self.links.borrow().contains(path) {
                return Err("is a symbolic link".into());
            }
            if let Some(f) = self.files.borrow_mut().get_mut(path) {
                f.1 = mode;
            }
            Ok(())
        }
        fn mkdir(&self, path: &str, mode: u32) -> Result<(), String> {
            self.log.borrow_mut().push(format!("mkdir {path} {mode:o}"));
            let (u, g) = self
                .dirs
                .borrow()
                .get(path)
                .map_or(("root".to_owned(), "root".to_owned()), |d| {
                    (d.1.clone(), d.2.clone())
                });
            self.dirs.borrow_mut().insert(path.into(), (mode, u, g));
            Ok(())
        }
        fn remove(&self, path: &str) {
            self.files.borrow_mut().remove(path);
        }
        fn listening(&self, port: u16) -> bool {
            if *self.listen_after.borrow() > 0 {
                *self.listen_after.borrow_mut() -= 1;
                return false;
            }
            let own =
                sshport::in_config(self.files.borrow().get(SSHD_CONFIG).map(|f| f.0.as_str()));
            self.taken.borrow().contains_key(&port)
                || (port == own && self.active.borrow().contains("stonewave-sshd"))
        }
        fn pause(&self, _ms: u64) {
            *self.pauses.borrow_mut() += 1;
        }
        fn euid(&self) -> u32 {
            self.euid
        }
        fn is_symlink(&self, path: &str) -> bool {
            self.links.borrow().contains(path)
        }
        fn run(&self, cmd: &str, args: &[&str]) -> Run {
            let ok = |out: &str| Run {
                ok: true,
                out: out.into(),
            };
            let no = |out: &str| Run {
                ok: false,
                out: out.into(),
            };
            let readonly = matches!(cmd, "id" | "getent" | "chage" | "pgrep" | "ss")
                || cmd == SSHD_BIN
                || (cmd == "systemctl"
                    && args.first().is_some_and(|a| {
                        a.starts_with("is-") || *a == "show" || *a == "list-sockets"
                    }))
                || cmd == "sleep"
                || (cmd == "loginctl" && args.first() == Some(&"list-sessions"));
            if !readonly {
                self.log
                    .borrow_mut()
                    .push(format!("{cmd} {}", args.join(" ")));
            }
            match (cmd, args) {
                ("systemctl", ["list-sockets", ..]) => ok(&self
                    .taken
                    .borrow()
                    .iter()
                    .map(|(port, unit)| format!("[::]:{port} {unit}.socket {unit}.service\n"))
                    .collect::<String>()),
                ("systemctl", ["is-failed", _, name]) => {
                    if self.failed.borrow().contains(*name) {
                        ok("")
                    } else {
                        no("")
                    }
                }
                ("systemctl", ["reset-failed", name]) => {
                    self.failed.borrow_mut().remove(*name);
                    ok("")
                }
                ("id", ["-u", name]) => {
                    if self.users.borrow().contains_key(*name) {
                        ok("1000")
                    } else {
                        no("no such user")
                    }
                }
                ("id", ["-nG", name]) => ok(self
                    .groups_of
                    .borrow()
                    .get(*name)
                    .map_or(*name, |s| s.as_str())),
                ("getent", ["passwd", _]) if self.fail_getent => no(""),
                ("getent", ["passwd", name]) => match self.users.borrow().get(*name) {
                    Some(shell) => ok(&format!("{name}:x:999:999::/home/{name}:{shell}")),
                    None => no(""),
                },
                ("chage", ["-l", name]) => ok(&format!(
                    "Account expires\t\t\t\t\t\t: {}\n",
                    if self.expired.borrow().contains(*name) {
                        "Jan 02, 1970"
                    } else {
                        "never"
                    }
                )),
                ("useradd", rest) => {
                    let name = rest.last().unwrap();
                    let shell = rest
                        .iter()
                        .position(|a| *a == "--shell")
                        .map_or("/bin/sh", |i| rest[i + 1]);
                    self.users.borrow_mut().insert((*name).into(), shell.into());
                    ok("")
                }
                ("usermod", rest) => {
                    let name = rest.last().unwrap();
                    if let Some(i) = rest.iter().position(|a| *a == "--shell") {
                        self.users
                            .borrow_mut()
                            .insert((*name).into(), rest[i + 1].into());
                    }
                    if let Some(i) = rest.iter().position(|a| *a == "--expiredate") {
                        if rest[i + 1].is_empty() {
                            self.expired.borrow_mut().remove(*name);
                        } else {
                            self.expired.borrow_mut().insert((*name).into());
                        }
                    }
                    ok("")
                }
                ("chown", ["-h", who, path]) => {
                    let (u, g) = who.split_once(':').unwrap();
                    if let Some(f) = self.files.borrow_mut().get_mut(*path) {
                        f.2 = u.into();
                        f.3 = g.into();
                    }
                    if let Some(d) = self.dirs.borrow_mut().get_mut(*path) {
                        d.1 = u.into();
                        d.2 = g.into();
                    }
                    ok("")
                }
                ("chmod", [mode, path]) => {
                    let m = u32::from_str_radix(mode, 8).unwrap();
                    if let Some(f) = self.files.borrow_mut().get_mut(*path) {
                        f.1 = m;
                    }
                    ok("")
                }
                ("ssh-keygen", rest) => {
                    let path = rest.last().unwrap();
                    self.set_file(path, "KEY", 0o600, "root", "root");
                    ok("")
                }
                (c, ["-t", "-f", path]) if c == SSHD_BIN => {
                    if self.bad_sshd_config || self.file(path).is_none() {
                        no("Bad configuration option")
                    } else {
                        ok("")
                    }
                }
                ("systemctl", ["is-active", "--quiet", unit]) => {
                    if self.active.borrow().contains(*unit) {
                        ok("")
                    } else {
                        no("")
                    }
                }
                ("systemctl", ["is-enabled", "--quiet", unit]) => {
                    if self.enabled.borrow().contains(*unit) {
                        ok("")
                    } else {
                        no("")
                    }
                }
                ("systemctl", ["enable", "--now", unit]) => {
                    self.enabled.borrow_mut().insert((*unit).into());
                    self.active.borrow_mut().insert((*unit).into());
                    ok("")
                }
                ("systemctl", ["disable", "--now", unit]) => {
                    self.enabled.borrow_mut().remove(*unit);
                    self.active.borrow_mut().remove(*unit);
                    ok("")
                }
                ("systemctl", ["stop", unit]) if unit.starts_with("user@") => {
                    if self.fail_stop_manager {
                        return no("Failed to stop unit");
                    }
                    self.active.borrow_mut().remove(*unit);
                    ok("")
                }
                ("systemctl", _) => ok(""),
                ("loginctl", ["disable-linger", user]) => {
                    self.files
                        .borrow_mut()
                        .remove(&format!("/var/lib/systemd/linger/{user}"));
                    ok("")
                }
                ("loginctl", ["list-sessions", ..]) if self.fail_list_sessions => {
                    no("Failed to connect to bus")
                }
                ("loginctl", ["list-sessions", ..]) => {
                    if *self.sessions.borrow() {
                        ok("3 1000 stonewave-agent seat0")
                    } else {
                        ok("")
                    }
                }
                ("loginctl", ["terminate-user", _]) => {
                    *self.sessions.borrow_mut() = false;
                    *self.procs.borrow_mut() = false;
                    ok("")
                }
                ("pgrep", _) if self.fail_pgrep => no("pgrep: cannot read /proc"),
                ("pgrep", _) => {
                    if *self.procs.borrow() && *self.killed.borrow() {
                        let mut d = self.dying.borrow_mut();
                        if *d == 0 {
                            *self.procs.borrow_mut() = false;
                        } else {
                            *d -= 1;
                        }
                    }
                    if *self.procs.borrow() {
                        ok("4242\n")
                    } else {
                        no("")
                    }
                }
                ("pkill", _) => {
                    if self.fail_pkill {
                        return no("Operation not permitted");
                    }
                    *self.killed.borrow_mut() = true;
                    if *self.dying.borrow() == 0 {
                        *self.procs.borrow_mut() = false;
                    }
                    ok("")
                }
                _ => ok(""),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::Fake;
    use super::*;
    use crate::doctor::{Check, Level};

    // A real-looking ed25519 public key blob: length-prefixed "ssh-ed25519" and 32 bytes.
    fn ed25519_line(seed: u8, name: &str) -> String {
        let mut blob = Vec::new();
        blob.extend_from_slice(&11u32.to_be_bytes());
        blob.extend_from_slice(b"ssh-ed25519");
        blob.extend_from_slice(&32u32.to_be_bytes());
        blob.extend_from_slice(&[seed; 32]);
        format!("ssh-ed25519 {} {name}", b64::encode(&blob))
    }

    fn checks(level: Level) -> Vec<Check> {
        vec![
            Check {
                id: "os",
                label: "System",
                label_de: "System",
                level,
                detail: "x".into(),
                detail_de: "x".into(),
            },
            Check {
                id: "outbound",
                label: "Outbound",
                label_de: "Outbound",
                level: Level::Fail,
                detail: "no".into(),
                detail_de: "no".into(),
            },
            Check {
                id: "disk",
                label: "Disk",
                label_de: "Disk",
                level: Level::Ok,
                detail: "ok".into(),
                detail_de: "ok".into(),
            },
            Check {
                id: "clock",
                label: "Clock",
                label_de: "Clock",
                level: Level::Ok,
                detail: "ok".into(),
                detail_de: "ok".into(),
            },
        ]
    }

    fn cfg(trust: Vec<TrustKey>) -> Config<'static> {
        Config {
            lang: Lang::En,
            version: "0.2.0",
            trust,
            restart_daemon: false,
            agent_ssh: None,
        }
    }

    fn run(fake: &Fake, dry: bool, trust: Vec<TrustKey>) -> Vec<StepReport> {
        run_steps(fake, dry, &cfg(trust), &checks(Level::Ok), |_| {}).expect("setup runs")
    }

    fn run_with(fake: &Fake, agent_ssh: Option<bool>) -> Vec<StepReport> {
        let cfg = Config {
            agent_ssh,
            ..cfg(vec![])
        };
        run_steps(fake, false, &cfg, &checks(Level::Ok), |_| {}).expect("setup runs")
    }

    fn fine(reports: &[StepReport]) {
        for r in reports {
            assert!(
                !matches!(r.outcome, Outcome::Attention(_)),
                "{}: {:?}",
                r.name,
                r.outcome
            );
        }
    }

    #[test]
    fn a_server_set_up_without_agent_ssh_gets_no_door_and_stays_so() {
        let fake = Fake::new();
        let first = run_with(&fake, Some(false));
        fine(&first);
        assert!(fake.exists(NO_AGENT_SSH));
        assert!(!fake.exists(SSHD_CONFIG), "no sshd is configured");
        assert!(!is_enabled(&fake, "stonewave-sshd"));
        assert!(
            is_active(&fake, "stonewaved"),
            "the daemon reports all the same"
        );
        let said = format!("{first:?}");
        assert!(
            said.contains("the daemon runs, without agent SSH"),
            "{said}"
        );

        // setup run again, as connect does, without any of the two options
        let again = run_with(&fake, None);
        fine(&again);
        assert!(!has_changes(&again), "{again:?}");
        assert!(!fake.exists(SSHD_CONFIG));
    }

    #[test]
    fn the_door_closes_even_when_the_run_stops_before_its_step() {
        let fake = Fake::new();
        run(&fake, false, vec![]);
        let cfg = Config {
            agent_ssh: Some(false),
            ..cfg(vec![])
        };
        let (done, why) = run_steps(&fake, false, &cfg, &checks(Level::Fail), |_| {})
            .expect_err("the precheck stops the run");
        assert!(why.contains("Precheck"), "{why}");
        assert!(
            format!("{done:?}").contains("switch stonewave-sshd off"),
            "{done:?}"
        );
        assert!(
            fake.exists(NO_AGENT_SSH),
            "a later plain setup keeps it closed"
        );
        assert!(!is_active(&fake, "stonewave-sshd"));
        assert!(!is_enabled(&fake, "stonewave-sshd"));
        assert_eq!(fake.users.borrow()[AGENT_USER], "/usr/sbin/nologin");
    }

    #[test]
    fn a_new_server_that_stops_early_still_gets_no_door_later() {
        let fake = Fake::new();
        let cfg = Config {
            agent_ssh: Some(false),
            ..cfg(vec![])
        };
        run_steps(&fake, false, &cfg, &checks(Level::Fail), |_| {}).expect_err("stopped");
        assert!(fake.exists(NO_AGENT_SSH));
        fine(&run_with(&fake, None));
        assert!(!fake.exists(SSHD_CONFIG));
        assert!(!is_enabled(&fake, "stonewave-sshd"));
        assert_eq!(fake.users.borrow()[AGENT_USER], "/usr/sbin/nologin");
    }

    #[test]
    fn the_agent_ssh_can_be_switched_off_and_on_again() {
        let fake = Fake::new();
        run(&fake, false, vec![]);
        assert!(is_active(&fake, "stonewave-sshd"));

        let off = run_with(&fake, Some(false));
        fine(&off);
        assert!(!is_active(&fake, "stonewave-sshd"));
        assert!(!is_enabled(&fake, "stonewave-sshd"));
        assert!(
            format!("{off:?}").contains("switch stonewave-sshd off"),
            "{off:?}"
        );
        assert!(format!("{off:?}").contains("restart stonewaved"), "{off:?}");
        assert_eq!(
            fake.users.borrow()[AGENT_USER],
            "/usr/sbin/nologin",
            "the server's own sshd lets it in no more either"
        );
        assert!(!has_changes(&run_with(&fake, None)));

        let on = run_with(&fake, Some(true));
        fine(&on);
        assert!(!fake.exists(NO_AGENT_SSH));
        assert!(is_active(&fake, "stonewave-sshd"));
        assert!(is_enabled(&fake, "stonewave-sshd"));
        assert!(format!("{on:?}").contains("restart stonewaved"), "{on:?}");
        assert_eq!(fake.users.borrow()[AGENT_USER], "/bin/sh");
        assert!(!has_changes(&run_with(&fake, None)));
    }

    #[test]
    fn trust_file_accepts_good_keys_and_names_devices() {
        let text = format!(
            "# admin devices\n\n{}\n{}\n",
            ed25519_line(1, "Office PC"),
            ed25519_line(2, "")
        );
        let keys = parse_trust_file(&text, Lang::En).unwrap();
        assert_eq!(keys.len(), 2);
        assert_eq!(keys[0].device, "Office PC");
        assert_eq!(keys[1].device, "device-2", "a missing name gets a number");
    }

    #[test]
    fn trust_file_refuses_what_is_not_a_plain_key() {
        let good = ed25519_line(1, "x");
        let key = good.split(' ').nth(1).unwrap().to_owned();
        for (line, why) in [
            (format!("ssh-rsa {key} x"), "key type"),
            (
                format!("ssh-ed25519-cert-v01@openssh.com {key} x"),
                "certificate",
            ),
            (
                format!("command=\"rm -rf /\" ssh-ed25519 {key} x"),
                "options in front",
            ),
            ("ssh-ed25519 !!!notbase64 x".to_owned(), "base64"),
            (
                format!("ecdsa-sha2-nistp256 {key} x"),
                "key that does not match its type",
            ),
            ("ssh-ed25519".to_owned(), "no key"),
        ] {
            assert!(parse_trust_file(&line, Lang::En).is_err(), "{why}: {line}");
        }
    }

    #[test]
    fn device_names_cannot_smuggle_a_second_line_or_options() {
        let line = ed25519_line(1, "evil\" ; rm -rf /");
        let k = parse_key_line(&line, "d").unwrap();
        assert!(!k.device.contains(['"', ';', '\n']));
        assert!(render_key(&k).lines().count() == 1);
    }

    #[test]
    fn first_run_sets_everything_up() {
        let fake = Fake::new();
        let reports = run(
            &fake,
            false,
            vec![parse_key_line(&ed25519_line(1, "Office PC"), "d").unwrap()],
        );
        assert_eq!(reports.len(), 8);
        assert!(fake.users.borrow().contains_key(AGENT_USER));
        assert!(fake.users.borrow().contains_key(DAEMON_USER));
        assert!(fake.active.borrow().contains("stonewave-sshd"));
        assert!(fake.active.borrow().contains("stonewaved"));
        assert!(
            fake.file(TRUST)
                .unwrap()
                .contains("stonewave-device:Office PC")
        );
        assert_eq!(fake.file(SSHD_CONFIG).unwrap(), sshd_config(AGENT_PORT));
        assert!(fake.file(HOST_KEY).is_some());
        assert!(fake.file(KRL).is_some());
        assert!(fake.file(STATE).unwrap().contains("\"revoked\":false"));
        let st = fake.stat(AUDIT).unwrap();
        assert_eq!(
            (st.mode, st.user.as_str(), st.group.as_str()),
            (0o640, AGENT_USER, DAEMON_USER)
        );
        // The agent user is never made a member of a group with power.
        assert!(!fake.commands().iter().any(|c| c.contains("sudo")));
    }

    #[test]
    fn second_run_changes_nothing() {
        let fake = Fake::new();
        let trust = vec![parse_key_line(&ed25519_line(1, "Office PC"), "d").unwrap()];
        run(&fake, false, trust.clone());
        fake.clear_log();
        let again = run(&fake, false, trust);
        assert!(!has_changes(&again), "second run: {again:#?}");
        assert!(
            fake.commands().is_empty(),
            "second run touched the machine: {:?}",
            fake.commands()
        );
    }

    #[test]
    fn dry_run_touches_nothing_and_matches_the_real_plan() {
        let fake = Fake::new();
        let trust = vec![parse_key_line(&ed25519_line(1, "Office PC"), "d").unwrap()];
        let plan = run(&fake, true, trust.clone());
        assert!(has_changes(&plan));
        assert!(
            fake.commands().is_empty(),
            "dry run did something: {:?}",
            fake.commands()
        );
        assert!(fake.users.borrow().is_empty());
        assert!(fake.file(STATE).is_none());
        let planned: Vec<String> = plan
            .iter()
            .filter(|r| matches!(r.outcome, Outcome::Changed(_)))
            .map(|r| r.name.to_owned())
            .collect();
        let real = run(&fake, false, trust);
        let done: Vec<String> = real
            .iter()
            .filter(|r| matches!(r.outcome, Outcome::Changed(_)))
            .map(|r| r.name.to_owned())
            .collect();
        assert_eq!(planned, done, "the plan names the steps that then change");
    }

    #[test]
    fn trust_list_only_grows_and_keeps_existing_names() {
        let fake = Fake::new();
        let a = parse_key_line(&ed25519_line(1, "Office PC"), "d").unwrap();
        let b = parse_key_line(&ed25519_line(2, "iPhone"), "d").unwrap();
        run(&fake, false, vec![a.clone()]);
        run(&fake, false, vec![b.clone()]);
        let list = read_trust(&fake.file(TRUST).unwrap());
        assert_eq!(list.len(), 2);
        // The same key under another name does not rename or duplicate it.
        let a2 = TrustKey {
            device: "other".into(),
            ..a.clone()
        };
        run(&fake, false, vec![a2]);
        let list = read_trust(&fake.file(TRUST).unwrap());
        assert_eq!(list.iter().filter(|k| k.key == a.key).count(), 1);
        assert_eq!(list[0].device, "Office PC");
    }

    #[test]
    fn without_a_trusted_device_setup_says_so() {
        let fake = Fake::new();
        let r = run(&fake, false, vec![]);
        let step = r.iter().find(|r| r.name == "Admin keys").unwrap();
        match &step.outcome {
            Outcome::Changed(c) => assert!(
                c.iter()
                    .any(|c| c.0.contains("no admin device is trusted yet"))
            ),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_trust_file_with_lines_we_do_not_know_is_never_rewritten() {
        let fake = Fake::new();
        let a = parse_key_line(&ed25519_line(1, "Office PC"), "d").unwrap();
        run(&fake, false, vec![a.clone()]);
        let hand = format!(
            "{}ssh-rsa AAAAB3NzaC1yc2E= some-old-ca\n",
            fake.file(TRUST).unwrap()
        );
        fake.set_file(TRUST, &hand, 0o644, "root", "root");
        assert_eq!(foreign_lines(&hand), vec![4]);
        let err = run_steps(&fake, false, &cfg(vec![a]), &checks(Level::Ok), |_| {}).unwrap_err();
        assert!(err.1.contains("Admin keys"), "{err:?}");
        assert_eq!(
            fake.file(TRUST).unwrap(),
            hand,
            "the file stays as the admin left it"
        );
        assert!(revoke(&fake, false, Some("Office PC"), Lang::En).is_err());
        assert_eq!(fake.file(TRUST).unwrap(), hand);
    }

    #[test]
    fn a_planted_link_in_place_of_the_server_key_is_refused() {
        let fake = Fake::new();
        run(&fake, false, vec![]);
        fake.set_file(SERVER_KEY, "x", 0o777, "stonewave", "stonewave");
        fake.links.borrow_mut().insert(SERVER_KEY.to_owned());
        fake.clear_log();
        let err = daemon(&fake, false, "0.2.0", false, Lang::En).unwrap_err();
        assert!(err.contains("symbolic link"), "{err}");
        assert!(
            !fake
                .commands()
                .iter()
                .any(|c| c.starts_with("chown") || c.starts_with("chmod")),
            "{:?}",
            fake.commands()
        );
    }

    #[test]
    fn a_planted_symbolic_link_never_makes_root_change_something_else() {
        let fake = Fake::new();
        run(&fake, false, vec![]);
        // the daemon's user owns its folder and replaces the audit log by a link
        fake.links.borrow_mut().insert(AUDIT.to_owned());
        fake.set_file(AUDIT, "", 0o777, "stonewave", "stonewave");
        fake.clear_log();
        let err = logbook(&fake, false, Lang::En).unwrap_err();
        assert!(err.contains("symbolic link"), "{err}");
        assert!(
            !fake
                .commands()
                .iter()
                .any(|c| c.starts_with("chown") || c.starts_with("chmod")),
            "no chown or chmod ran: {:?}",
            fake.commands()
        );
        // and the same for a folder
        fake.links.borrow_mut().insert(VAR_LOG.to_owned());
        fake.dirs.borrow_mut().insert(
            VAR_LOG.to_owned(),
            (0o777, "stonewave".into(), "stonewave".into()),
        );
        assert!(logbook(&fake, false, Lang::En).is_err());
    }

    #[test]
    fn the_agent_user_may_not_sit_in_powerful_groups() {
        let fake = Fake::new();
        run(&fake, false, vec![]);
        fake.groups_of
            .borrow_mut()
            .insert(AGENT_USER.into(), "stonewave-agent sudo".into());
        let err = run_steps(&fake, false, &cfg(vec![]), &checks(Level::Ok), |_| {});
        match err {
            Err((_, msg)) => assert!(msg.contains("Users"), "{msg}"),
            Ok(_) => panic!("must stop"),
        }
    }

    #[test]
    fn a_port_somebody_else_holds_is_left_to_them_and_the_next_free_one_is_kept() {
        let fake = Fake::new();
        fake.taken
            .borrow_mut()
            .insert(AGENT_PORT, "git-proxy".into());
        fake.taken
            .borrow_mut()
            .insert(AGENT_PORT + 1, "other".into());
        let plan = run(&fake, true, vec![]);
        let said = format!("{plan:?}");
        assert!(
            said.contains("port 2222 already belongs to git-proxy: the agent sshd takes 2224"),
            "{said}"
        );
        assert!(fake.file(SSHD_CONFIG).is_none(), "a dry run writes nothing");

        run(&fake, false, vec![]);
        assert_eq!(fake.file(SSHD_CONFIG).unwrap(), sshd_config(2224));
        assert!(fake.file(STATE).unwrap().contains("\"agent_port\":2224"));
        // it stays with the port it took, also once the usual one is free again
        fake.taken.borrow_mut().clear();
        fake.clear_log();
        let again = run(&fake, false, vec![]);
        assert_eq!(fake.file(SSHD_CONFIG).unwrap(), sshd_config(2224));
        assert!(!has_changes(&again), "{again:?}");
    }

    #[test]
    fn an_install_that_lost_its_port_moves_and_the_daemon_starts_again() {
        let fake = Fake::new();
        run(&fake, false, vec![]);
        // the port in the configuration belongs to a socket unit, so our unit only crashes and starts again
        fake.active.borrow_mut().remove("stonewave-sshd");
        fake.failed.borrow_mut().insert("stonewave-sshd".into());
        fake.taken
            .borrow_mut()
            .insert(AGENT_PORT, "git-proxy".into());
        fake.clear_log();
        run(&fake, false, vec![]);
        assert_eq!(fake.file(SSHD_CONFIG).unwrap(), sshd_config(2223));
        let commands = fake.commands();
        for must in [
            "systemctl try-restart stonewaved",
            "systemctl reset-failed stonewave-sshd",
            "systemctl enable --now stonewave-sshd",
        ] {
            assert!(commands.iter().any(|c| c == must), "{must}: {commands:?}");
        }
    }

    #[test]
    fn our_own_sshd_on_its_port_is_not_somebody_else() {
        let fake = Fake::new();
        run(&fake, false, vec![]);
        fake.clear_log();
        let again = run(&fake, false, vec![]);
        assert_eq!(fake.file(SSHD_CONFIG).unwrap(), sshd_config(AGENT_PORT));
        assert!(!has_changes(&again), "{again:?}");
    }

    #[test]
    fn the_agent_sshd_stops_trying_after_a_while() {
        let unit = sshd_unit();
        let head = unit.split("[Service]").next().unwrap();
        assert!(head.contains("StartLimitIntervalSec=300\n"), "{unit}");
        assert!(head.contains("StartLimitBurst=10\n"), "{unit}");
    }

    #[test]
    fn a_broken_sshd_config_never_replaces_a_working_one() {
        let fake = Fake::new();
        run(&fake, false, vec![]);
        let before = fake.file(SSHD_CONFIG).unwrap();
        // Someone edited the file by hand, and now the check of the new text fails.
        fake.set_file(SSHD_CONFIG, "Port 22\n", 0o644, "root", "root");
        let mut broken = Fake::new();
        broken.bad_sshd_config = true;
        broken.set_file(SSHD_CONFIG, &before, 0o644, "root", "root");
        let mut c = Ctx::new(&broken, false, Lang::En);
        let r = c.file_checked(SSHD_CONFIG, "new text", 0o644, ("root", "root"), &|p| {
            broken.run(SSHD_BIN, &["-t", "-f", p])
        });
        assert!(r.is_err());
        assert_eq!(
            broken.file(SSHD_CONFIG).unwrap(),
            before,
            "the old file stays"
        );
        assert!(
            broken.file(&format!("{SSHD_CONFIG}.new")).is_none(),
            "no candidate left behind"
        );
    }

    #[test]
    fn missing_pieces_are_reported_not_forced() {
        let mut fake = Fake::new();
        fake.no_sshd = true;
        let err = run_steps(&fake, false, &cfg(vec![]), &checks(Level::Ok), |_| {}).unwrap_err();
        assert!(err.1.contains("Agent SSH"));
        let mut fake = Fake::new();
        fake.no_bin = true;
        let err = run_steps(&fake, false, &cfg(vec![]), &checks(Level::Ok), |_| {}).unwrap_err();
        assert!(err.1.contains("Daemon"));
        assert!(!fake.active.borrow().contains("stonewaved"));
    }

    #[test]
    fn precheck_stops_on_a_failed_check_but_not_on_outbound() {
        assert!(matches!(
            precheck(&checks(Level::Ok), Lang::En),
            Outcome::Kept(_)
        ));
        assert!(matches!(
            precheck(&checks(Level::Fail), Lang::En),
            Outcome::Attention(_)
        ));
    }

    #[test]
    fn health_waits_for_a_restarted_sshd_to_listen() {
        let fake = Fake::new();
        run(&fake, false, vec![]);
        // the units are active, but the port opens only a few looks later
        *fake.listen_after.borrow_mut() = 5;
        *fake.pauses.borrow_mut() = 0;
        let out = health(&fake, &checks(Level::Ok), Lang::En);
        assert!(matches!(out, Outcome::Kept(_)), "{out:?}");
        assert_eq!(
            *fake.pauses.borrow(),
            5,
            "it waited, once per look that said no"
        );
    }

    #[test]
    fn health_gives_up_on_a_port_that_never_opens() {
        let fake = Fake::new();
        run(&fake, false, vec![]);
        *fake.listen_after.borrow_mut() = u32::MAX;
        *fake.pauses.borrow_mut() = 0;
        let out = health(&fake, &checks(Level::Ok), Lang::En);
        let Outcome::Attention(why) = out else {
            panic!("a port that never opens must be reported");
        };
        assert!(why.contains("nothing listens on 127.0.0.1:2222"), "{why}");
        assert_eq!(
            *fake.pauses.borrow(),
            LISTEN_LOOKS - 1,
            "the wait is bounded"
        );
    }

    #[test]
    fn a_new_version_restarts_the_daemon() {
        let fake = Fake::new();
        run(&fake, false, vec![]);
        fake.clear_log();
        let mut c = cfg(vec![]);
        c.version = "0.3.0";
        run_steps(&fake, false, &c, &checks(Level::Ok), |_| {}).unwrap();
        assert!(
            fake.commands()
                .iter()
                .any(|c| c == "systemctl restart stonewaved")
        );
    }

    #[test]
    fn a_new_server_key_restarts_a_daemon_that_is_already_running() {
        let fake = Fake::new();
        run(&fake, false, vec![]);
        assert!(fake.active.borrow().contains("stonewaved"));
        fake.clear_log();
        // same unit, same version: nothing to do
        daemon(&fake, false, "0.2.0", false, Lang::En).unwrap();
        assert!(
            !fake.commands().iter().any(|c| c.contains("restart")),
            "{:?}",
            fake.commands()
        );
        // `connect` replaced the key: the daemon holds the old one in memory
        daemon(&fake, false, "0.2.0", true, Lang::En).unwrap();
        assert!(
            fake.commands()
                .iter()
                .any(|c| c == "systemctl restart stonewaved"),
            "{:?}",
            fake.commands()
        );
        // a dry run only says it
        fake.clear_log();
        let plan = daemon(&fake, true, "0.2.0", true, Lang::En).unwrap();
        assert!(matches!(plan, Outcome::Changed(_)));
        assert!(fake.commands().is_empty());
    }

    #[test]
    fn the_mode_is_set_on_the_opened_file_and_a_link_is_never_followed() {
        let fake = Fake::new();
        run(&fake, false, vec![]);
        fake.set_file(SERVER_KEY, "x", 0o644, "root", "root");
        fake.clear_log();
        daemon(&fake, false, "0.2.0", false, Lang::En).unwrap();
        assert_eq!(fake.stat(SERVER_KEY).unwrap().mode, 0o600);
        assert!(
            fake.commands()
                .iter()
                .any(|c| c == "chmod 0600 /var/lib/stonewave/server.key")
                && !fake.commands().iter().any(|c| c.starts_with("run chmod")),
            "{:?}",
            fake.commands()
        );
    }

    #[test]
    fn revoke_ends_everything_and_keeps_the_log() {
        let fake = Fake::new();
        run(
            &fake,
            false,
            vec![parse_key_line(&ed25519_line(1, "Office PC"), "d").unwrap()],
        );
        *fake.sessions.borrow_mut() = true;
        *fake.procs.borrow_mut() = true;
        let r = revoke(&fake, false, None, Lang::En).unwrap();
        assert!(
            r.iter()
                .all(|s| !matches!(s.outcome, Outcome::Attention(_)))
        );
        assert!(read_trust(&fake.file(TRUST).unwrap()).is_empty());
        assert!(!fake.active.borrow().contains("stonewaved"));
        assert!(!fake.active.borrow().contains("stonewave-sshd"));
        assert_eq!(fake.users.borrow()[AGENT_USER], "/usr/sbin/nologin");
        assert!(fake.expired.borrow().contains(AGENT_USER));
        assert!(!*fake.procs.borrow());
        assert!(
            fake.file(AUDIT).unwrap().contains("revoke-all"),
            "the log keeps the revoke"
        );
        assert!(fake.file(STATE).unwrap().contains("\"revoked\":true"));
        // Only this user's processes are ended, with exactly this user's name.
        let kills: Vec<String> = fake
            .commands()
            .into_iter()
            .filter(|c| c.starts_with("pkill"))
            .collect();
        assert!(
            kills.iter().all(|k| k == "pkill -KILL -u stonewave-agent"),
            "{kills:?}"
        );
    }

    #[test]
    fn revoke_twice_is_fine_and_setup_afterwards_opens_the_user_again() {
        let fake = Fake::new();
        let trust = vec![parse_key_line(&ed25519_line(1, "Office PC"), "d").unwrap()];
        run(&fake, false, trust.clone());
        revoke(&fake, false, None, Lang::En).unwrap();
        let again = revoke(&fake, false, None, Lang::En).unwrap();
        assert!(!has_changes(&again), "second revoke: {again:#?}");
        run(&fake, false, trust);
        assert_eq!(fake.users.borrow()[AGENT_USER], "/bin/sh");
        assert!(!fake.expired.borrow().contains(AGENT_USER));
        assert!(fake.active.borrow().contains("stonewave-sshd"));
    }

    #[test]
    fn revoke_one_device_leaves_the_others() {
        let fake = Fake::new();
        let a = parse_key_line(&ed25519_line(1, "Office PC"), "d").unwrap();
        let b = parse_key_line(&ed25519_line(2, "iPhone"), "d").unwrap();
        run(&fake, false, vec![a.clone(), b.clone()]);
        revoke(&fake, false, Some("office pc"), Lang::En).unwrap();
        let list = read_trust(&fake.file(TRUST).unwrap());
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].key, b.key);
        assert!(
            fake.active.borrow().contains("stonewave-sshd"),
            "services keep running"
        );
        assert!(revoke(&fake, false, Some("nobody"), Lang::En).is_err());
    }

    #[test]
    fn revoke_dry_run_changes_nothing() {
        let fake = Fake::new();
        run(
            &fake,
            false,
            vec![parse_key_line(&ed25519_line(1, "Office PC"), "d").unwrap()],
        );
        fake.clear_log();
        *fake.procs.borrow_mut() = true;
        let plan = revoke(&fake, true, None, Lang::En).unwrap();
        assert!(has_changes(&plan));
        assert!(fake.commands().is_empty(), "{:?}", fake.commands());
        assert_eq!(read_trust(&fake.file(TRUST).unwrap()).len(), 1);
    }

    #[test]
    fn revoke_flags_a_trust_file_that_holds_only_lines_it_does_not_know() {
        let fake = Fake::new();
        run(&fake, false, vec![]);
        let hand = "# by hand
ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAABAQ some-old-ca
";
        fake.files.borrow_mut().insert(
            TRUST.into(),
            (hand.into(), 0o644, "root".into(), "root".into()),
        );
        let r = revoke(&fake, false, None, Lang::En).unwrap();
        let keys = r.iter().find(|s| s.name == "Admin keys").unwrap();
        match &keys.outcome {
            Outcome::Attention(t) => {
                assert!(t.contains("line(s) 2"), "{t}");
                assert!(t.contains("still trusts"), "{t}");
            }
            other => panic!("not flagged: {other:?}"),
        }
        assert_eq!(fake.file(TRUST).unwrap(), hand, "never rewritten");
        // everything else is still revoked
        assert!(!fake.active.borrow().contains("stonewave-sshd"));
        assert_eq!(fake.users.borrow()[AGENT_USER], "/usr/sbin/nologin");
    }

    #[test]
    fn revoke_removes_our_keys_and_keeps_the_lines_it_does_not_know() {
        let fake = Fake::new();
        run(
            &fake,
            false,
            vec![parse_key_line(&ed25519_line(1, "Office PC"), "d").unwrap()],
        );
        let foreign = "ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAABAQ some-old-ca";
        let now = fake.file(TRUST).unwrap();
        fake.files.borrow_mut().insert(
            TRUST.into(),
            (
                format!(
                    "{now}{foreign}
"
                ),
                0o644,
                "root".into(),
                "root".into(),
            ),
        );
        let r = revoke(&fake, false, None, Lang::En).unwrap();
        let after = fake.file(TRUST).unwrap();
        assert!(read_trust(&after).is_empty(), "our key is gone: {after}");
        assert!(after.contains(foreign), "the foreign line stays: {after}");
        assert!(after.contains("# Admin devices"), "comments stay");
        let keys = r.iter().find(|s| s.name == "Admin keys").unwrap();
        assert!(
            matches!(&keys.outcome, Outcome::Attention(t) if t.contains("still trusts")),
            "{keys:?}"
        );
        assert!(needs_a_look(&r));
        // a second run changes nothing more but still says it
        let again = revoke(&fake, false, None, Lang::En).unwrap();
        assert!(needs_a_look(&again));
        assert_eq!(fake.file(TRUST).unwrap(), after);
    }

    #[test]
    fn a_clean_revoke_needs_no_look() {
        let fake = Fake::new();
        run(&fake, false, vec![]);
        assert!(!needs_a_look(
            &revoke(&fake, false, None, Lang::En).unwrap()
        ));
    }

    #[test]
    fn revoke_says_so_when_the_processes_survive_pkill() {
        let mut fake = Fake::new();
        fake.fail_pkill = true;
        run(&fake, false, vec![]);
        *fake.procs.borrow_mut() = true;
        let r = revoke(&fake, false, None, Lang::En).unwrap();
        let s = r.iter().find(|s| s.name == "Agent sessions").unwrap();
        match &s.outcome {
            Outcome::Attention(t) => {
                assert!(t.contains("processes still running (pid 4242)"), "{t}");
                assert!(t.contains("end them by hand"), "{t}");
            }
            other => panic!("pkill failure hidden: {other:?}"),
        }
        // the rest of the kill switch still ran
        assert_eq!(fake.users.borrow()[AGENT_USER], "/usr/sbin/nologin");
    }

    fn index_of(cmds: &[String], what: &str) -> usize {
        cmds.iter()
            .position(|c| c == what)
            .unwrap_or_else(|| panic!("{what} never ran: {cmds:?}"))
    }

    #[test]
    fn revoke_stops_the_user_manager_before_it_kills_and_logs_every_step() {
        let fake = Fake::new();
        run(&fake, false, vec![]);
        fake.active.borrow_mut().insert("user@999.service".into());
        fake.files.borrow_mut().insert(
            format!("/var/lib/systemd/linger/{AGENT_USER}"),
            (String::new(), 0o644, "root".into(), "root".into()),
        );
        *fake.sessions.borrow_mut() = true;
        *fake.procs.borrow_mut() = true;
        let r = revoke(&fake, false, None, Lang::En).unwrap();
        assert!(!needs_a_look(&r), "{r:#?}");
        let cmds = fake.commands();
        let linger = index_of(&cmds, "loginctl disable-linger stonewave-agent");
        let manager = index_of(&cmds, "systemctl stop user@999.service");
        let sessions = index_of(&cmds, "loginctl terminate-user stonewave-agent");
        assert!(linger < manager && manager < sessions, "{cmds:?}");
        // the way in (the services) was shut before any of it
        let services = index_of(&cmds, "systemctl disable --now stonewave-sshd");
        assert!(services < linger, "{cmds:?}");
        assert!(!fake.active.borrow().contains("user@999.service"));
        let log = fake.file(AUDIT).unwrap();
        for line in [
            "revoke: turn off lingering for stonewave-agent",
            "revoke: stop the user manager user@999.service",
            "revoke: end the login sessions of stonewave-agent",
            "revoke: agent sessions ended, nothing left",
        ] {
            assert!(log.contains(line), "audit log lacks {line}: {log}");
        }
    }

    #[test]
    fn revoke_kills_only_after_the_user_manager_is_stopped() {
        let fake = Fake::new();
        run(&fake, false, vec![]);
        fake.active.borrow_mut().insert("user@999.service".into());
        *fake.procs.borrow_mut() = true;
        let r = revoke(&fake, false, None, Lang::En).unwrap();
        assert!(!needs_a_look(&r), "{r:#?}");
        let cmds = fake.commands();
        let manager = index_of(&cmds, "systemctl stop user@999.service");
        let kill = index_of(&cmds, "pkill -KILL -u stonewave-agent");
        assert!(manager < kill, "{cmds:?}");
        assert!(
            fake.file(AUDIT)
                .unwrap()
                .contains("revoke: pkill -KILL -u stonewave-agent")
        );
    }

    #[test]
    fn revoke_waits_for_slow_processes_before_it_reports() {
        let fake = Fake::new();
        run(&fake, false, vec![]);
        *fake.procs.borrow_mut() = true;
        *fake.dying.borrow_mut() = 5;
        let r = revoke(&fake, false, None, Lang::En).unwrap();
        assert!(!needs_a_look(&r), "{r:#?}");
        assert!(!*fake.procs.borrow());
    }

    #[test]
    fn revoke_gives_up_after_the_wait_and_names_what_is_left() {
        let fake = Fake::new();
        run(&fake, false, vec![]);
        fake.active.borrow_mut().insert("user@999.service".into());
        *fake.procs.borrow_mut() = true;
        *fake.dying.borrow_mut() = 1000;
        let r = revoke(&fake, false, None, Lang::En).unwrap();
        let s = r.iter().find(|s| s.name == "Agent sessions").unwrap();
        match &s.outcome {
            Outcome::Attention(t) => {
                assert!(t.contains("processes still running (pid 4242)"), "{t}");
                assert!(!t.contains("user manager"), "the manager was stopped: {t}");
            }
            other => panic!("leftovers hidden: {other:?}"),
        }
        assert!(
            fake.file(AUDIT)
                .unwrap()
                .contains("revoke: left after all steps"),
            "the log says what was left"
        );
    }

    #[test]
    fn revoke_reports_a_user_manager_that_cannot_be_stopped() {
        let mut fake = Fake::new();
        fake.fail_stop_manager = true;
        run(&fake, false, vec![]);
        fake.active.borrow_mut().insert("user@999.service".into());
        let r = revoke(&fake, false, None, Lang::En).unwrap();
        let s = r.iter().find(|s| s.name == "Agent sessions").unwrap();
        match &s.outcome {
            Outcome::Attention(t) => {
                assert!(
                    t.contains("the user manager user@999.service is still running"),
                    "{t}"
                );
                assert!(t.contains("failed"), "{t}");
            }
            other => panic!("a running user manager was hidden: {other:?}"),
        }
        // the rest of the kill switch still ran
        assert_eq!(fake.users.borrow()[AGENT_USER], "/usr/sbin/nologin");
    }

    fn sessions_attention(r: &[StepReport]) -> String {
        let s = r.iter().find(|s| s.name == "Agent sessions").unwrap();
        match &s.outcome {
            Outcome::Attention(t) => t.clone(),
            other => panic!("a state it could not see was reported as fine: {other:?}"),
        }
    }

    #[test]
    fn revoke_never_reads_a_failing_pgrep_as_no_processes() {
        let mut fake = Fake::new();
        fake.fail_pgrep = true;
        run(&fake, false, vec![]);
        let r = revoke(&fake, false, None, Lang::En).unwrap();
        assert!(needs_a_look(&r), "{r:#?}");
        let t = sessions_attention(&r);
        assert!(
            t.contains("could not check for processes (pgrep: cannot read /proc)"),
            "{t}"
        );
        // it could not see, so it killed anyway
        assert!(
            fake.commands()
                .contains(&"pkill -KILL -u stonewave-agent".to_owned())
        );
        let log = fake.file(AUDIT).unwrap();
        assert!(!log.contains("nothing left"), "{log}");
    }

    #[test]
    fn revoke_never_reads_a_failing_loginctl_as_no_session() {
        let mut fake = Fake::new();
        fake.fail_list_sessions = true;
        run(&fake, false, vec![]);
        let r = revoke(&fake, false, None, Lang::En).unwrap();
        let t = sessions_attention(&r);
        assert!(
            t.contains("could not check for login sessions (Failed to connect to bus)"),
            "{t}"
        );
        // it could not see, so it ended the sessions anyway
        assert!(
            fake.commands()
                .contains(&"loginctl terminate-user stonewave-agent".to_owned())
        );
    }

    #[test]
    fn revoke_says_so_when_it_cannot_find_the_user_manager() {
        let mut fake = Fake::new();
        run(&fake, false, vec![]);
        fake.fail_getent = true;
        let r = revoke(&fake, false, None, Lang::En).unwrap();
        let t = sessions_attention(&r);
        assert!(t.contains("its user manager was not checked"), "{t}");
    }

    #[test]
    fn a_dry_revoke_runs_none_of_the_session_steps() {
        let fake = Fake::new();
        run(&fake, false, vec![]);
        fake.active.borrow_mut().insert("user@999.service".into());
        *fake.sessions.borrow_mut() = true;
        *fake.procs.borrow_mut() = true;
        let r = revoke(&fake, true, None, Lang::En).unwrap();
        let s = r.iter().find(|s| s.name == "Agent sessions").unwrap();
        assert!(matches!(s.outcome, Outcome::Changed(_)), "{s:?}");
        assert!(*fake.procs.borrow() && fake.active.borrow().contains("user@999.service"));
    }

    #[test]
    fn revoke_says_so_when_the_log_cannot_be_written() {
        let fake = Fake::new();
        run(&fake, false, vec![]);
        *fake.fail_write.borrow_mut() = Some(AUDIT.into());
        let r = revoke(&fake, false, None, Lang::En).unwrap();
        let s = r.iter().find(|s| s.name == "Audit log").unwrap();
        match &s.outcome {
            Outcome::Attention(t) => assert!(t.contains("no line about it"), "{t}"),
            other => panic!("log failure hidden: {other:?}"),
        }
    }

    #[test]
    fn generated_files_keep_the_promises_of_the_concept() {
        let c = sshd_config(AGENT_PORT);
        for must in [
            "ListenAddress 127.0.0.1",
            "AuthenticationMethods publickey",
            "PasswordAuthentication no",
            "ExposeAuthInfo yes",
            "AllowTcpForwarding no",
            "DisableForwarding yes",
            "AuthorizedKeysFile none",
            "PermitUserRC no",
            "PermitTTY no",
            "ForceCommand /usr/local/bin/stonewave agent-shell",
            "AllowUsers stonewave-agent",
            "RevokedKeys",
            "LogLevel VERBOSE",
        ] {
            assert!(c.contains(must), "sshd_config lacks {must}");
        }
        assert!(
            c.lines().all(|l| !l.starts_with(' ')),
            "a broken line continuation indents a directive"
        );
        let u = daemon_unit();
        for must in [
            "NoNewPrivileges=yes",
            "CapabilityBoundingSet=\n",
            "ProtectSystem=strict",
            "RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX",
            "User=stonewave\n",
            "RestartPreventExitStatus=78\n",
        ] {
            assert!(u.contains(must), "daemon unit lacks {must}");
        }
        assert!(
            !principals().contains("sw.shell") && !principals().contains("restart"),
            "reading rights only"
        );
        assert!(
            sshd_unit().contains("install -d -m 0755 /run/sshd"),
            "never removes the server's own /run/sshd"
        );
    }

    fn set_up(fake: &Fake) {
        run(
            fake,
            false,
            vec![parse_key_line(&ed25519_line(1, "Office PC"), "d").unwrap()],
        );
    }

    #[test]
    fn own_logs_without_a_yes_changes_nothing() {
        let fake = Fake::new();
        set_up(&fake);
        fake.clear_log();
        let r = own_logs(&fake, false, false, Lang::En).unwrap();
        assert!(
            matches!(r.outcome, Outcome::Kept(ref t) if t.starts_with("off")),
            "{r:?}"
        );
        assert!(fake.commands().is_empty(), "{:?}", fake.commands());
        assert!(!own_logs_enabled(&fake));
        assert!(fake.file(DAEMON_LOG).is_none() && fake.file(SSHD_DROPIN).is_none());
        // the normal steps never touch it either, not even the run of a whole setup
        assert!(fake.file(LOGROTATE_OWN).is_none());
        // the preview of a "yes" is a plan and changes nothing
        let plan = own_logs(&fake, true, true, Lang::En).unwrap();
        assert!(
            matches!(plan.outcome, Outcome::Changed(ref c) if c.len() >= 6),
            "{plan:?}"
        );
        assert!(fake.commands().is_empty(), "{:?}", fake.commands());
        assert!(!own_logs_enabled(&fake));
    }

    #[test]
    fn own_logs_with_a_yes_writes_the_files_readable_for_the_agent_group_only() {
        let fake = Fake::new();
        set_up(&fake);
        let r = own_logs(&fake, false, true, Lang::En).unwrap();
        assert!(matches!(r.outcome, Outcome::Changed(_)), "{r:?}");
        for log in [DAEMON_LOG, SSHD_LOG] {
            let st = fake.stat(log).unwrap();
            assert_eq!(
                (st.mode, st.user.as_str(), st.group.as_str()),
                (0o640, "root", AGENT_USER),
                "{log}"
            );
        }
        let old = fake.stat(LOG_OLD_DIR).unwrap();
        assert_eq!((old.mode, old.user.as_str()), (0o700, "root"));
        assert!(
            fake.file(DAEMON_DROPIN)
                .unwrap()
                .contains("StandardOutput=append:/var/log/stonewave/stonewaved.log")
        );
        assert!(
            fake.file(DAEMON_DROPIN)
                .unwrap()
                .contains("StandardError=append:/var/log/stonewave/stonewaved.log")
        );
        assert!(
            fake.file(SSHD_DROPIN)
                .unwrap()
                .contains("-E /var/log/stonewave/stonewave-sshd.log")
        );
        assert_eq!(fake.file(LOGROTATE_OWN).unwrap(), logrotate_own());
        let cmds = fake.commands().join("\n");
        assert!(cmds.contains("systemctl daemon-reload"));
        assert!(
            cmds.contains("systemctl restart stonewaved")
                && cmds.contains("systemctl restart stonewave-sshd")
        );
        assert!(own_logs_enabled(&fake));
        // a second run, with no answer at all, keeps it and changes nothing
        fake.clear_log();
        let again = own_logs(&fake, false, false, Lang::En).unwrap();
        assert!(matches!(again.outcome, Outcome::Kept(_)), "{again:?}");
        assert!(fake.commands().is_empty(), "{:?}", fake.commands());
        // an existing log keeps its content, only the rights are fixed
        fake.set_file(DAEMON_LOG, "a line\n", 0o644, "root", "root");
        own_logs(&fake, false, false, Lang::En).unwrap();
        assert_eq!(fake.file(DAEMON_LOG).unwrap(), "a line\n");
        assert_eq!(fake.stat(DAEMON_LOG).unwrap().mode, 0o640);
        assert_eq!(fake.stat(DAEMON_LOG).unwrap().group, AGENT_USER);
    }

    #[test]
    fn revoke_takes_the_read_right_back_and_keeps_the_files() {
        let fake = Fake::new();
        set_up(&fake);
        own_logs(&fake, false, true, Lang::En).unwrap();
        fake.set_file(DAEMON_LOG, "daemon line\n", 0o640, "root", AGENT_USER);
        let r = revoke(&fake, false, None, Lang::En).unwrap();
        assert!(
            r.iter()
                .all(|s| !matches!(s.outcome, Outcome::Attention(_))),
            "{r:?}"
        );
        assert!(
            r.iter()
                .any(|s| s.name == "Own logs" && matches!(s.outcome, Outcome::Changed(_)))
        );
        for log in [DAEMON_LOG, SSHD_LOG] {
            let st = fake.stat(log).unwrap();
            assert_eq!(
                (st.mode, st.user.as_str(), st.group.as_str()),
                (0o600, "root", "root"),
                "{log}"
            );
        }
        assert_eq!(fake.file(DAEMON_LOG).unwrap(), "daemon line\n");
        assert!(!own_logs_enabled(&fake));
        assert!(fake.file(LOGROTATE_OWN).is_none());
        // a revoke dry run changes nothing, a second revoke has nothing left to do for this step
        let again = revoke(&fake, false, None, Lang::En).unwrap();
        assert!(
            again
                .iter()
                .any(|s| s.name == "Own logs" && matches!(s.outcome, Outcome::Kept(_)))
        );
        // a new setup does not open the logs again without a yes
        set_up(&fake);
        assert!(!own_logs_enabled(&fake));
        assert_eq!(fake.stat(DAEMON_LOG).unwrap().mode, 0o600);
    }

    #[test]
    fn the_own_logs_files_name_no_journal_group_and_no_other_service() {
        for text in [daemon_logs_dropin(), sshd_logs_dropin(), logrotate_own()] {
            for never in ["systemd-journal", "adm", "sudo", "journalctl"] {
                assert!(
                    !text
                        .split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
                        .any(|w| w == never),
                    "{never} in {text}"
                );
            }
        }
        let r = logrotate_own();
        for must in [
            "copytruncate",
            "rotate 7",
            "maxsize 5M",
            "olddir /var/log/stonewave/old",
            "stonewaved.log",
            "stonewave-sshd.log",
        ] {
            assert!(r.contains(must), "{must}");
        }
        assert!(
            !r.contains("audit.jsonl"),
            "the audit log has its own rotation"
        );
        assert!(
            sshd_logs_dropin().contains("ExecStart=\n"),
            "the old ExecStart is cleared first"
        );
        assert!(!sshd_logs_dropin().contains(" -e "));
    }

    // ---- the two languages

    fn trust_one() -> Vec<TrustKey> {
        vec![parse_key_line(&ed25519_line(1, "Office PC"), "d").unwrap()]
    }

    fn run_in(fake: &Fake, dry: bool, trust: Vec<TrustKey>, lang: Lang) -> Vec<StepReport> {
        let cfg = Config { lang, ..cfg(trust) };
        run_steps(fake, dry, &cfg, &checks(Level::Ok), |_| {}).expect("setup runs")
    }

    /// The screen of the reports, as `stonewave setup` and `stonewave revoke` print them (no colours).
    fn screen(reports: &[StepReport], dry: bool, lang: Lang) -> String {
        let mut out = String::new();
        for r in reports {
            for l in crate::setup_flow::row(crate::style::ColorMode::None, r, dry, lang) {
                out.push_str(&l);
                out.push('\n');
            }
        }
        out
    }

    /// Whole English words that must not stand in a German screen, and German words that must not stand in an English one.
    const ENGLISH: [&str; 28] = [
        "create",
        "update",
        "enable",
        "start",
        "stop",
        "remove",
        "restart",
        "reload",
        "lock",
        "would",
        "changed",
        "trusted",
        "installed",
        "running",
        "already",
        "the",
        "is",
        "not",
        "no",
        "and",
        "to",
        "of",
        "for",
        "with",
        "kept",
        "stays",
        "run",
        "left",
    ];
    const GERMAN: [&str; 22] = [
        "anlegen",
        "ist",
        "nicht",
        "und",
        "von",
        "oder",
        "der",
        "die",
        "das",
        "wurde",
        "würde",
        "geändert",
        "Benutzer",
        "Dienst",
        "eingerichtet",
        "entfernen",
        "starten",
        "sperren",
        "kein",
        "keine",
        "schon",
        "Protokoll",
    ];

    fn words(text: &str) -> Vec<String> {
        // paths and names of units are not prose
        text.split_whitespace()
            .filter(|t| {
                !t.contains('/') && !t.contains('@') && !t.starts_with('-') && !t.starts_with('`')
            })
            .flat_map(|t| t.split(|c: char| !c.is_alphabetic()))
            .filter(|w| !w.is_empty())
            .map(str::to_owned)
            .collect()
    }

    fn assert_pure(de: &str, en: &str, what: &str) {
        let de_words = words(de);
        for w in ENGLISH {
            assert!(
                !de_words.iter().any(|x| x.eq_ignore_ascii_case(w)),
                "{what}: English `{w}` in the German screen\n{de}"
            );
        }
        let en_words = words(en);
        for w in GERMAN {
            assert!(
                !en_words.iter().any(|x| x == w),
                "{what}: German `{w}` in the English screen\n{en}"
            );
        }
    }

    #[test]
    fn setup_and_revoke_speak_one_language_in_every_state() {
        let mut samples: Vec<(String, String, String)> = Vec::new();
        let mut add = |what: &str, reports: (Vec<StepReport>, Vec<StepReport>), dry: bool| {
            let de = screen(&reports.0, dry, Lang::De);
            let en = screen(&reports.1, dry, Lang::En);
            assert_ne!(de, en, "{what}");
            assert_eq!(de.lines().count(), en.lines().count(), "{what}");
            assert_pure(&de, &en, what);
            samples.push((what.to_owned(), de, en));
        };
        // the first plan, the first run, the second run
        add(
            "setup, dry run on a new server",
            (
                run_in(&Fake::new(), true, trust_one(), Lang::De),
                run_in(&Fake::new(), true, trust_one(), Lang::En),
            ),
            true,
        );
        let (a, b) = (Fake::new(), Fake::new());
        add(
            "setup, first run",
            (
                run_in(&a, false, trust_one(), Lang::De),
                run_in(&b, false, trust_one(), Lang::En),
            ),
            false,
        );
        add(
            "setup, second run changes nothing",
            (
                run_in(&a, false, trust_one(), Lang::De),
                run_in(&b, false, trust_one(), Lang::En),
            ),
            false,
        );
        // no trusted device yet
        add(
            "setup without a trusted device",
            (
                run_in(&Fake::new(), true, vec![], Lang::De),
                run_in(&Fake::new(), true, vec![], Lang::En),
            ),
            true,
        );
        // the optional step: off, planned, in place
        let (a, b) = (Fake::new(), Fake::new());
        set_up(&a);
        set_up(&b);
        add(
            "own logs: off",
            (
                vec![own_logs(&a, false, false, Lang::De).unwrap()],
                vec![own_logs(&b, false, false, Lang::En).unwrap()],
            ),
            false,
        );
        add(
            "own logs: plan",
            (
                vec![own_logs(&a, true, true, Lang::De).unwrap()],
                vec![own_logs(&b, true, true, Lang::En).unwrap()],
            ),
            true,
        );
        add(
            "own logs: on",
            (
                vec![own_logs(&a, false, true, Lang::De).unwrap()],
                vec![own_logs(&b, false, true, Lang::En).unwrap()],
            ),
            false,
        );
        // revoke: the plan, the work, again, one device
        add(
            "revoke, dry run",
            (
                revoke(&a, true, None, Lang::De).unwrap(),
                revoke(&b, true, None, Lang::En).unwrap(),
            ),
            true,
        );
        *a.sessions.borrow_mut() = true;
        *a.procs.borrow_mut() = true;
        *b.sessions.borrow_mut() = true;
        *b.procs.borrow_mut() = true;
        add(
            "revoke, with an open session",
            (
                revoke(&a, false, None, Lang::De).unwrap(),
                revoke(&b, false, None, Lang::En).unwrap(),
            ),
            false,
        );
        add(
            "revoke again",
            (
                revoke(&a, false, None, Lang::De).unwrap(),
                revoke(&b, false, None, Lang::En).unwrap(),
            ),
            false,
        );
        let (a, b) = (Fake::new(), Fake::new());
        set_up(&a);
        set_up(&b);
        add(
            "revoke one device",
            (
                revoke(&a, false, Some("office pc"), Lang::De).unwrap(),
                revoke(&b, false, Some("office pc"), Lang::En).unwrap(),
            ),
            false,
        );
        for (what, de, en) in samples {
            if matches!(
                what.as_str(),
                "setup, dry run on a new server" | "own logs: plan" | "revoke, dry run"
            ) {
                println!("--- {what}, de\n{de}--- {what}, en\n{en}");
            }
        }
    }

    #[test]
    fn what_goes_wrong_is_said_in_one_language_too() {
        // a server that setup cannot work on
        let bad = checks(Level::Fail);
        for (lang, word) in [(Lang::De, "System"), (Lang::En, "System")] {
            match precheck(&bad, lang) {
                Outcome::Attention(t) => assert!(t.contains(word), "{t}"),
                other => panic!("{other:?}"),
            }
        }
        // a trust file with a line we cannot read, setup and revoke
        let fake = Fake::new();
        set_up(&fake);
        fake.set_file(TRUST, "ssh-rsa AAAA hand-made\n", 0o644, "root", "root");
        for lang in [Lang::De, Lang::En] {
            let plan = run_steps(
                &fake,
                true,
                &Config {
                    lang,
                    ..cfg(vec![])
                },
                &checks(Level::Ok),
                |_| {},
            )
            .unwrap();
            let text = screen(&plan, true, lang);
            assert!(text.contains(TRUST) && text.contains('1'), "{text}");
            let r = revoke(&fake, true, None, lang).unwrap();
            let t = screen(&r, true, lang);
            assert!(t.contains("1"), "{t}");
            assert!(revoke(&fake, true, Some("x"), lang).is_err());
        }
        let de = revoke(&fake, true, Some("x"), Lang::De).unwrap_err();
        let en = revoke(&fake, true, Some("x"), Lang::En).unwrap_err();
        assert_pure(&de, &en, "foreign trust line");
        // wrong keys say why in German
        let good = ed25519_line(1, "x");
        let key = good.split(' ').nth(1).unwrap();
        let de = parse_trust_file(&format!("ssh-rsa {key} x\n"), Lang::De).unwrap_err();
        let en = parse_trust_file(&format!("ssh-rsa {key} x\n"), Lang::En).unwrap_err();
        assert!(
            de.starts_with("Zeile 1: Schlüsseltyp ssh-rsa ist nicht erlaubt"),
            "{de}"
        );
        assert!(
            en.starts_with("line 1: key type ssh-rsa is not allowed"),
            "{en}"
        );
        // the audit log and the files stay English whatever the screen says
        let (a, b) = (Fake::new(), Fake::new());
        run_in(&a, false, trust_one(), Lang::De);
        run_in(&b, false, trust_one(), Lang::En);
        *a.procs.borrow_mut() = true;
        *b.procs.borrow_mut() = true;
        revoke(&a, false, None, Lang::De).unwrap();
        revoke(&b, false, None, Lang::En).unwrap();
        assert_eq!(
            a.file(AUDIT),
            b.file(AUDIT),
            "the audit log does not depend on the language"
        );
        assert_eq!(a.file(TRUST), b.file(TRUST));
        assert_eq!(a.file(SSHD_CONFIG), b.file(SSHD_CONFIG));
    }
}
