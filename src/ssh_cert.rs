//! OpenSSH user certificates, read (never made here) and judged.
//!
//! Two places need the same facts about a certificate: `stonewave admin sign` (it checks what `ssh-keygen` wrote) and the forced command of
//! the agent sshd (`agent-shell`, it checks the certificate that logged in). The rules live here once:
//!
//! * which principals a certificate for this server may carry ([`principal_allowed`]): the reads, and the rights per service. Never
//!   `sw.elevate`, never `sw.shell`, nothing else;
//! * how long it may be valid at most ([`MAX_VALID_SECS`], one hour: a hard cap, not an option);
//! * how a signing key is named ([`fingerprint`]: `SHA256:` and the base64 of the SHA-256 of the public key blob, like `ssh-keygen -l`).
//!
//! Only `ssh-ed25519` and `ecdsa-sha2-nistp256` certificates are read: they are what the agent keys and the admin keys are.

use sha2::{Digest, Sha256};

use crate::b64;

/// A certificate for this server is valid for one hour at most. Checked when it is signed and again when it is used.
pub const MAX_VALID_SECS: u64 = 3600;
/// What `admin sign` uses without `--valid`.
pub const DEFAULT_VALID_SECS: u64 = 900;
/// The most principals one certificate may carry.
pub const MAX_PRINCIPALS: usize = 16;

/// A user certificate, as far as stonewave needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cert {
    pub kind: String,
    pub serial: u64,
    /// 1 is a user certificate, 2 a host certificate.
    pub cert_type: u32,
    pub key_id: String,
    pub principals: Vec<String>,
    pub valid_after: u64,
    pub valid_before: u64,
    /// The public key blob of the key that signed it.
    pub signer: Vec<u8>,
    /// The names of the critical options (`force-command`, `source-address`, ...). Their values are not kept: sshd enforces them.
    pub critical_options: Vec<String>,
    /// The names of the extensions (`permit-pty`, `example-ext@example.com`, ...). They never decide anything here.
    pub extensions: Vec<String>,
}

/// The critical options OpenSSH itself knows. sshd refuses a certificate with any other critical option at login (a critical option is one the
/// server must honour or refuse); the agent shell does the same, so a certificate that sshd would not have let in is not served either.
pub const KNOWN_CRITICAL_OPTIONS: [&str; 3] =
    ["force-command", "source-address", "verify-required"];

impl Cert {
    /// `SHA256:...` of the signing key.
    pub fn signer_fingerprint(&self) -> String {
        fingerprint(&self.signer)
    }

    /// The first critical option that OpenSSH does not know (so nobody can honour it), if there is one.
    pub fn unknown_critical_option(&self) -> Option<&str> {
        self.critical_options
            .iter()
            .map(String::as_str)
            .find(|n| !KNOWN_CRITICAL_OPTIONS.contains(n))
    }

    /// The length of the validity window in seconds.
    pub fn window(&self) -> u64 {
        self.valid_before.saturating_sub(self.valid_after)
    }
}

/// `SHA256:` and the base64 (no padding) of the SHA-256 of the public key blob: the fingerprint `ssh-keygen -l` shows.
pub fn fingerprint(blob: &[u8]) -> String {
    let digest = Sha256::digest(blob);
    format!("SHA256:{}", b64::encode(&digest).trim_end_matches('='))
}

/// The fingerprint of a public key line (`ssh-ed25519 AAAA... comment`). None when the key part is not base64.
pub fn fingerprint_of_key(base64_key: &str) -> Option<String> {
    b64::decode(base64_key).map(|b| fingerprint(&b))
}

/// Whether the text has the shape of a fingerprint: `SHA256:` and 43 base64 characters.
pub fn is_fingerprint(s: &str) -> bool {
    s.strip_prefix("SHA256:").is_some_and(|b| {
        b.len() == 43
            && b.bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'+' || c == b'/')
    })
}

fn string(b: &[u8], at: &mut usize) -> Option<Vec<u8>> {
    let len = u32::from_be_bytes(b.get(*at..at.checked_add(4)?)?.try_into().ok()?) as usize;
    *at += 4;
    let end = at.checked_add(len)?;
    let s = b.get(*at..end)?.to_vec();
    *at = end;
    Some(s)
}

fn number64(b: &[u8], at: &mut usize) -> Option<u64> {
    let v = u64::from_be_bytes(b.get(*at..at.checked_add(8)?)?.try_into().ok()?);
    *at += 8;
    Some(v)
}

fn number32(b: &[u8], at: &mut usize) -> Option<u32> {
    let v = u32::from_be_bytes(b.get(*at..at.checked_add(4)?)?.try_into().ok()?);
    *at += 4;
    Some(v)
}

/// Reads a whole certificate blob. None when anything is off (another key type, a short blob, bytes left over).
pub fn parse_blob(blob: &[u8]) -> Option<Cert> {
    let mut at = 0;
    let kind = String::from_utf8(string(blob, &mut at)?).ok()?;
    string(blob, &mut at)?; // nonce
    match kind.as_str() {
        "ssh-ed25519-cert-v01@openssh.com" => {
            string(blob, &mut at)?; // public key
        }
        "ecdsa-sha2-nistp256-cert-v01@openssh.com" => {
            string(blob, &mut at)?; // curve
            string(blob, &mut at)?; // point
        }
        _ => return None,
    }
    let serial = number64(blob, &mut at)?;
    let cert_type = number32(blob, &mut at)?;
    let key_id = String::from_utf8(string(blob, &mut at)?).ok()?;
    let list = string(blob, &mut at)?;
    let mut inner = 0;
    let mut principals = Vec::new();
    while inner < list.len() {
        principals.push(String::from_utf8(string(&list, &mut inner)?).ok()?);
    }
    let valid_after = number64(blob, &mut at)?;
    let valid_before = number64(blob, &mut at)?;
    let critical_options = names(&string(blob, &mut at)?)?;
    let extensions = names(&string(blob, &mut at)?)?;
    string(blob, &mut at)?; // reserved
    let signer = string(blob, &mut at)?;
    string(blob, &mut at)?; // signature
    if at != blob.len() {
        return None;
    }
    Some(Cert {
        kind,
        serial,
        cert_type,
        key_id,
        principals,
        valid_after,
        valid_before,
        signer,
        critical_options,
        extensions,
    })
}

/// The names in a list of `(name, data)` string pairs (the critical options and the extensions of a certificate).
fn names(list: &[u8]) -> Option<Vec<String>> {
    let (mut at, mut out) = (0, Vec::new());
    while at < list.len() {
        out.push(String::from_utf8(string(list, &mut at)?).ok()?);
        string(list, &mut at)?; // its data
    }
    Some(out)
}

/// The certificate of a line `<type> <base64> [comment]` (the content of a `*-cert.pub` file).
pub fn parse_cert_line(line: &str) -> Option<Cert> {
    let mut words = line.split_whitespace();
    let kind = words.next()?;
    let cert = parse_blob(&b64::decode(words.next()?)?)?;
    (cert.kind == kind).then_some(cert)
}

/// The certificate in `SSH_USER_AUTH` (`ExposeAuthInfo`): the first `publickey <type> <base64 certificate>` line.
pub fn parse_auth(auth: &str) -> Option<Cert> {
    let line = auth.lines().find(|l| l.starts_with("publickey "))?;
    parse_cert_line(line.strip_prefix("publickey ")?)
}

// ---------------------------------------------------------------- what may be signed

/// Why a principal may not be in a certificate for this server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrincipalRefusal {
    /// `sw.elevate` and `sw.shell`: never signed here, whatever the ceiling of the server says.
    Never,
    /// Not one of the principals this build knows.
    Unknown,
}

/// The rights the interim signer may give, and the same rights the server accepts: `sw.health`, `sw.logs`, `sw.read`, and per service
/// `sw.restart@<id>`, `sw.deploy@<id>`, `sw.rollback@<id>` (the `<id>` has the shape the catalogue of server operations takes).
/// Everything else is refused, with a separate answer for the two that never exist here.
pub fn principal_allowed(p: &str) -> Result<(), PrincipalRefusal> {
    if matches!(p, "sw.health" | "sw.logs" | "sw.read") {
        return Ok(());
    }
    for per_service in ["sw.restart@", "sw.deploy@", "sw.rollback@"] {
        if let Some(id) = p.strip_prefix(per_service) {
            return if crate::operations::valid_id(id) {
                Ok(())
            } else {
                Err(PrincipalRefusal::Unknown)
            };
        }
    }
    let name = p.split('@').next().unwrap_or(p);
    if matches!(name, "sw.elevate" | "sw.shell") {
        return Err(PrincipalRefusal::Never);
    }
    Err(PrincipalRefusal::Unknown)
}

// ---------------------------------------------------------------- time

/// Days since 1970-01-01 to (year, month, day), proleptic Gregorian.
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn parts(epoch: u64) -> (i64, u32, u32, u64, u64, u64) {
    let days = (epoch / 86_400) as i64;
    let rest = epoch % 86_400;
    let (y, m, d) = civil(days);
    (y, m, d, rest / 3600, rest % 3600 / 60, rest % 60)
}

/// `YYYYMMDDHHMMSS`, UTC: what `ssh-keygen -V` takes, with a `Z` behind it.
pub fn keygen_time(epoch: u64) -> String {
    let (y, mo, d, h, mi, s) = parts(epoch);
    format!("{y:04}{mo:02}{d:02}{h:02}{mi:02}{s:02}")
}

/// `YYYY-MM-DDTHH:MM:SSZ`, UTC.
pub fn iso(epoch: u64) -> String {
    let (y, mo, d, h, mi, s) = parts(epoch);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}Z")
}

// ---------------------------------------------------------------- test certificates

/// Made-up certificates for the tests (here and in `agent_shell`, `admin`): the shape is the real one, the keys and signature are not.
#[cfg(test)]
pub mod fake {
    use super::*;

    pub const KIND: &str = "ssh-ed25519-cert-v01@openssh.com";

    fn put(out: &mut Vec<u8>, s: &[u8]) {
        out.extend((s.len() as u32).to_be_bytes());
        out.extend(s);
    }

    /// What a test certificate says.
    #[derive(Clone)]
    pub struct Spec {
        pub serial: u64,
        pub cert_type: u32,
        pub key_id: String,
        pub principals: Vec<String>,
        pub valid_after: u64,
        pub valid_before: u64,
        /// Which made-up signing key (see [`signer`]).
        pub signer: u8,
        /// A real signing key blob instead (a test that has the public key of a key it made).
        pub signer_blob: Option<Vec<u8>>,
        /// Critical options `(name, value)`; a value that is not empty is encoded as a string, as OpenSSH does.
        pub critical: Vec<(String, String)>,
        /// Extensions `(name, value)`, encoded the same way.
        pub extensions: Vec<(String, String)>,
    }

    impl Spec {
        pub fn new(now: u64, principals: &[&str]) -> Spec {
            Spec {
                serial: 7,
                cert_type: 1,
                key_id: "made-up id".into(),
                principals: principals.iter().map(|s| (*s).to_owned()).collect(),
                valid_after: now - 60,
                valid_before: now + 840,
                signer: 1,
                signer_blob: None,
                critical: Vec::new(),
                extensions: Vec::new(),
            }
        }
    }

    /// The public key blob of the made-up signing key number `n`.
    pub fn signer(n: u8) -> Vec<u8> {
        let mut b = Vec::new();
        put(&mut b, b"ssh-ed25519");
        put(&mut b, &[n; 32]);
        b
    }

    /// The `SHA256:` fingerprint of the made-up signing key number `n`.
    pub fn signer_fingerprint(n: u8) -> String {
        fingerprint(&signer(n))
    }

    pub fn blob(s: &Spec) -> Vec<u8> {
        let mut b = Vec::new();
        put(&mut b, KIND.as_bytes());
        put(&mut b, &[7u8; 32]);
        put(&mut b, &[9u8; 32]);
        b.extend(s.serial.to_be_bytes());
        b.extend(s.cert_type.to_be_bytes());
        put(&mut b, s.key_id.as_bytes());
        let mut list = Vec::new();
        for p in &s.principals {
            put(&mut list, p.as_bytes());
        }
        put(&mut b, &list);
        b.extend(s.valid_after.to_be_bytes());
        b.extend(s.valid_before.to_be_bytes());
        put(&mut b, &pairs(&s.critical));
        put(&mut b, &pairs(&s.extensions));
        put(&mut b, b"");
        put(
            &mut b,
            &s.signer_blob.clone().unwrap_or_else(|| signer(s.signer)),
        );
        put(&mut b, &[1u8; 16]);
        b
    }

    fn pairs(list: &[(String, String)]) -> Vec<u8> {
        let mut out = Vec::new();
        for (name, value) in list {
            put(&mut out, name.as_bytes());
            if value.is_empty() {
                put(&mut out, b"");
            } else {
                let mut inner = Vec::new();
                put(&mut inner, value.as_bytes());
                put(&mut out, &inner);
            }
        }
        out
    }

    /// `SSH_USER_AUTH` of that certificate.
    pub fn auth(s: &Spec) -> String {
        format!("publickey {KIND} {}\n", b64::encode(&blob(s)))
    }

    /// The content of a `*-cert.pub` file of that certificate.
    pub fn cert_line(s: &Spec) -> String {
        format!("{KIND} {} made-up\n", b64::encode(&blob(s)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000;

    #[test]
    fn a_made_up_certificate_reads_back() {
        let spec = fake::Spec::new(NOW, &["sw.read", "sw.logs"]);
        let c = parse_auth(&fake::auth(&spec)).expect("reads");
        assert_eq!(c.serial, 7);
        assert_eq!(c.cert_type, 1);
        assert_eq!(c.key_id, "made-up id");
        assert_eq!(c.principals, ["sw.read", "sw.logs"]);
        assert_eq!((c.valid_after, c.valid_before), (NOW - 60, NOW + 840));
        assert_eq!(c.window(), 900);
        assert_eq!(c.signer_fingerprint(), fake::signer_fingerprint(1));
        assert!(is_fingerprint(&c.signer_fingerprint()));
        assert_eq!(parse_cert_line(&fake::cert_line(&spec)), Some(c));
    }

    #[test]
    fn anything_cut_short_or_longer_is_not_read() {
        let blob = fake::blob(&fake::Spec::new(NOW, &["sw.read"]));
        for n in 0..blob.len() {
            assert!(parse_blob(&blob[..n]).is_none(), "cut at {n}");
        }
        let mut long = blob.clone();
        long.push(0);
        assert!(parse_blob(&long).is_none());
        assert!(parse_auth("").is_none());
        assert!(parse_auth("publickey ssh-ed25519 AAAA").is_none());
        // the type in front must be the type inside
        let line = format!(
            "publickey ecdsa-sha2-nistp256-cert-v01@openssh.com {}",
            b64::encode(&blob)
        );
        assert!(parse_auth(&line).is_none());
    }

    #[test]
    fn the_fingerprint_is_the_one_of_ssh_keygen() {
        // an Ed25519 public key made up for this test (32 bytes of 0x01): the digest is fixed by the format, not by any key of ours
        let fp = fingerprint(&fake::signer(1));
        assert!(fp.starts_with("SHA256:") && fp.len() == 7 + 43, "{fp}");
        assert!(!fp.contains('='));
        assert_ne!(fp, fingerprint(&fake::signer(2)));
        assert!(!is_fingerprint("SHA256:short"));
        assert!(!is_fingerprint("MD5:aa"));
    }

    #[test]
    fn only_the_listed_principals_may_be_signed() {
        for ok in [
            "sw.health",
            "sw.logs",
            "sw.read",
            "sw.restart@systemd:caddy.service",
            "sw.deploy@kamal:app:web:staging",
            "sw.rollback@container:app-1",
            "sw.restart@systemd:postgresql@16-main.service",
        ] {
            assert_eq!(principal_allowed(ok), Ok(()), "{ok}");
        }
        for never in [
            "sw.elevate",
            "sw.shell",
            "sw.elevate@systemd:caddy.service",
            "sw.shell@x",
        ] {
            assert_eq!(
                principal_allowed(never),
                Err(PrincipalRefusal::Never),
                "{never}"
            );
        }
        for unknown in [
            "",
            "root",
            "sw.admin",
            "sw.read@x",
            "sw.restart",
            "sw.restart@",
            "sw.restart@../etc",
            "sw.restart@a b",
            "sw.restart@a,b",
            "sw.deploy@dry-run",
            "sw.restart@@x",
            "SW.READ",
            "sw.read ",
            "sw.*",
            "*",
        ] {
            assert_eq!(
                principal_allowed(unknown),
                Err(PrincipalRefusal::Unknown),
                "{unknown:?}"
            );
        }
    }

    #[test]
    fn every_right_the_catalogue_asks_for_can_be_signed() {
        for op in crate::operations::OPERATIONS {
            for p in op.required(Some("systemd:caddy.service")) {
                assert_eq!(principal_allowed(&p), Ok(()), "{}: {p}", op.name);
            }
        }
        for p in crate::setup::DEFAULT_PRINCIPALS {
            assert_eq!(principal_allowed(p), Ok(()), "{p}");
        }
    }

    #[test]
    fn times_are_utc_and_exact() {
        assert_eq!(keygen_time(0), "19700101000000");
        assert_eq!(iso(0), "1970-01-01T00:00:00Z");
        // 2000-02-29 12:34:56 UTC (a leap day)
        assert_eq!(keygen_time(951_827_696), "20000229123456");
        assert_eq!(iso(1_800_000_000), "2027-01-15T08:00:00Z");
        assert_eq!(keygen_time(1_800_000_000), "20270115080000");
        // the end of a year and a leap year
        assert_eq!(iso(1_704_067_199), "2023-12-31T23:59:59Z");
        assert_eq!(iso(1_709_164_800), "2024-02-29T00:00:00Z");
    }
}
