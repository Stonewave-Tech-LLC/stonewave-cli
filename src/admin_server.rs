//! The server side of `stonewave admin`: `trust`, `untrust`, `list` and `revoke-cert`. They run as root on the server and change nothing but
//! two lists next to the agent sshd:
//!
//! * the **trust list** (`TrustedUserCAKeys` of the agent sshd, [`crate::setup::TRUST`]). It is the list `setup --trust-file` and `connect`
//!   already fill with admin devices; `admin trust` is the same code ([`crate::setup::admin_keys`]) for one key. An admin's signing key
//!   is one more line in it, and the removal of that line ([`untrust`]) is the whole removal of the interim signer;
//! * the **revoked certificates** ([`revoke_cert`]): one certificate, by serial. Two lists are written. The standard one is a key revocation
//!   list ([`crate::setup::KRL`], `ssh-keygen -k`), which sshd itself enforces at login. The plain list ([`crate::setup::REVOKED_SERIALS`])
//!   is the one the forced command reads on **every call** ([`crate::agent_shell::check_certificate`]): a session that was open when the
//!   revocation came is cut at its next call, and the refusal is an audit line.
//!
//! Everything goes through [`Sys`], so the tests run against a made-up server and `--dry-run` against the real one without touching it.

use serde_json::json;

use crate::lang::Lang;
use crate::setup::{self, Ctx, Outcome, Sys, TrustKey};
use crate::ssh_cert;

type R<T> = Result<T, String>;

pub const TRUST_SCHEMA: &str = "stonewave.admin_trust/1";
pub const UNTRUST_SCHEMA: &str = "stonewave.admin_untrust/1";
pub const LIST_SCHEMA: &str = "stonewave.admin_list/1";
pub const REVOKE_CERT_SCHEMA: &str = "stonewave.admin_revoke_cert/1";

/// What a server command did (or, with `--dry-run`, would do).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Done {
    /// `trust`, `untrust` or `revoke-cert`.
    pub action: &'static str,
    pub dry_run: bool,
    /// Something changed, or would change.
    pub changed: bool,
    pub fingerprint: String,
    /// The name of the key in the list.
    pub name: String,
    /// The serial of a revoked certificate.
    pub serial: Option<u64>,
    /// What was done, line by line, in the reader's language.
    pub notes: Vec<String>,
    /// Something that needs a look although the command did its job (the audit line could not be written, the standard list was not updated).
    pub warning: Option<String>,
}

impl Done {
    /// The word in the JSON.
    pub fn result(&self) -> &'static str {
        match (self.action, self.dry_run, self.changed) {
            ("trust", true, true) => "would_trust",
            ("trust", false, true) => "trusted",
            ("trust", _, false) => "already_trusted",
            ("untrust", true, _) => "would_untrust",
            ("untrust", false, _) => "untrusted",
            ("revoke-cert", true, true) => "would_revoke",
            ("revoke-cert", false, true) => "revoked",
            ("revoke-cert", _, false) => "already_revoked",
            _ => "unknown",
        }
    }

    pub fn schema(&self) -> &'static str {
        match self.action {
            "trust" => TRUST_SCHEMA,
            "untrust" => UNTRUST_SCHEMA,
            _ => REVOKE_CERT_SCHEMA,
        }
    }

    pub fn to_json(&self) -> serde_json::Value {
        let mut v = json!({
            "schema": self.schema(),
            "result": self.result(),
            "dry_run": self.dry_run,
            "changed": self.changed,
            "fingerprint": self.fingerprint,
            "name": self.name,
            "notes": self.notes,
            "warning": self.warning,
        });
        if let Some(s) = self.serial {
            v["serial"] = json!(s);
        }
        v
    }

    pub fn exit_code(&self) -> u8 {
        u8::from(self.warning.is_some())
    }
}

// ---------------------------------------------------------------- reading a public key file

/// The one public key in the text of a `.pub` file. Exactly one key: a file with several lines is refused, because every line would be
/// trusted. A private key is refused by name, without a word of it being repeated.
pub fn parse_public_key(text: &str, lang: Lang) -> R<TrustKey> {
    if text.contains("PRIVATE KEY") {
        return Err(lang
            .pick(
                "das ist ein privater Schlüssel. Gib die öffentliche Datei an (.pub); der private Schlüssel darf diesen PC nie verlassen",
                "that is a private key. Give the public file (.pub); the private key never leaves the PC it was made on",
            )
            .to_owned());
    }
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect();
    match lines.as_slice() {
        [] => Err(lang
            .pick("die Datei enthält keinen Schlüssel", "the file holds no key")
            .to_owned()),
        [one] => setup::parse_key_line_in(one, "admin-key", lang),
        _ => Err(lang
            .pick(
                "die Datei enthält mehr als einen Schlüssel: gib genau eine öffentliche Schlüsseldatei an",
                "the file holds more than one key: give exactly one public key file",
            )
            .to_owned()),
    }
}

/// The `SHA256:` fingerprint of a key of the trust list.
pub fn fingerprint_of(k: &TrustKey) -> String {
    ssh_cert::fingerprint_of_key(&k.key).unwrap_or_default()
}

fn audit(sys: &dyn Sys, dry: bool, v: serde_json::Value, lang: Lang) -> Option<String> {
    setup::audit_value(sys, dry, v, lang).err().map(|e| {
        lang.pick(
            format!("die Änderung ist gemacht, aber im Protokoll steht keine Zeile dazu: {e}"),
            format!("the change is made, but the audit log has no line about it: {e}"),
        )
    })
}

// ---------------------------------------------------------------- trust and untrust

/// `admin trust`: one more key in the trust list. The same step as `setup --trust-file` ([`setup::admin_keys`]).
pub fn trust(sys: &dyn Sys, dry: bool, key: &TrustKey, now: u64, lang: Lang) -> R<Done> {
    let fp = fingerprint_of(key);
    let (changed, notes) = match setup::admin_keys(sys, dry, std::slice::from_ref(key), lang)? {
        Outcome::Attention(why) => return Err(why),
        Outcome::Kept(_) => (false, Vec::new()),
        Outcome::Changed(c) => (true, c.into_iter().map(|c| c.0).collect()),
    };
    let warning = audit(
        sys,
        dry,
        json!({
            "ts": now,
            "event": "admin-trust",
            "fingerprint": fp,
            "name": key.device,
            "changed": changed,
            "by": "stonewave-cli",
        }),
        lang,
    );
    Ok(Done {
        action: "trust",
        dry_run: dry,
        changed,
        fingerprint: fp,
        name: key.device.clone(),
        serial: None,
        notes,
        warning,
    })
}

/// What `admin untrust` is given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Which {
    Fingerprint(String),
}

/// `admin untrust`: takes the key out of the trust list. From then on sshd refuses every certificate the key signed at login, and the
/// forced command refuses the calls of sessions it signed that are still open.
pub fn untrust(sys: &dyn Sys, dry: bool, which: &Which, now: u64, lang: Lang) -> R<Done> {
    let Which::Fingerprint(fp) = which;
    let text = sys.read(setup::TRUST).unwrap_or_default();
    let foreign = setup::foreign_lines(&text);
    if !foreign.is_empty() {
        let hint = lang.pick(
            ". `untrust` rät nicht, welche Zeile gemeint ist: entferne die Zeile dieses Schlüssels von Hand. Muss sofort jeder Admin-Schlüssel enden, führe `sudo stonewave revoke` aus (es behält diese Zeilen und sagt es)",
            ". `untrust` does not guess which line is meant: remove the line of this key by hand. If every admin key has to stop now, run `sudo stonewave revoke` (it keeps those lines and says so)",
        );
        return Err(format!(
            "{}{hint}",
            setup::foreign_message(&foreign, lang, false)
        ));
    }
    let mut keys = setup::read_trust(&text);
    let name = keys
        .iter()
        .find(|k| fingerprint_of(k) == *fp)
        .map(|k| k.device.clone())
        .ok_or_else(|| {
            lang.pick(
                format!("der Schlüssel {fp} steht nicht in der Vertrauensliste"),
                format!("the key {fp} is not in the trust list"),
            )
        })?;
    keys.retain(|k| fingerprint_of(k) != *fp);
    let mut ctx = Ctx::new(sys, dry, lang);
    ctx.note(lang.pick(
        format!("Schlüssel „{name}“ ({fp}) aus der Vertrauensliste entfernen"),
        format!("remove key \"{name}\" ({fp}) from the trust list"),
    ));
    if !dry {
        ctx.file(
            setup::TRUST,
            &setup::render_trust(&keys),
            0o644,
            ("root", "root"),
        )?;
    }
    // sshd reads the trust list at every login: nothing to restart
    let warning = audit(
        sys,
        dry,
        json!({
            "ts": now,
            "event": "admin-untrust",
            "fingerprint": fp,
            "name": name,
            "by": "stonewave-cli",
        }),
        lang,
    );
    Ok(Done {
        action: "untrust",
        dry_run: dry,
        changed: true,
        fingerprint: fp.clone(),
        name,
        serial: None,
        notes: ctx.changes.into_iter().map(|c| c.0).collect(),
        warning,
    })
}

// ---------------------------------------------------------------- list

/// What `admin list` shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    /// `(fingerprint, key type, name)` of every key stonewave can read in the trust list.
    pub keys: Vec<(String, String, String)>,
    /// Numbers of the lines of the trust list that stonewave does not understand (another key type, options).
    pub unreadable_lines: Vec<usize>,
    /// `(serial, fingerprint of the signer)` of every revoked certificate.
    pub revoked: Vec<(u64, String)>,
    /// Numbers of the lines of the list of revoked certificates that cannot be read. While there is one, the forced command refuses every call.
    pub revoked_unreadable_lines: Vec<usize>,
}

pub fn list(sys: &dyn Sys) -> Listing {
    let text = sys.read(setup::TRUST).unwrap_or_default();
    let (revoked, revoked_unreadable_lines) =
        crate::agent_shell::revoked_lines(&sys.read(setup::REVOKED_SERIALS).unwrap_or_default());
    Listing {
        keys: setup::read_trust(&text)
            .iter()
            .map(|k| (fingerprint_of(k), k.kind.clone(), k.device.clone()))
            .collect(),
        unreadable_lines: setup::foreign_lines(&text),
        revoked,
        revoked_unreadable_lines,
    }
}

pub fn list_json(l: &Listing, now: u64) -> serde_json::Value {
    json!({
        "schema": LIST_SCHEMA,
        "ts": now,
        "keys": l.keys.iter().map(|(f, t, n)| json!({"fingerprint": f, "type": t, "name": n})).collect::<Vec<_>>(),
        "unreadable_lines": l.unreadable_lines,
        "revoked_certificates": l.revoked.iter().map(|(s, f)| json!({"serial": s, "signer": f})).collect::<Vec<_>>(),
        "revoked_unreadable_lines": l.revoked_unreadable_lines,
    })
}

pub fn list_text(l: &Listing, lang: Lang) -> String {
    let mut out = String::new();
    out.push_str(&lang.pick(
        format!("Vertrauensliste dieses Servers ({}):\n", setup::TRUST),
        format!("Trust list of this server ({}):\n", setup::TRUST),
    ));
    if l.keys.is_empty() {
        out.push_str(lang.pick("  kein Schlüssel eingetragen\n", "  no key is trusted\n"));
    }
    for (f, t, n) in &l.keys {
        out.push_str(&format!("  {f}  {t}  {n}\n"));
    }
    if !l.unreadable_lines.is_empty() {
        let nums: Vec<String> = l.unreadable_lines.iter().map(usize::to_string).collect();
        out.push_str(&lang.pick(
            format!(
                "  Zeilen, die Stonewave nicht versteht (von Hand prüfen): {}\n",
                nums.join(", ")
            ),
            format!(
                "  lines stonewave does not understand (look at them by hand): {}\n",
                nums.join(", ")
            ),
        ));
    }
    if !l.revoked_unreadable_lines.is_empty() {
        let nums: Vec<String> = l
            .revoked_unreadable_lines
            .iter()
            .map(usize::to_string)
            .collect();
        out.push_str(&lang.pick(
            format!(
                "ACHTUNG: In {} stehen Zeilen, die niemand lesen kann ({}). Solange das so ist, lehnt der Agenten-Zugang jeden Aufruf ab. Korrigiere die Zeilen; lösche die Datei nicht, denn ohne Liste gelten gesperrte Zertifikate wieder.\n",
                setup::REVOKED_SERIALS,
                nums.join(", ")
            ),
            format!(
                "WARNING: {} has lines nobody can read ({}). While that is so, the agent access refuses every call. Correct the lines; do not delete the file, because without a list revoked certificates are accepted again.\n",
                setup::REVOKED_SERIALS,
                nums.join(", ")
            ),
        ));
    }
    if l.revoked.is_empty() && l.revoked_unreadable_lines.is_empty() {
        out.push_str(lang.pick(
            "Keine gesperrten Zertifikate eingetragen. Wurde die Datei gelöscht oder geleert, gelten früher gesperrte Zertifikate wieder (bis sie ablaufen, höchstens eine Stunde): sperre diese Seriennummern erneut mit `stonewave admin revoke-cert`.\n",
            "No revoked certificates are listed. If the file was deleted or emptied, certificates that were revoked before are accepted again (until they expire, at most an hour): revoke those serials again with `stonewave admin revoke-cert`.\n",
        ));
    }
    if !l.revoked.is_empty() {
        out.push_str(lang.pick(
            "Gesperrte Zertifikate (Seriennummer, Schlüssel, der sie unterschrieben hat):\n",
            "Revoked certificates (serial, key that signed it):\n",
        ));
        for (s, f) in &l.revoked {
            out.push_str(&format!("  {s}  {f}\n"));
        }
    }
    out
}

// ---------------------------------------------------------------- revoke one certificate

fn revoked_text(list: &[(u64, String)]) -> String {
    let mut s = String::from(
        "# Certificates this server refuses one by one: <serial> <fingerprint of the key that signed it>.\n\
         # Managed by `stonewave admin revoke-cert`; the agent sshd reads the standard list next to it (revoked_keys).\n",
    );
    for (serial, fp) in list {
        s.push_str(&format!("{serial} {fp}\n"));
    }
    s
}

/// `admin revoke-cert <serial> --key <fingerprint of the signer>`: the one certificate is refused from now on, also in a session that is
/// open. The signer key does not have to be in the trust list any more (then every certificate of it is refused anyway; the plain list
/// still records the serial).
pub fn revoke_cert(
    sys: &dyn Sys,
    dry: bool,
    serial: u64,
    signer: &str,
    now: u64,
    lang: Lang,
) -> R<Done> {
    if serial == 0 {
        return Err(lang
            .pick(
                "die Seriennummer 0 gibt es nicht (`admin sign` beginnt bei 1 und zählt hoch)",
                "serial 0 does not exist (`admin sign` counts up from 1)",
            )
            .to_owned());
    }
    if !ssh_cert::is_fingerprint(signer) {
        return Err(lang
            .pick(
                "--key ist der Fingerabdruck des Schlüssels, der das Zertifikat unterschrieben hat (SHA256:...; `stonewave admin list` zeigt ihn)",
                "--key is the fingerprint of the key that signed the certificate (SHA256:...; `stonewave admin list` shows it)",
            )
            .to_owned());
    }
    let (mut revoked, bad) =
        crate::agent_shell::revoked_lines(&sys.read(setup::REVOKED_SERIALS).unwrap_or_default());
    if !bad.is_empty() {
        // rewriting the file would drop those lines without a word; they have to be looked at by a person (until then every call is refused)
        let nums = bad
            .iter()
            .map(usize::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        return Err(lang.pick(
            format!(
                "In {} stehen Zeilen, die Stonewave nicht lesen kann ({nums}). Die Datei wurde nicht verändert: korrigiere oder entferne sie von Hand (solange lehnt der Agenten-Zugang jeden Aufruf ab)",
                setup::REVOKED_SERIALS
            ),
            format!(
                "{} has line(s) {nums} that stonewave cannot read. It was left as it is: fix or remove them by hand (until then the agent access refuses every call)",
                setup::REVOKED_SERIALS
            ),
        ));
    }
    let known = revoked.iter().any(|(s, f)| *s == serial && f == signer);
    let mut ctx = Ctx::new(sys, dry, lang);
    if !known {
        revoked.push((serial, signer.to_owned()));
        ctx.dir(setup::ETC, 0o755, ("root", "root"))?;
        ctx.dir(setup::ETC_SSH, 0o755, ("root", "root"))?;
        // the plain list first: it is the one that cuts a session that is open, and it needs nothing but this program
        ctx.file(
            setup::REVOKED_SERIALS,
            &revoked_text(&revoked),
            0o644,
            ("root", "root"),
        )?;
    }
    // then the standard list of sshd, when the key it was signed with is still known. This runs also when the serial was on the plain list
    // already: an earlier run may have stopped between the two lists, and running it again is how that heals (it is harmless twice).
    let mut warning = None;
    let krl = match krl_add(sys, dry, serial, signer, lang) {
        Ok(Some(note)) => {
            ctx.note(note);
            "ok"
        }
        Ok(None) => "skipped",
        Err(why) => {
            warning = Some(why);
            "failed"
        }
    };
    // the audit line is written whenever a list was touched or tried, and it names the sshd step
    let audit_warning = audit(
        sys,
        dry,
        json!({
            "ts": now,
            "event": "admin-revoke-cert",
            "serial": serial,
            "signer": signer,
            "changed": !known,
            "sshd_list": krl,
            "by": "stonewave-cli",
        }),
        lang,
    );
    let warning = match (warning, audit_warning) {
        (Some(w), Some(a)) => Some(format!("{w}; {a}")),
        (w, a) => w.or(a),
    };
    Ok(Done {
        action: "revoke-cert",
        dry_run: dry,
        changed: !known,
        fingerprint: signer.to_owned(),
        name: String::new(),
        serial: Some(serial),
        notes: ctx.changes.into_iter().map(|c| c.0).collect(),
        warning,
    })
}

/// Adds the serial to sshd's own list of revoked keys. `Ok(None)`: nothing to do (the signer is not in the trust list any more, so sshd
/// refuses all its certificates anyway).
fn krl_add(sys: &dyn Sys, dry: bool, serial: u64, signer: &str, lang: Lang) -> R<Option<String>> {
    let text = sys.read(setup::TRUST).unwrap_or_default();
    let Some(ca_line) = text.lines().map(str::trim).find_map(|l| {
        let mut w = l.split_whitespace();
        let (kind, key) = (w.next()?, w.next()?);
        (!l.starts_with('#') && ssh_cert::fingerprint_of_key(key).as_deref() == Some(signer))
            .then(|| format!("{kind} {key}\n"))
    }) else {
        return Ok(None);
    };
    let note = lang
        .pick(
            format!("Seriennummer {serial} in die Sperrliste von sshd eintragen"),
            format!("add serial {serial} to sshd's revocation list"),
        )
        .to_owned();
    if dry {
        return Ok(Some(note));
    }
    let pub_tmp = format!("{}/.krl-signer.pub", setup::ETC_SSH);
    let spec_tmp = format!("{}/.krl-spec", setup::ETC_SSH);
    let result = (|| {
        sys.write(&pub_tmp, &ca_line, 0o600)?;
        sys.write(&spec_tmp, &format!("serial: {serial}\n"), 0o600)?;
        let mut args = vec!["-q", "-k"];
        if sys.exists(setup::KRL) {
            args.push("-u");
        }
        args.extend(["-f", setup::KRL, "-s", &pub_tmp, &spec_tmp]);
        let r = sys.run("ssh-keygen", &args);
        if r.ok {
            Ok(())
        } else {
            Err(setup::first_line(&r.out))
        }
    })();
    sys.remove(&pub_tmp);
    sys.remove(&spec_tmp);
    match result {
        Ok(()) => Ok(Some(note)),
        Err(e) => Err(lang.pick(
            format!(
                "die Seriennummer steht in der Liste des Agenten-Zugangs (jeder Aufruf wird abgelehnt), aber die Sperrliste von sshd ließ sich nicht ändern: {e}"
            ),
            format!(
                "the serial is on the list of the agent access (every call is refused), but sshd's own revocation list could not be changed: {e}"
            ),
        )),
    }
}

// ---------------------------------------------------------------- text of a result

pub fn done_text(d: &Done, lang: Lang) -> String {
    let mut out = String::new();
    let head = match (d.result(), lang) {
        ("trusted", Lang::De) => {
            "Der Schlüssel wird diesem Server jetzt als Unterzeichner vertraut."
        }
        ("trusted", Lang::En) => "This server now trusts the key as a signer.",
        ("already_trusted", Lang::De) => {
            "Der Schlüssel steht schon in der Vertrauensliste; nichts geändert."
        }
        ("already_trusted", Lang::En) => "The key is already in the trust list; nothing changed.",
        ("would_trust", Lang::De) => {
            "Probelauf: Der Schlüssel würde eingetragen. Nichts wurde geändert."
        }
        ("would_trust", Lang::En) => "Dry run: the key would be trusted. Nothing was changed.",
        ("untrusted", Lang::De) => {
            "Der Schlüssel steht nicht mehr in der Vertrauensliste. Jedes Zertifikat dieses Schlüssels wird jetzt abgelehnt, auch in offenen Sitzungen bei ihrem nächsten Aufruf."
        }
        ("untrusted", Lang::En) => {
            "The key is no longer in the trust list. Every certificate it signed is refused now, also in open sessions at their next call."
        }
        ("would_untrust", Lang::De) => {
            "Probelauf: Der Schlüssel würde entfernt. Nichts wurde geändert."
        }
        ("would_untrust", Lang::En) => "Dry run: the key would be removed. Nothing was changed.",
        ("revoked", Lang::De) => {
            "Das Zertifikat ist gesperrt und wird jetzt abgelehnt, auch in offenen Sitzungen bei ihrem nächsten Aufruf."
        }
        ("revoked", Lang::En) => {
            "The certificate is revoked and is refused now, also in open sessions at their next call."
        }
        ("already_revoked", Lang::De) => "Das Zertifikat war schon gesperrt; nichts geändert.",
        ("already_revoked", Lang::En) => "The certificate was already revoked; nothing changed.",
        ("would_revoke", Lang::De) => {
            "Probelauf: Das Zertifikat würde gesperrt. Nichts wurde geändert."
        }
        ("would_revoke", Lang::En) => {
            "Dry run: the certificate would be revoked. Nothing was changed."
        }
        _ => "",
    };
    out.push_str(head);
    out.push('\n');
    if !d.fingerprint.is_empty() {
        out.push_str(&format!("  {}\n", d.fingerprint));
    }
    for n in &d.notes {
        out.push_str(&format!("  · {n}\n"));
    }
    if let Some(w) = &d.warning {
        out.push_str(&format!("{}: {w}\n", lang.pick("Achtung", "Attention")));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::b64;
    use crate::setup::fake::Fake;

    const NOW: u64 = 1_800_000_000;

    /// A made-up ed25519 public key line (the shape is real, the key is not): `seed` makes it differ.
    fn key_line(seed: u8, name: &str) -> String {
        let mut blob = Vec::new();
        blob.extend(11u32.to_be_bytes());
        blob.extend(b"ssh-ed25519");
        blob.extend(32u32.to_be_bytes());
        blob.extend([seed; 32]);
        format!("ssh-ed25519 {} {name}", b64::encode(&blob))
    }

    fn key(seed: u8, name: &str) -> TrustKey {
        setup::parse_key_line(&key_line(seed, name), "d").unwrap()
    }

    fn server() -> Fake {
        let f = Fake::new();
        f.set_file(setup::AUDIT, "", 0o640, "stonewave-agent", "stonewave");
        f
    }

    fn audit_lines(f: &Fake) -> Vec<serde_json::Value> {
        f.file(setup::AUDIT)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    #[test]
    fn trust_adds_the_key_to_the_list_setup_fills_and_writes_an_audit_line() {
        let f = server();
        let k = key(1, "Sam office PC");
        let d = trust(&f, false, &k, NOW, Lang::En).unwrap();
        assert_eq!(d.result(), "trusted");
        assert!(d.changed && d.warning.is_none());
        // the same file and the same format as `setup --trust-file`
        let list = setup::read_trust(&f.file(setup::TRUST).unwrap());
        assert_eq!(list, vec![k.clone()]);
        let stat = setup::Sys::stat(&f, setup::TRUST).unwrap();
        assert_eq!((stat.mode, stat.user.as_str()), (0o644, "root"));
        let a = audit_lines(&f);
        assert_eq!(a.len(), 1);
        assert_eq!(a[0]["event"], "admin-trust");
        assert_eq!(a[0]["fingerprint"], d.fingerprint);
        assert_eq!(a[0]["ts"], NOW);
        // twice: nothing changes, and it says so
        let again = trust(&f, false, &k, NOW, Lang::En).unwrap();
        assert_eq!(again.result(), "already_trusted");
        assert!(!again.changed);
        assert_eq!(setup::read_trust(&f.file(setup::TRUST).unwrap()).len(), 1);
    }

    #[test]
    fn trust_keeps_the_keys_that_are_there_and_never_doubles_a_key() {
        let f = server();
        let device = key(1, "Office PC");
        setup::admin_keys(&f, false, std::slice::from_ref(&device), Lang::En).unwrap();
        let admin = key(2, "Sam admin");
        trust(&f, false, &admin, NOW, Lang::En).unwrap();
        let list = setup::read_trust(&f.file(setup::TRUST).unwrap());
        assert_eq!(list, vec![device.clone(), admin.clone()]);
        // the same key under another name is the same key
        let renamed = key(2, "another name");
        assert!(!trust(&f, false, &renamed, NOW, Lang::En).unwrap().changed);
        assert_eq!(setup::read_trust(&f.file(setup::TRUST).unwrap()).len(), 2);
    }

    #[test]
    fn a_dry_run_changes_nothing_and_writes_no_audit_line() {
        let f = server();
        let k = key(1, "Sam admin");
        let d = trust(&f, true, &k, NOW, Lang::En).unwrap();
        assert_eq!(d.result(), "would_trust");
        assert!(f.file(setup::TRUST).is_none());
        assert!(audit_lines(&f).is_empty());
        trust(&f, false, &k, NOW, Lang::En).unwrap();
        let before = f.file(setup::TRUST).unwrap();
        let d = untrust(
            &f,
            true,
            &Which::Fingerprint(fingerprint_of(&k)),
            NOW,
            Lang::En,
        )
        .unwrap();
        assert_eq!(d.result(), "would_untrust");
        assert_eq!(f.file(setup::TRUST).unwrap(), before);
        assert_eq!(audit_lines(&f).len(), 1, "only the trust line");
        let d = revoke_cert(&f, true, 5, &fingerprint_of(&k), NOW, Lang::En).unwrap();
        assert_eq!(d.result(), "would_revoke");
        assert!(f.file(setup::REVOKED_SERIALS).is_none());
        assert!(
            !f.commands().iter().any(|c| c.starts_with("ssh-keygen")),
            "{:?}",
            f.commands()
        );
    }

    #[test]
    fn a_trust_list_with_lines_stonewave_does_not_know_is_never_rewritten() {
        let f = server();
        let hand = "ssh-rsa AAAAB3NzaC1yc2E hand-made\n";
        f.set_file(setup::TRUST, hand, 0o644, "root", "root");
        let err = trust(&f, false, &key(1, "Sam"), NOW, Lang::En).unwrap_err();
        assert!(err.contains("does not understand"), "{err}");
        assert_eq!(f.file(setup::TRUST).unwrap(), hand);
        let err = untrust(
            &f,
            false,
            &Which::Fingerprint(fingerprint_of(&key(1, "Sam"))),
            NOW,
            Lang::En,
        )
        .unwrap_err();
        assert!(err.contains("does not understand"), "{err}");
        // it names the line (not its content) and says what to do
        assert!(
            err.contains("line(s) 1") && err.contains("sudo stonewave revoke"),
            "{err}"
        );
        assert!(!err.contains("AAAAB3NzaC1yc2E"), "{err}");
        assert_eq!(f.file(setup::TRUST).unwrap(), hand);
    }

    #[test]
    fn untrust_removes_exactly_that_key_and_says_so_in_the_audit_log() {
        let f = server();
        let (a, b) = (key(1, "Sam admin"), key(2, "Office PC"));
        trust(&f, false, &a, NOW, Lang::En).unwrap();
        trust(&f, false, &b, NOW, Lang::En).unwrap();
        let d = untrust(
            &f,
            false,
            &Which::Fingerprint(fingerprint_of(&a)),
            NOW,
            Lang::En,
        )
        .unwrap();
        assert_eq!(d.result(), "untrusted");
        assert_eq!(d.name, "Sam admin");
        assert_eq!(
            setup::read_trust(&f.file(setup::TRUST).unwrap()),
            vec![b.clone()]
        );
        let a_lines = audit_lines(&f);
        assert_eq!(a_lines.last().unwrap()["event"], "admin-untrust");
        // a key that is not there is an error, and nothing changes
        let err = untrust(
            &f,
            false,
            &Which::Fingerprint(fingerprint_of(&a)),
            NOW,
            Lang::En,
        )
        .unwrap_err();
        assert!(err.contains("not in the trust list"), "{err}");
        assert_eq!(setup::read_trust(&f.file(setup::TRUST).unwrap()), vec![b]);
    }

    #[test]
    fn removing_the_interim_signer_is_this_one_step_and_nothing_else_on_the_server() {
        let f = server();
        let k = key(1, "Sam admin");
        trust(&f, false, &k, NOW, Lang::En).unwrap();
        let before = f.files.borrow().clone();
        f.clear_log();
        untrust(
            &f,
            false,
            &Which::Fingerprint(fingerprint_of(&k)),
            NOW,
            Lang::En,
        )
        .unwrap();
        let after = f.files.borrow().clone();
        let mut changed: Vec<&String> = after
            .keys()
            .filter(|p| before.get(*p).map(|b| &b.0) != after.get(*p).map(|a| &a.0))
            .collect();
        changed.sort();
        assert_eq!(
            changed,
            [&setup::TRUST.to_owned(), &setup::AUDIT.to_owned()],
            "only the trust list and the audit log change"
        );
        assert!(
            f.commands().iter().all(|c| !c.starts_with("systemctl")),
            "{:?}",
            f.commands()
        );
    }

    #[test]
    fn a_public_key_file_holds_exactly_one_public_key() {
        let one = format!("# comment\n{}\n", key_line(1, "Sam admin"));
        assert_eq!(
            parse_public_key(&one, Lang::En).unwrap().device,
            "Sam admin"
        );
        for (text, what) in [
            ("", "no key"),
            ("# only a comment\n", "no key"),
            (
                &format!("{}\n{}\n", key_line(1, "a"), key_line(2, "b")),
                "more than one",
            ),
            (
                "-----BEGIN OPENSSH PRIVATE KEY-----\nAAAA\n-----END OPENSSH PRIVATE KEY-----\n",
                "private key",
            ),
            ("ssh-rsa AAAAB3NzaC1yc2E x\n", "not allowed"),
            ("ssh-ed25519\n", "no key after"),
        ] {
            let e = parse_public_key(text, Lang::En).unwrap_err();
            assert!(e.contains(what), "{text:?}: {e}");
            assert!(!e.contains("AAAA"), "no key bytes in an error: {e}");
        }
        assert!(
            parse_public_key("", Lang::De)
                .unwrap_err()
                .contains("Schlüssel")
        );
    }

    // ---- revoke one certificate

    fn fp(n: u8) -> String {
        ssh_cert::fake::signer_fingerprint(n)
    }

    #[test]
    fn revoking_a_certificate_writes_both_lists_and_an_audit_line() {
        let f = server();
        let k = key(1, "Sam admin");
        trust(&f, false, &k, NOW, Lang::En).unwrap();
        f.clear_log();
        let signer = fingerprint_of(&k);
        let d = revoke_cert(&f, false, 12, &signer, NOW, Lang::En).unwrap();
        assert_eq!(d.result(), "revoked");
        assert_eq!(d.serial, Some(12));
        assert!(d.warning.is_none(), "{:?}", d.warning);
        // the plain list: the one the forced command reads
        let text = f.file(setup::REVOKED_SERIALS).unwrap();
        assert_eq!(
            crate::agent_shell::parse_revoked(&text),
            vec![(12, signer.clone())]
        );
        let stat = setup::Sys::stat(&f, setup::REVOKED_SERIALS).unwrap();
        assert_eq!((stat.mode, stat.user.as_str()), (0o644, "root"));
        // the standard list: `ssh-keygen -k` with the signer's public key and a spec of the serial; the temporary files are gone
        let cmds = f.commands();
        let keygen: Vec<&String> = cmds
            .iter()
            .filter(|c| c.starts_with("ssh-keygen"))
            .collect();
        assert_eq!(keygen.len(), 1, "{cmds:?}");
        assert!(
            keygen[0].starts_with("ssh-keygen -q -k -f /etc/stonewave/ssh/revoked_keys -s "),
            "{}",
            keygen[0]
        );
        assert!(f.file("/etc/stonewave/ssh/.krl-signer.pub").is_none());
        assert!(f.file("/etc/stonewave/ssh/.krl-spec").is_none());
        let a = audit_lines(&f);
        assert_eq!(a.last().unwrap()["event"], "admin-revoke-cert");
        assert_eq!(a.last().unwrap()["serial"], 12);
        assert_eq!(a.last().unwrap()["sshd_list"], "ok");
        // twice: no second line in the plain list; sshd's list is tried again (that is how a half-done revoke heals) and it is audited again
        let again = revoke_cert(&f, false, 12, &signer, NOW, Lang::En).unwrap();
        assert_eq!(again.result(), "already_revoked");
        assert!(again.warning.is_none());
        assert_eq!(
            crate::agent_shell::parse_revoked(&f.file(setup::REVOKED_SERIALS).unwrap()).len(),
            1
        );
        assert_eq!(
            f.commands()
                .iter()
                .filter(|c| c.starts_with("ssh-keygen"))
                .count(),
            2
        );
        assert_eq!(audit_lines(&f).last().unwrap()["changed"], false);
    }

    #[test]
    fn an_existing_standard_list_is_updated_not_replaced() {
        let f = server();
        let k = key(1, "Sam admin");
        trust(&f, false, &k, NOW, Lang::En).unwrap();
        f.set_file(setup::KRL, "KRL", 0o644, "root", "root");
        f.clear_log();
        revoke_cert(&f, false, 3, &fingerprint_of(&k), NOW, Lang::En).unwrap();
        let cmds = f.commands();
        assert!(
            cmds.iter()
                .any(|c| c.starts_with("ssh-keygen -q -k -u -f ")),
            "{cmds:?}"
        );
    }

    #[test]
    fn a_signer_that_is_not_trusted_any_more_still_gets_the_serial_on_the_plain_list() {
        let f = server();
        let d = revoke_cert(&f, false, 9, &fp(4), NOW, Lang::En).unwrap();
        assert_eq!(d.result(), "revoked");
        assert!(
            f.file(setup::REVOKED_SERIALS)
                .unwrap()
                .contains(&format!("9 {}", fp(4)))
        );
        assert!(!f.commands().iter().any(|c| c.starts_with("ssh-keygen")));
    }

    #[test]
    fn a_failing_standard_list_is_a_warning_but_the_plain_list_is_written() {
        struct Failing(Fake, std::cell::Cell<bool>);
        impl Sys for Failing {
            fn read(&self, p: &str) -> Option<String> {
                self.0.read(p)
            }
            fn exists(&self, p: &str) -> bool {
                self.0.exists(p)
            }
            fn stat(&self, p: &str) -> Option<setup::Stat> {
                self.0.stat(p)
            }
            fn write(&self, p: &str, c: &str, m: u32) -> Result<(), String> {
                self.0.write(p, c, m)
            }
            fn mkdir(&self, p: &str, m: u32) -> Result<(), String> {
                self.0.mkdir(p, m)
            }
            fn remove(&self, p: &str) {
                self.0.remove(p)
            }
            fn run(&self, cmd: &str, args: &[&str]) -> setup::Run {
                if cmd == "ssh-keygen" && self.1.get() {
                    return setup::Run {
                        ok: false,
                        out: "ssh-keygen: not found".into(),
                    };
                }
                self.0.run(cmd, args)
            }
            fn listening(&self, p: u16) -> bool {
                self.0.listening(p)
            }
            fn pause(&self, ms: u64) {
                self.0.pause(ms)
            }
            fn euid(&self) -> u32 {
                0
            }
            fn is_symlink(&self, p: &str) -> bool {
                self.0.is_symlink(p)
            }
            fn chmod_file(&self, p: &str, m: u32) -> Result<(), String> {
                self.0.chmod_file(p, m)
            }
        }
        let f = Failing(server(), std::cell::Cell::new(true));
        let k = key(1, "Sam admin");
        trust(&f, false, &k, NOW, Lang::En).unwrap();
        let d = revoke_cert(&f, false, 2, &fingerprint_of(&k), NOW, Lang::En).unwrap();
        assert!(
            d.warning
                .as_deref()
                .is_some_and(|w| w.contains("every call is refused")),
            "{:?}",
            d.warning
        );
        assert_eq!(d.exit_code(), 1);
        assert!(
            f.0.file(setup::REVOKED_SERIALS)
                .unwrap()
                .contains("2 SHA256:")
        );
        // the failed step is in the audit line, which is there all the same
        let a = audit_lines(&f.0);
        let last = a.last().unwrap();
        assert_eq!(last["event"], "admin-revoke-cert");
        assert_eq!(last["serial"], 2);
        assert_eq!(last["sshd_list"], "failed");
        // running it again, with ssh-keygen working: the serial is already on the plain list, sshd's list is tried again and the state heals
        f.1.set(false);
        f.0.clear_log();
        let again = revoke_cert(&f, false, 2, &fingerprint_of(&k), NOW, Lang::En).unwrap();
        assert_eq!(again.result(), "already_revoked");
        assert!(again.warning.is_none(), "{:?}", again.warning);
        assert_eq!(again.exit_code(), 0);
        assert!(
            f.0.commands()
                .iter()
                .any(|c| c.starts_with("ssh-keygen -q -k -f ")),
            "{:?}",
            f.0.commands()
        );
        assert_eq!(audit_lines(&f.0).last().unwrap()["sshd_list"], "ok");
    }

    #[test]
    fn an_empty_or_missing_list_of_revoked_certificates_says_what_that_means() {
        let f = server();
        for lang in [Lang::En, Lang::De] {
            let text = list_text(&list(&f), lang);
            assert!(text.contains("revoke-cert"), "{text}");
        }
        assert!(
            list_text(&list(&f), Lang::En).contains("accepted again"),
            "a missing file"
        );
        f.set_file(setup::REVOKED_SERIALS, "# header\n", 0o644, "root", "root");
        assert!(
            list_text(&list(&f), Lang::En).contains("accepted again"),
            "an empty file"
        );
        f.set_file(
            setup::REVOKED_SERIALS,
            &format!("5 {}\n", fp(1)),
            0o644,
            "root",
            "root",
        );
        assert!(!list_text(&list(&f), Lang::En).contains("accepted again"));
    }

    #[test]
    fn a_damaged_list_of_revoked_certificates_is_named_by_list_and_never_rewritten() {
        let f = server();
        let text = format!("# header\n5 {}\nthis is damaged\n", fp(1));
        f.set_file(setup::REVOKED_SERIALS, &text, 0o644, "root", "root");
        let l = list(&f);
        assert_eq!(l.revoked, vec![(5, fp(1))]);
        assert_eq!(l.revoked_unreadable_lines, vec![3]);
        assert_eq!(list_json(&l, NOW)["revoked_unreadable_lines"], json!([3]));
        assert!(list_text(&l, Lang::En).contains("(3)"));
        assert!(list_text(&l, Lang::En).contains("do not delete the file"));
        let err = revoke_cert(&f, false, 6, &fp(1), NOW, Lang::En).unwrap_err();
        assert!(
            err.contains("line(s) 3") && !err.contains("damaged"),
            "{err}"
        );
        assert_eq!(f.file(setup::REVOKED_SERIALS).unwrap(), text);
    }

    #[test]
    fn the_arguments_of_revoke_cert_are_checked() {
        let f = server();
        for (serial, signer) in [
            (0, fp(1)),
            (1, "not a fingerprint".to_owned()),
            (1, "SHA256:short".to_owned()),
        ] {
            assert!(
                revoke_cert(&f, false, serial, &signer, NOW, Lang::En).is_err(),
                "{serial} {signer}"
            );
        }
        assert!(f.file(setup::REVOKED_SERIALS).is_none());
    }

    #[test]
    fn list_shows_the_keys_by_fingerprint_and_the_revoked_certificates() {
        let f = server();
        let k = key(1, "Sam admin");
        trust(&f, false, &k, NOW, Lang::En).unwrap();
        revoke_cert(&f, false, 4, &fingerprint_of(&k), NOW, Lang::En).unwrap();
        let l = list(&f);
        assert_eq!(
            l.keys,
            vec![(fingerprint_of(&k), "ssh-ed25519".into(), "Sam admin".into())]
        );
        assert_eq!(l.revoked, vec![(4, fingerprint_of(&k))]);
        let v = list_json(&l, NOW);
        assert_eq!(v["schema"], LIST_SCHEMA);
        assert_eq!(v["keys"][0]["fingerprint"], fingerprint_of(&k));
        assert_eq!(v["revoked_certificates"][0]["serial"], 4);
        let text = list_text(&l, Lang::En);
        assert!(
            text.contains(&fingerprint_of(&k)) && text.contains("Sam admin"),
            "{text}"
        );
        // no key bytes anywhere
        assert!(
            !text.contains(
                &key_line(1, "")
                    .split_whitespace()
                    .nth(1)
                    .unwrap()
                    .to_owned()
            )
        );
    }

    #[test]
    fn the_results_have_one_schema_each_and_the_texts_exist_in_both_languages() {
        let f = server();
        let k = key(1, "Sam admin");
        let t = trust(&f, false, &k, NOW, Lang::En).unwrap();
        let u = untrust(
            &f,
            false,
            &Which::Fingerprint(fingerprint_of(&k)),
            NOW,
            Lang::En,
        )
        .unwrap();
        let r = revoke_cert(&f, false, 1, &fp(1), NOW, Lang::En).unwrap();
        for (d, schema) in [
            (&t, TRUST_SCHEMA),
            (&u, UNTRUST_SCHEMA),
            (&r, REVOKE_CERT_SCHEMA),
        ] {
            assert_eq!(d.to_json()["schema"], schema);
            for lang in [Lang::De, Lang::En] {
                assert!(
                    done_text(d, lang)
                        .lines()
                        .next()
                        .is_some_and(|l| l.len() > 10)
                );
            }
        }
        assert_eq!(r.to_json()["serial"], 1);
        assert!(t.to_json().get("serial").is_none());
    }
}
