//! Tests of `admin`: against a made-up `ssh-keygen` for everything, and against the real one (when it is on this machine) for what it writes.
//!
//! Nothing here reads a real key, touches `~/.ssh` or the config folders of the user, or reaches a network: every key is made in a temporary
//! folder of its own, and no test prints key material.

use super::*;
use crate::ssh_cert::fake;
use crate::{b64, setup};
use std::cell::RefCell;

const NOW: u64 = 1_800_000_000;

struct Tmp(PathBuf);

impl Tmp {
    fn new(label: &str) -> Tmp {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let p = std::env::temp_dir().join(format!(
            "swadmin-{label}-{}-{}",
            std::process::id(),
            N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&p).unwrap();
        Tmp(p)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The base64 of a made-up ed25519 public key blob (the shape is real, the key is not).
fn fake_pub_line(seed: u8, comment: &str) -> String {
    format!(
        "ssh-ed25519 {} {comment}\n",
        b64::encode(&fake::signer(seed))
    )
}

fn words(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| (*s).to_owned()).collect()
}

/// Days since 1970 of a civil date (the other way round of `ssh_cert::civil`; the tests read the times back).
fn epoch_of(t: &str) -> u64 {
    let t = t.trim_end_matches('Z');
    let n = |a: usize, b: usize| t[a..b].parse::<i64>().unwrap();
    let (y, m, d) = (n(0, 4), n(4, 6), n(6, 8));
    let (y2, m2) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let era = y2.div_euclid(400);
    let yoe = y2.rem_euclid(400);
    let doy = (153 * m2 + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    (days * 86_400 + n(8, 10) * 3600 + n(10, 12) * 60 + n(12, 14)) as u64
}

/// A made-up `ssh-keygen`: records every call, and writes what the real one would write (a key pair, a certificate with the asked fields).
struct FakeKeygen {
    calls: RefCell<Vec<(Vec<String>, bool)>>,
    missing: bool,
    /// `-y -P ""` opens the key: it has no passphrase.
    unprotected: bool,
    /// The signing call fails (wrong passphrase).
    refuse_to_sign: bool,
    /// The certificate it writes carries this serial instead of the asked one.
    wrong_serial: Option<u64>,
    /// The certificate it writes is valid this long instead.
    wrong_window: Option<u64>,
}

impl FakeKeygen {
    fn new() -> FakeKeygen {
        FakeKeygen {
            calls: RefCell::new(Vec::new()),
            missing: false,
            unprotected: false,
            refuse_to_sign: false,
            wrong_serial: None,
            wrong_window: None,
        }
    }

    fn calls(&self) -> Vec<Vec<String>> {
        self.calls.borrow().iter().map(|c| c.0.clone()).collect()
    }

    fn arg_after(args: &[String], flag: &str) -> String {
        let i = args.iter().position(|a| a == flag).unwrap();
        args[i + 1].clone()
    }
}

impl Keygen for FakeKeygen {
    fn available(&self) -> bool {
        !self.missing
    }

    fn run(&self, args: &[String], terminal: bool) -> std::io::Result<KeygenRun> {
        self.calls.borrow_mut().push((args.to_vec(), terminal));
        let ok = KeygenRun { ok: true };
        if args.contains(&"-t".to_owned()) {
            let key = Self::arg_after(args, "-f");
            std::fs::write(&key, "made-up private key file\n").unwrap();
            std::fs::write(format!("{key}.pub"), fake_pub_line(5, "stonewave-admin")).unwrap();
            return Ok(ok);
        }
        if args.contains(&"-y".to_owned()) {
            return Ok(KeygenRun {
                ok: self.unprotected,
            });
        }
        if args.contains(&"-s".to_owned()) {
            if self.refuse_to_sign {
                return Ok(KeygenRun { ok: false });
            }
            let key = Self::arg_after(args, "-s");
            let pubfile = args.last().unwrap();
            let admin_pub = std::fs::read_to_string(format!("{key}.pub")).unwrap();
            let blob = b64::decode(admin_pub.split_whitespace().nth(1).unwrap()).unwrap();
            let (a, b) = Self::arg_after(args, "-V")
                .split_once(':')
                .map(|(a, b)| (epoch_of(a), epoch_of(b)))
                .unwrap();
            let spec = fake::Spec {
                serial: self
                    .wrong_serial
                    .unwrap_or_else(|| Self::arg_after(args, "-z").parse().unwrap()),
                cert_type: 1,
                key_id: Self::arg_after(args, "-I"),
                principals: Self::arg_after(args, "-n")
                    .split(',')
                    .map(str::to_owned)
                    .collect(),
                valid_after: a,
                valid_before: self.wrong_window.map_or(b, |w| a + w),
                signer: 0,
                signer_blob: Some(blob),
                critical: Vec::new(),
                extensions: Vec::new(),
            };
            let cert = Path::new(pubfile).with_file_name("agent-cert.pub");
            std::fs::write(cert, fake::cert_line(&spec)).unwrap();
            return Ok(ok);
        }
        Ok(ok)
    }
}

fn acl() -> Acl<'static> {
    // the rights of a Windows folder go through `icacls`: a recording stand-in answers, so no test changes the rights of a real folder
    let exec: &'static crate::agent::exec::fake::Fake =
        Box::leak(Box::new(crate::agent::exec::fake::Fake::new(&[])));
    Acl {
        exec,
        user: "TESTPC\\tester",
    }
}

fn paths(t: &Tmp) -> Paths {
    Paths::new(t.path("stonewave-admin"))
}

/// A folder with an admin key (made by the fake) and an agent key file.
fn with_admin_key(t: &Tmp, kg: &FakeKeygen) -> (Paths, PathBuf) {
    let p = paths(t);
    init(kg, &p, &acl(), Lang::En).expect("init");
    let agent = t.path("agent.pub");
    std::fs::write(&agent, fake_pub_line(9, "agent-1")).unwrap();
    (p, agent)
}

fn request(agent: &Path, principals: &[&str]) -> SignRequest {
    SignRequest {
        agent_key: agent.to_path_buf(),
        principals: words(principals),
        valid_secs: DEFAULT_VALID_SECS,
        identity: "Sam".into(),
        out: None,
    }
}

// ------------------------------------------------------------------ the request

#[test]
fn a_duration_is_whole_seconds_minutes_or_hours_and_at_most_an_hour() {
    for (text, secs) in [
        ("15m", 900),
        ("1h", 3600),
        ("120s", 120),
        ("2m", 120),
        ("59m59s", 3599),
        ("30m30m", 3600),
        ("0h30m", 1800),
    ] {
        assert_eq!(parse_duration(text, Lang::En), Ok(secs), "{text}");
    }
    // the window starts a minute early, so a certificate of less than two minutes is refused with a sentence that says why
    for short in ["1s", "59s", "90s", "119s", "1m"] {
        let e = parse_duration(short, Lang::En).unwrap_err();
        assert!(
            e.contains("2 minutes at least") && e.contains("starts a minute"),
            "{short}: {e}"
        );
        assert!(
            parse_duration(short, Lang::De)
                .unwrap_err()
                .contains("mindestens 2 Minuten")
        );
    }
    for bad in [
        "",
        "0",
        "0s",
        "15",
        "m",
        "-5m",
        "1d",
        "1w",
        "1.5h",
        "1h1s",
        "61m",
        "2h",
        "3601s",
        "99999999999999999999s",
        "1 h",
        "15M",
    ] {
        let e = parse_duration(bad, Lang::En).unwrap_err();
        assert!(e.contains("--valid"), "{bad}: {e}");
    }
    // the cap is said in plain words
    assert!(
        parse_duration("2h", Lang::En)
            .unwrap_err()
            .contains("1 hour at most")
    );
    assert!(
        parse_duration("2h", Lang::De)
            .unwrap_err()
            .contains("höchstens 1 Stunde")
    );
    assert_eq!(MAX_VALID_SECS, 3600);
    assert_eq!(DEFAULT_VALID_SECS, 900);
    assert_eq!(MIN_VALID_SECS, 120);
}

#[test]
fn the_identity_is_cleaned_and_cut() {
    assert_eq!(clean_identity("Sam@Example Co"), "Sam@Example Co");
    assert_eq!(clean_identity("  Sam  "), "Sam");
    assert_eq!(clean_identity("Sam\n\"; rm -rf /"), "Sam___ rm -rf _");
    assert_eq!(clean_identity(&"a".repeat(100)).len(), 60);
    assert_eq!(clean_identity(""), "");
}

#[test]
fn principals_are_checked_against_the_allow_list_before_anything_else() {
    let ok = check_principals(
        &words(&[
            "sw.read",
            "sw.logs",
            "sw.read",
            "sw.restart@systemd:caddy.service",
        ]),
        Lang::En,
    )
    .unwrap();
    assert_eq!(
        ok,
        ["sw.read", "sw.logs", "sw.restart@systemd:caddy.service"]
    );
    for never in ["sw.elevate", "sw.shell"] {
        let e = check_principals(&words(&["sw.read", never]), Lang::En).unwrap_err();
        assert!(
            e.contains("never signed") && e.contains("Nothing was touched"),
            "{e}"
        );
    }
    for unknown in ["root", "sw.admin", "sw.restart", "sw.restart@a b", "*", ""] {
        let e = check_principals(&words(&[unknown]), Lang::En).unwrap_err();
        assert!(
            e.contains("not a right this program signs"),
            "{unknown}: {e}"
        );
    }
    assert!(check_principals(&[], Lang::En).is_err());
    let many: Vec<String> = (0..17).map(|i| format!("sw.restart@id{i}")).collect();
    assert!(
        check_principals(&many, Lang::En)
            .unwrap_err()
            .contains("at most 16")
    );
}

#[test]
fn elevate_and_shell_are_refused_before_the_key_is_touched() {
    let t = Tmp::new("never");
    let kg = FakeKeygen::new();
    let (p, agent) = with_admin_key(&t, &kg);
    kg.calls.borrow_mut().clear();
    let serial_before = std::fs::read_to_string(p.serial()).ok();
    for never in ["sw.elevate", "sw.shell", "sw.elevate@systemd:caddy.service"] {
        let f = sign(
            &kg,
            &p,
            NOW,
            &request(&agent, &["sw.read", never]),
            Lang::En,
        )
        .unwrap_err();
        assert_eq!(f.code, 2, "{never}");
        assert!(
            kg.calls().is_empty(),
            "ssh-keygen was not started for {never}"
        );
        assert!(!agent.with_file_name("agent-cert.pub").exists());
    }
    // no serial was used up, no folder left
    assert_eq!(std::fs::read_to_string(p.serial()).ok(), serial_before);
    assert!(
        std::fs::read_dir(&p.dir)
            .unwrap()
            .flatten()
            .all(|e| !e.file_name().to_string_lossy().starts_with("work-"))
    );
}

// ------------------------------------------------------------------ the serial number

#[test]
fn serial_numbers_only_go_up_and_are_kept_before_they_are_used() {
    let t = Tmp::new("serial");
    let p = paths(&t);
    std::fs::create_dir_all(&p.dir).unwrap();
    // the first one is the time in seconds: above any number a lost file could have had
    let a = next_serial(&p, NOW, Lang::En).unwrap();
    assert_eq!(a, NOW);
    assert_eq!(
        std::fs::read_to_string(p.serial()).unwrap(),
        format!("{NOW}\n")
    );
    // at the same second: one more, never the same
    assert_eq!(next_serial(&p, NOW, Lang::En).unwrap(), NOW + 1);
    assert_eq!(next_serial(&p, NOW, Lang::En).unwrap(), NOW + 2);
    // later: the time again, and never lower than the last
    assert_eq!(next_serial(&p, NOW + 100, Lang::En).unwrap(), NOW + 100);
    // a clock that went back does not bring a number back
    assert_eq!(next_serial(&p, NOW, Lang::En).unwrap(), NOW + 101);
    // the lock is gone, the file is private
    assert!(!p.lock().exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(p.serial()).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
}

#[test]
fn a_lost_serial_file_starts_above_every_earlier_number() {
    let t = Tmp::new("lost");
    let p = paths(&t);
    std::fs::create_dir_all(&p.dir).unwrap();
    let last = next_serial(&p, NOW, Lang::En).unwrap();
    std::fs::remove_file(p.serial()).unwrap();
    assert!(next_serial(&p, NOW + 5, Lang::En).unwrap() > last);
}

#[test]
fn a_damaged_serial_file_is_refused_not_reset() {
    let t = Tmp::new("damaged");
    let p = paths(&t);
    std::fs::create_dir_all(&p.dir).unwrap();
    std::fs::write(p.serial(), "not a number\n").unwrap();
    let f = next_serial(&p, NOW, Lang::En).unwrap_err();
    assert!(f.msg.contains("damaged"), "{}", f.msg);
    assert_eq!(
        std::fs::read_to_string(p.serial()).unwrap(),
        "not a number\n"
    );
}

#[test]
fn two_signs_at_once_cannot_take_the_same_number() {
    let t = Tmp::new("lock");
    let p = paths(&t);
    std::fs::create_dir_all(&p.dir).unwrap();
    // somebody holds the lock
    std::fs::write(p.lock(), "").unwrap();
    let f = next_serial(&p, NOW, Lang::En).unwrap_err();
    assert!(f.msg.contains("another"), "{}", f.msg);
    assert!(!p.serial().exists(), "no number was taken");
    // a lock left by a crash, a few minutes old, is taken over
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(300);
    std::fs::File::options()
        .write(true)
        .open(p.lock())
        .unwrap()
        .set_modified(old)
        .unwrap();
    assert!(next_serial(&p, NOW, Lang::En).is_ok());
    assert!(!p.lock().exists());
}

// ------------------------------------------------------------------ init

#[test]
fn init_makes_a_key_and_shows_only_the_public_half() {
    let t = Tmp::new("init");
    let kg = FakeKeygen::new();
    let p = paths(&t);
    let i = init(&kg, &p, &acl(), Lang::En).unwrap();
    assert!(i.public_key.starts_with("ssh-ed25519 "), "{}", i.public_key);
    assert!(ssh_cert::is_fingerprint(&i.fingerprint));
    assert_eq!(i.key_file, p.key());
    // the real key file is not in what init returns or prints
    let text = init_text(&i, Lang::En);
    assert!(!text.contains("made-up private key"), "{text}");
    assert!(
        text.contains("PUBLIC") && text.contains("sudo stonewave admin trust"),
        "{text}"
    );
    assert!(text.contains("honest limit"), "{text}");
    // ssh-keygen was started on the terminal, once to make the key and once (without a terminal) to see that a passphrase protects it
    let calls = kg.calls.borrow().clone();
    assert_eq!(calls.len(), 2);
    assert!(
        calls[0].1,
        "the key is made on the terminal, where the passphrase is asked"
    );
    assert!(!calls[1].1);
    // never a passphrase on a command line: no -N, and the only -P is the empty one that checks for a missing passphrase
    for (args, _) in &calls {
        assert!(!args.contains(&"-N".to_owned()), "{args:?}");
    }
    let check = &calls[1].0;
    let at = check.iter().position(|a| a == "-P").unwrap();
    assert_eq!(check[at + 1], "");
    assert!(!calls[0].0.contains(&"-P".to_owned()));
    // an ed25519 key with a made-up comment, in the folder of this tool
    assert!(calls[0].0.windows(2).any(|w| w == ["-t", "ed25519"]));
    assert!(p.dir.ends_with("stonewave-admin"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |f: &Path| std::fs::metadata(f).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&p.key()), 0o600);
        assert_eq!(mode(&p.public()), 0o644);
        assert_eq!(mode(&p.dir), 0o700);
    }
}

#[test]
fn init_never_overwrites_an_existing_key() {
    let t = Tmp::new("keep");
    let kg = FakeKeygen::new();
    let p = paths(&t);
    init(&kg, &p, &acl(), Lang::En).unwrap();
    let before = std::fs::read(p.key()).unwrap();
    kg.calls.borrow_mut().clear();
    for gone in [None, Some(p.public()), Some(p.key())] {
        // the key, only its public half, or only its private half is there
        if let Some(g) = gone {
            let keep = std::fs::read(&g).unwrap();
            std::fs::remove_file(&g).unwrap();
            let f = init(&kg, &p, &acl(), Lang::En).unwrap_err();
            assert!(f.msg.contains("never overwritten"), "{}", f.msg);
            std::fs::write(&g, keep).unwrap();
        } else {
            let f = init(&kg, &p, &acl(), Lang::En).unwrap_err();
            assert_eq!(f.code, 1);
            assert!(f.msg.contains("nothing was changed"), "{}", f.msg);
        }
    }
    assert!(kg.calls().is_empty(), "ssh-keygen was never started");
    assert_eq!(std::fs::read(p.key()).unwrap(), before);
}

#[test]
fn a_key_without_a_passphrase_is_removed_again() {
    let t = Tmp::new("nopass");
    let mut kg = FakeKeygen::new();
    kg.unprotected = true;
    let p = paths(&t);
    let f = init(&kg, &p, &acl(), Lang::En).unwrap_err();
    assert!(f.msg.contains("no passphrase"), "{}", f.msg);
    assert!(!p.key().exists() && !p.public().exists());
}

#[test]
fn without_ssh_keygen_init_and_sign_stop_with_exit_4() {
    let t = Tmp::new("nokeygen");
    let mut kg = FakeKeygen::new();
    kg.missing = true;
    let p = paths(&t);
    let f = init(&kg, &p, &acl(), Lang::En).unwrap_err();
    assert_eq!(f.code, 4);
    assert!(f.msg.contains("ssh-keygen is missing"), "{}", f.msg);
    assert!(!p.dir.exists(), "nothing was made");
    let agent = t.path("agent.pub");
    std::fs::write(&agent, fake_pub_line(9, "agent")).unwrap();
    let f = sign(&kg, &p, NOW, &request(&agent, &["sw.read"]), Lang::De).unwrap_err();
    assert_eq!(f.code, 4);
    assert!(f.msg.contains("ssh-keygen fehlt"), "{}", f.msg);
    assert!(kg.calls().is_empty());
}

#[test]
fn a_cancelled_key_leaves_nothing_behind() {
    struct Cancel;
    impl Keygen for Cancel {
        fn available(&self) -> bool {
            true
        }
        fn run(&self, _: &[String], _: bool) -> std::io::Result<KeygenRun> {
            Ok(KeygenRun::default())
        }
    }
    let t = Tmp::new("cancel");
    let p = paths(&t);
    assert!(init(&Cancel, &p, &acl(), Lang::En).is_err());
    assert!(!p.key().exists() && !p.public().exists());
}

// ------------------------------------------------------------------ sign

#[test]
fn sign_makes_a_certificate_next_to_the_agent_key_and_says_what_it_made() {
    let t = Tmp::new("sign");
    let kg = FakeKeygen::new();
    let (p, agent) = with_admin_key(&t, &kg);
    kg.calls.borrow_mut().clear();
    let mut req = request(&agent, &["sw.read", "sw.restart@systemd:caddy.service"]);
    req.valid_secs = 600;
    let s = sign(&kg, &p, NOW, &req, Lang::En).unwrap();
    assert_eq!(s.file, t.path("agent-cert.pub"));
    assert_eq!(s.serial, NOW);
    assert_eq!(
        s.principals,
        ["sw.read", "sw.restart@systemd:caddy.service"]
    );
    // the start is a minute early (clock skew); the length is what was asked for
    assert_eq!((s.valid_after, s.valid_before), (NOW - 60, NOW - 60 + 600));
    assert_eq!(s.key_id, "Sam serial=1800000000 at=2027-01-15T08:00:00Z");
    // what is on disk is the certificate, read back with the real parser
    let cert = ssh_cert::parse_cert_line(&std::fs::read_to_string(&s.file).unwrap()).unwrap();
    assert_eq!(cert.serial, s.serial);
    assert_eq!(cert.principals, s.principals);
    assert_eq!(cert.window(), 600);
    assert_eq!(cert.signer_fingerprint(), s.signer);
    assert_eq!(s.signer, fake::signer_fingerprint(5));
    assert_eq!(s.agent_key, fake::signer_fingerprint(9));
    // ssh-keygen: on the terminal (for the passphrase), UTC times, a serial, no extensions, and never a passphrase
    let calls = kg.calls.borrow().clone();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].1);
    let args = &calls[0].0;
    assert!(
        args.windows(2)
            .any(|w| w == ["-V", "20270115075900Z:20270115080900Z"]),
        "{args:?}"
    );
    assert!(args.windows(2).any(|w| w == ["-O", "clear"]), "{args:?}");
    assert!(
        args.windows(2)
            .any(|w| w == ["-n", "sw.read,sw.restart@systemd:caddy.service"])
    );
    assert!(!args.iter().any(|a| a == "-P" || a == "-N"), "{args:?}");
    // the person's folder only got the certificate; the work folder is gone
    assert!(
        std::fs::read_dir(&p.dir)
            .unwrap()
            .flatten()
            .all(|e| !e.file_name().to_string_lossy().starts_with("work-"))
    );
    let mut names: Vec<String> = std::fs::read_dir(&t.0)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, ["agent-cert.pub", "agent.pub", "stonewave-admin"]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&s.file).unwrap().permissions().mode() & 0o777,
            0o644
        );
    }
    // the next one has the next serial
    let again = sign(&kg, &p, NOW, &req, Lang::En).unwrap();
    assert_eq!(again.serial, NOW + 1);
}

#[test]
fn the_certificate_goes_where_the_person_says_and_never_over_a_key_file() {
    let t = Tmp::new("out");
    let kg = FakeKeygen::new();
    let (p, agent) = with_admin_key(&t, &kg);
    let mut req = request(&agent, &["sw.logs"]);
    req.out = Some(t.path("for-the-agent.cert"));
    let s = sign(&kg, &p, NOW, &req, Lang::En).unwrap();
    assert_eq!(s.file, t.path("for-the-agent.cert"));
    assert!(s.file.exists() && !t.path("agent-cert.pub").exists());
    for bad in [agent.clone(), p.key(), p.public(), t.0.clone()] {
        let mut req = request(&agent, &["sw.logs"]);
        req.out = Some(bad.clone());
        let before = std::fs::read(&agent).unwrap();
        assert!(
            sign(&kg, &p, NOW, &req, Lang::En).is_err(),
            "{}",
            bad.display()
        );
        assert_eq!(std::fs::read(&agent).unwrap(), before);
    }
}

#[test]
fn another_spelling_of_a_key_path_is_refused_as_the_certificate_file_too() {
    let t = Tmp::new("outspell");
    let kg = FakeKeygen::new();
    let (p, agent) = with_admin_key(&t, &kg);
    std::fs::create_dir_all(t.path("sub")).unwrap();
    let dir = t.0.clone();
    let spelled: Vec<PathBuf> = vec![
        dir.join(".").join("agent.pub"),
        dir.join("sub").join("..").join("agent.pub"),
        dir.join("stonewave-admin")
            .join(".")
            .join("admin_signing_key"),
        dir.join("sub")
            .join("..")
            .join("stonewave-admin")
            .join("admin_signing_key.pub"),
        dir.join("stonewave-admin").join("serial"),
        dir.join("stonewave-admin").join("a-new-file"),
    ];
    for bad in spelled {
        let mut req = request(&agent, &["sw.logs"]);
        req.out = Some(bad.clone());
        let before_key = std::fs::read(p.key()).unwrap();
        assert!(
            sign(&kg, &p, NOW, &req, Lang::En).is_err(),
            "{}",
            bad.display()
        );
        assert_eq!(std::fs::read(p.key()).unwrap(), before_key);
    }
    assert!(!dir.join("stonewave-admin").join("a-new-file").exists());
    // through a link
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(p.key(), t.path("link-to-key")).unwrap();
        let mut req = request(&agent, &["sw.logs"]);
        req.out = Some(t.path("link-to-key"));
        let before_key = std::fs::read(p.key()).unwrap();
        assert!(sign(&kg, &p, NOW, &req, Lang::En).is_err());
        assert_eq!(std::fs::read(p.key()).unwrap(), before_key);
    }
}

#[test]
fn a_sixty_minute_certificate_passes_the_verifier_and_one_second_more_cannot_be_made() {
    let t = Tmp::new("sixty");
    let kg = FakeKeygen::new();
    let (p, agent) = with_admin_key(&t, &kg);
    let mut req = request(&agent, &["sw.read"]);
    req.valid_secs = 3600;
    let s = sign(&kg, &p, NOW, &req, Lang::En).unwrap();
    assert_eq!(s.valid_before - s.valid_after, 3600);
    assert_eq!(s.valid_after, NOW - 60, "back-dated for clock skew");
    let auth = format!("publickey {}", std::fs::read_to_string(&s.file).unwrap());
    let policy = crate::agent_shell::CertPolicy {
        trusted_signers: Some(vec![s.signer.clone()]),
        revoked: Some(Vec::new()),
    };
    // the verifier looks at the window of the certificate itself: 3600 s passes (also at the start, a server clock 60 s behind is fine) ...
    for at in [NOW - 60, NOW, NOW + 3539] {
        assert_eq!(
            crate::agent_shell::check_certificate(&auth, at, &policy).verdict,
            Ok(()),
            "{at}"
        );
    }
    assert!(
        crate::agent_shell::check_certificate(&auth, NOW + 3540, &policy)
            .verdict
            .is_err()
    );
    // ... and 3601 s is not something `sign` makes; a certificate of that length is refused by the verifier
    req.valid_secs = 3601;
    assert_eq!(sign(&kg, &p, NOW, &req, Lang::En).unwrap_err().code, 2);
    let mut longer = ssh_cert::fake::Spec::new(NOW, &["sw.read"]);
    longer.valid_after = NOW - 60;
    longer.valid_before = NOW - 60 + 3601;
    let verdict = crate::agent_shell::check_certificate(
        &ssh_cert::fake::auth(&longer),
        NOW,
        &crate::agent_shell::CertPolicy {
            trusted_signers: Some(vec![ssh_cert::fake::signer_fingerprint(1)]),
            revoked: Some(Vec::new()),
        },
    );
    assert!(verdict.verdict.unwrap_err().contains("more than one hour"));
}

#[test]
fn a_validity_of_more_than_an_hour_is_refused_and_so_are_bad_keys() {
    let t = Tmp::new("refuse");
    let kg = FakeKeygen::new();
    let (p, agent) = with_admin_key(&t, &kg);
    kg.calls.borrow_mut().clear();
    for secs in [0, 1, 119, 3601, 86_400, u64::MAX] {
        let mut req = request(&agent, &["sw.read"]);
        req.valid_secs = secs;
        let f = sign(&kg, &p, NOW, &req, Lang::En).unwrap_err();
        assert_eq!(f.code, 2, "{secs}");
    }
    let mut req = request(&agent, &["sw.read"]);
    req.valid_secs = 3600;
    assert!(
        sign(&kg, &p, NOW, &req, Lang::En).is_ok(),
        "exactly one hour is fine"
    );
    kg.calls.borrow_mut().clear();
    // a private key, a certificate, another key type, a file with two keys, no file, an empty identity
    let private = t.path("private");
    std::fs::write(
        &private,
        "-----BEGIN OPENSSH PRIVATE KEY-----\nAAAA\n-----END OPENSSH PRIVATE KEY-----\n",
    )
    .unwrap();
    let cert = t.path("cert.pub");
    std::fs::write(&cert, fake::cert_line(&fake::Spec::new(NOW, &["sw.read"]))).unwrap();
    let rsa = t.path("rsa.pub");
    std::fs::write(&rsa, "ssh-rsa AAAAB3NzaC1yc2E x\n").unwrap();
    let two = t.path("two.pub");
    std::fs::write(
        &two,
        format!("{}{}", fake_pub_line(1, "a"), fake_pub_line(2, "b")),
    )
    .unwrap();
    let big = t.path("big.pub");
    std::fs::write(&big, vec![b'a'; 10_000]).unwrap();
    for (file, what) in [
        (private, "private key"),
        (cert, "not allowed"),
        (rsa, "not allowed"),
        (two, "more than one"),
        (big, "too big"),
        (t.path("missing.pub"), "cannot read"),
    ] {
        let f = sign(&kg, &p, NOW, &request(&file, &["sw.read"]), Lang::En).unwrap_err();
        assert_eq!(f.code, 2);
        assert!(f.msg.contains(what), "{what}: {}", f.msg);
        assert!(
            !f.msg.contains("AAAA"),
            "no key bytes in an error: {}",
            f.msg
        );
    }
    let mut req = request(&agent, &["sw.read"]);
    req.identity = "  ".into();
    assert!(sign(&kg, &p, NOW, &req, Lang::En).is_err());
    assert!(kg.calls().is_empty(), "no key was touched by any of these");
}

#[test]
fn without_an_admin_key_sign_says_to_run_init() {
    let t = Tmp::new("nokey");
    let kg = FakeKeygen::new();
    let agent = t.path("agent.pub");
    std::fs::write(&agent, fake_pub_line(9, "agent")).unwrap();
    let f = sign(
        &kg,
        &paths(&t),
        NOW,
        &request(&agent, &["sw.read"]),
        Lang::En,
    )
    .unwrap_err();
    assert!(f.msg.contains("admin init"), "{}", f.msg);
    assert!(kg.calls().is_empty());
}

#[test]
fn a_certificate_that_is_not_what_was_asked_for_is_thrown_away() {
    for (label, serial, window) in [("serial", Some(1), None), ("window", None, Some(7200))] {
        let t = Tmp::new(label);
        let mut kg = FakeKeygen::new();
        let (p, agent) = with_admin_key(&t, &kg);
        kg.wrong_serial = serial;
        kg.wrong_window = window;
        let f = sign(&kg, &p, NOW, &request(&agent, &["sw.read"]), Lang::En).unwrap_err();
        assert!(f.msg.contains("not what was asked"), "{label}: {}", f.msg);
        assert!(
            !t.path("agent-cert.pub").exists(),
            "{label}: nothing was delivered"
        );
        assert!(
            std::fs::read_dir(&p.dir)
                .unwrap()
                .flatten()
                .all(|e| !e.file_name().to_string_lossy().starts_with("work-"))
        );
    }
}

#[test]
fn a_wrong_passphrase_makes_no_certificate() {
    let t = Tmp::new("wrongpass");
    let mut kg = FakeKeygen::new();
    let (p, agent) = with_admin_key(&t, &kg);
    kg.refuse_to_sign = true;
    let f = sign(&kg, &p, NOW, &request(&agent, &["sw.read"]), Lang::En).unwrap_err();
    assert!(f.msg.contains("did not sign"), "{}", f.msg);
    assert!(!t.path("agent-cert.pub").exists());
    // the serial of the failed try is used up, never given twice
    kg.refuse_to_sign = false;
    assert_eq!(
        sign(&kg, &p, NOW, &request(&agent, &["sw.read"]), Lang::En)
            .unwrap()
            .serial,
        NOW + 1
    );
}

#[test]
fn the_json_of_sign_and_init_holds_no_secret() {
    let t = Tmp::new("json");
    let kg = FakeKeygen::new();
    let (p, agent) = with_admin_key(&t, &kg);
    let s = sign(&kg, &p, NOW, &request(&agent, &["sw.read"]), Lang::En).unwrap();
    let v = sign_json(&s);
    assert_eq!(v["schema"], SIGN_SCHEMA);
    assert_eq!(v["serial"], NOW);
    assert_eq!(v["valid_seconds"], 900);
    assert_eq!(v["valid_before_iso"], "2027-01-15T08:14:00Z");
    assert_eq!(v["principals"], serde_json::json!(["sw.read"]));
    let text = v.to_string();
    assert!(
        !text.contains("PRIVATE") && !text.contains("made-up private"),
        "{text}"
    );
    assert!(!text.contains('\n'));
    // only fingerprints of keys, never key bytes
    let blob = fake_pub_line(9, "")
        .split_whitespace()
        .nth(1)
        .unwrap()
        .to_owned();
    assert!(!text.contains(&blob));
    let i = init(
        &FakeKeygen::new(),
        &paths(&Tmp::new("json2")),
        &acl(),
        Lang::En,
    )
    .unwrap();
    let init_text = init_text(&i, Lang::De);
    assert!(!init_text.contains("made-up private"));
}

// ------------------------------------------------------------------ the command line

fn parsed(a: &[&str]) -> Result<Line, String> {
    parse(&words(a), Lang::En)
}

#[test]
fn the_command_line_is_read_strictly() {
    assert_eq!(
        parsed(&[
            "sign",
            "--key",
            "a.pub",
            "--principal",
            "sw.read",
            "--principal=sw.logs",
            "--valid",
            "1h",
            "--identity",
            "Sam",
            "--out",
            "c",
            "--json"
        ]),
        Ok(Line::Run(Parsed {
            cmd: Cmd::Sign {
                key: "a.pub".into(),
                principals: words(&["sw.read", "sw.logs"]),
                valid: Some("1h".into()),
                identity: Some("Sam".into()),
                out: Some("c".into()),
            },
            json: true,
            dry_run: false,
        }))
    );
    assert!(matches!(
        parsed(&["init"]),
        Ok(Line::Run(Parsed { cmd: Cmd::Init, .. }))
    ));
    assert!(matches!(
        parsed(&["list", "--json"]),
        Ok(Line::Run(Parsed {
            cmd: Cmd::List,
            json: true,
            ..
        }))
    ));
    match parsed(&["trust", "a.pub", "--dry-run"]) {
        Ok(Line::Run(p)) => {
            assert_eq!(
                p.cmd,
                Cmd::Trust {
                    file: "a.pub".into()
                }
            );
            assert!(p.dry_run);
        }
        other => panic!("{other:?}"),
    }
    match parsed(&["revoke-cert", "17", "--key", "SHA256:abc", "--dry-run"]) {
        Ok(Line::Run(p)) => {
            assert_eq!(
                p.cmd,
                Cmd::RevokeCert {
                    serial: "17".into(),
                    key: "SHA256:abc".into()
                }
            );
            assert!(p.dry_run);
        }
        other => panic!("{other:?}"),
    }
    for bad in [
        &["sign"][..],
        &["sign", "--key"],
        &["sign", "--key", "a.pub", "extra"],
        &["sign", "--key", "a.pub", "--bogus"],
        &["sign", "--key", "a.pub", "--dry-run"],
        &["init", "--dry-run"],
        &["init", "--key", "x"],
        &["init", "extra"],
        &["trust"],
        &["trust", "a", "b"],
        &["trust", "a", "--valid", "1h"],
        &["untrust"],
        &["list", "extra"],
        &["revoke-cert", "5"],
        &["revoke-cert", "--key", "SHA256:x"],
        &["nope"],
    ] {
        assert!(parsed(bad).is_err(), "{bad:?}");
    }
    // help, in all the ways
    for h in [
        &[][..],
        &["--help"],
        &["help"],
        &["-h"],
        &["sign", "--help"],
        &["trust", "-h"],
    ] {
        assert!(matches!(parsed(h), Ok(Line::Help(_))), "{h:?}");
    }
    assert_eq!(parsed(&["help", "sign"]), Ok(Line::Help(Some("sign"))));
    assert_eq!(
        parsed(&["revoke-cert", "--help"]),
        Ok(Line::Help(Some("revoke-cert")))
    );
    // there is no way to give a larger limit: the options are the whole list
    assert!(parsed(&["sign", "--key", "a", "--max-valid", "1d"]).is_err());
}

#[test]
fn every_part_has_a_help_with_its_options_in_both_languages() {
    for sub in SUBS {
        for lang in [Lang::De, Lang::En] {
            let h = help_text(Some(sub), lang);
            assert!(h.contains(&format!("stonewave admin {sub}")), "{sub}: {h}");
            assert!(
                h.starts_with(lang.pick("Aufruf:", "Usage:")),
                "{sub} {lang:?}"
            );
        }
    }
    for flag in [
        "--key",
        "--principal",
        "--valid",
        "--identity",
        "--out",
        "--json",
    ] {
        assert!(help_text(Some("sign"), Lang::En).contains(flag), "{flag}");
        assert!(help_text(Some("sign"), Lang::De).contains(flag), "{flag}");
    }
    for sub in ["trust", "untrust", "revoke-cert"] {
        assert!(
            help_text(Some(sub), Lang::En).contains("--dry-run"),
            "{sub}"
        );
    }
    for lang in [Lang::De, Lang::En] {
        let h = help_text(None, lang);
        for sub in SUBS {
            assert!(h.contains(&format!("  {sub}")), "{sub}");
        }
        assert!(h.contains("sw.elevate") || h.contains("1 hour") || h.contains("1 Stunde"));
    }
}

// ------------------------------------------------------------------ the server commands

fn root_server() -> setup::fake::Fake {
    let f = setup::fake::Fake::new();
    f.set_file(setup::AUDIT, "", 0o640, "stonewave-agent", "stonewave");
    f
}

fn run_cmd(a: &[&str], os: &Os, sys: &dyn Sys, files: &[(&str, String)]) -> (u8, String, String) {
    let Ok(Line::Run(p)) = parsed(a) else {
        panic!("{a:?}")
    };
    let read = |path: &str| {
        files
            .iter()
            .find(|(n, _)| *n == path)
            .map(|(_, t)| t.clone())
            .ok_or_else(|| format!("no such file {path}"))
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = run_server(&p, os, sys, &read, Lang::En, NOW, &mut out, &mut err);
    (
        code,
        String::from_utf8(out).unwrap(),
        String::from_utf8(err).unwrap(),
    )
}

#[test]
fn the_server_commands_walk_trust_list_revoke_untrust() {
    let f = root_server();
    let key = fake_pub_line(3, "Sam admin");
    let fp = fake::signer_fingerprint(3);
    let files = [("sam.pub", key.clone())];
    let (code, out, err) = run_cmd(&["trust", "sam.pub", "--json"], &Os::Linux, &f, &files);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    let v: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["schema"], "stonewave.admin_trust/1");
    assert_eq!(v["result"], "trusted");
    assert_eq!(v["fingerprint"], fp);
    let (code, out, _) = run_cmd(&["list", "--json"], &Os::Linux, &f, &[]);
    assert_eq!(code, 0);
    let v: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["keys"][0]["fingerprint"], fp);
    let (code, out, _) = run_cmd(
        &["revoke-cert", "5", "--key", &fp, "--json"],
        &Os::Linux,
        &f,
        &[],
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(out.trim()).unwrap()["result"],
        "revoked"
    );
    let (_, out, _) = run_cmd(&["list"], &Os::Linux, &f, &[]);
    assert!(
        out.contains(&fp) && out.contains("Revoked certificates") && out.contains("  5  "),
        "{out}"
    );
    // untrust by file, a second time: the key is not there any more
    let (code, out, _) = run_cmd(&["untrust", "sam.pub"], &Os::Linux, &f, &files);
    assert_eq!(code, 0);
    assert!(out.contains("no longer in the trust list"), "{out}");
    let (code, _, err) = run_cmd(&["untrust", &fp], &Os::Linux, &f, &[]);
    assert_eq!(code, 1);
    assert!(err.contains("not in the trust list"), "{err}");
    let (_, out, _) = run_cmd(&["list", "--json"], &Os::Linux, &f, &[]);
    let v: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert!(v["keys"].as_array().unwrap().is_empty());
}

#[test]
fn a_dry_run_through_the_command_changes_nothing() {
    let f = root_server();
    let files = [("sam.pub", fake_pub_line(3, "Sam admin"))];
    let (code, out, _) = run_cmd(&["trust", "sam.pub", "--dry-run"], &Os::Linux, &f, &files);
    assert_eq!(code, 0);
    assert!(out.contains("Dry run"), "{out}");
    assert!(f.file(setup::TRUST).is_none());
    assert_eq!(f.file(setup::AUDIT).unwrap(), "");
}

#[test]
fn the_server_commands_are_for_a_linux_server_and_root() {
    let f = root_server();
    let files = [("sam.pub", fake_pub_line(3, "Sam admin"))];
    for os in [Os::Windows, Os::Mac] {
        for a in [
            &["trust", "sam.pub"][..],
            &["list"],
            &["untrust", "sam.pub"],
            &["revoke-cert", "1", "--key", "SHA256:x"],
        ] {
            let (code, out, _) = run_cmd(a, &os, &f, &files);
            assert_eq!(code, 4, "{a:?} on {}", os.name());
            assert!(!out.is_empty());
            let (code, out, _) = run_cmd(&[a, &["--json"]].concat(), &os, &f, &files);
            assert_eq!(code, 4);
            let v: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
            assert_eq!(v["applicable"], false);
            assert!(
                v["schema"]
                    .as_str()
                    .unwrap()
                    .starts_with("stonewave.admin_")
            );
        }
    }
    assert!(f.file(setup::TRUST).is_none());
    // not root
    let mut user = root_server();
    user.euid = 1000;
    let (code, _, err) = run_cmd(&["trust", "sam.pub"], &Os::Linux, &user, &files);
    assert_eq!(code, 4);
    assert!(err.contains("needs root"), "{err}");
    assert!(user.file(setup::TRUST).is_none());
    // the same on the two parts that run on the PC: every system
    assert!(runs_on(&Os::Windows, &words(&["init"])));
    assert!(runs_on(&Os::Mac, &words(&["sign", "--key", "x"])));
    assert!(!runs_on(&Os::Windows, &words(&["trust", "x"])));
    assert!(runs_on(&Os::Linux, &words(&["trust", "x"])));
}

#[test]
fn bad_input_to_a_server_command_is_an_error_not_a_change() {
    let f = root_server();
    let priv_key =
        "-----BEGIN OPENSSH PRIVATE KEY-----\nAAAA\n-----END OPENSSH PRIVATE KEY-----\n".to_owned();
    let files = [
        ("private", priv_key),
        (
            "two",
            format!("{}{}", fake_pub_line(1, "a"), fake_pub_line(2, "b")),
        ),
    ];
    for (args, what) in [
        (&["trust", "private"][..], "private key"),
        (&["trust", "two"], "more than one"),
        (&["trust", "missing"], "no such file"),
        (&["revoke-cert", "abc", "--key", "SHA256:x"], "not a serial"),
        (
            &[
                "revoke-cert",
                "0",
                "--key",
                "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            ],
            "serial 0",
        ),
        (&["revoke-cert", "3", "--key", "nope"], "fingerprint"),
    ] {
        let (code, out, err) = run_cmd(args, &Os::Linux, &f, &files);
        assert_eq!(code, 1, "{args:?}: {out}");
        assert!(err.contains(what), "{args:?}: {err}");
        assert!(!err.contains("AAAA\n"), "no key bytes: {err}");
    }
    assert!(f.file(setup::TRUST).is_none());
    assert!(f.file(setup::REVOKED_SERIALS).is_none());
}

// ------------------------------------------------------------------ the real ssh-keygen

/// A real `ssh-keygen` for the tests only: it adds the passphrase of the *test* key to the arguments (the program itself never does that).
struct RealForTests {
    passphrase: &'static str,
}

impl Keygen for RealForTests {
    fn available(&self) -> bool {
        SystemKeygen.available()
    }

    fn run(&self, args: &[String], terminal: bool) -> std::io::Result<KeygenRun> {
        let mut a = args.to_vec();
        if terminal {
            // the terminal call asks for a passphrase: the test answers it on the command line, with a throw-away test value
            let at = a.len() - 1;
            if a.contains(&"-s".to_owned()) {
                a.splice(at..at, ["-P".to_owned(), self.passphrase.to_owned()]);
            } else {
                a.splice(1..1, ["-N".to_owned(), self.passphrase.to_owned()]);
            }
        }
        SystemKeygen.run(&a, false)
    }
}

fn real_keygen_here() -> bool {
    if SystemKeygen.available() {
        true
    } else {
        eprintln!("skipped: no ssh-keygen on this machine");
        false
    }
}

/// An agent key pair made in the temp folder (no passphrase: it is a test key).
fn real_agent_key(t: &Tmp) -> PathBuf {
    let key = t.path("agent");
    let o = std::process::Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-C", "agent-1", "-f"])
        .arg(&key)
        .output()
        .unwrap();
    assert!(o.status.success());
    t.path("agent.pub")
}

fn keygen_l(cert: &Path) -> String {
    let o = std::process::Command::new("ssh-keygen")
        .arg("-L")
        .arg("-f")
        .arg(cert)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).replace('\r', "")
}

#[test]
fn a_real_ssh_keygen_makes_the_key_and_the_certificate_we_asked_for() {
    if !real_keygen_here() {
        return;
    }
    let t = Tmp::new("real");
    let kg = RealForTests {
        passphrase: "test-only-passphrase",
    };
    let p = paths(&t);
    let i = init(&kg, &p, &acl(), Lang::En).expect("init with a real ssh-keygen");
    assert!(i.public_key.starts_with("ssh-ed25519 "));
    // the fingerprint is the one ssh-keygen shows for the public file
    let l = std::process::Command::new("ssh-keygen")
        .arg("-lf")
        .arg(p.public())
        .output()
        .unwrap();
    let shown = String::from_utf8_lossy(&l.stdout).into_owned();
    assert_eq!(
        shown.split_whitespace().nth(1),
        Some(i.fingerprint.as_str()),
        "{shown}"
    );
    // the private key is protected: it does not open with an empty passphrase
    let y = std::process::Command::new("ssh-keygen")
        .args(["-y", "-P", "", "-f"])
        .arg(p.key())
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(!y.status.success());

    let agent = real_agent_key(&t);
    let req = SignRequest {
        agent_key: agent.clone(),
        principals: words(&["sw.read", "sw.logs", "sw.restart@systemd:caddy.service"]),
        valid_secs: 900,
        identity: "Sam@Example Co".into(),
        out: Some(t.path("out").join("agent-cert.pub")),
    };
    std::fs::create_dir_all(t.path("out")).unwrap();
    let now = crate::daemon::now_secs();
    let s = sign(&kg, &p, now, &req, Lang::En).expect("sign with a real ssh-keygen");
    assert_eq!(s.serial, now);
    // `ssh-keygen -L` says the same: principals, serial, key id, window, signer, no extensions
    let l = keygen_l(&s.file);
    assert!(l.contains("user certificate"), "{l}");
    assert!(l.contains(&format!("Serial: {}", s.serial)), "{l}");
    assert!(
        l.contains(&format!("Key ID: \"Sam@Example Co serial={} at=", s.serial)),
        "{l}"
    );
    for principal in ["sw.read", "sw.logs", "sw.restart@systemd:caddy.service"] {
        assert!(l.lines().any(|x| x.trim() == principal), "{principal}: {l}");
    }
    assert!(!l.contains("sw.elevate") && !l.contains("sw.shell"));
    assert!(
        l.contains(&format!("Signing CA: ED25519 {}", i.fingerprint)),
        "{l}"
    );
    assert!(
        l.contains("Extensions: (none)") && l.contains("Critical Options: (none)"),
        "{l}"
    );
    let valid = l.lines().find(|x| x.trim().starts_with("Valid:")).unwrap();
    let times: Vec<&str> = valid
        .split_whitespace()
        .filter(|w| w.contains('T'))
        .collect();
    let (from, to) = (
        epoch_of(&times[0].replace(['-', ':', 'T'], "")),
        epoch_of(&times[1].replace(['-', ':', 'T'], "")),
    );
    assert_eq!(to - from, 900, "{valid}");
    // the certificate of ours read by the parser of the agent shell, and judged by its gate: trusted signer, valid now
    let auth = format!("publickey {}", std::fs::read_to_string(&s.file).unwrap());
    let policy = crate::agent_shell::CertPolicy {
        trusted_signers: Some(vec![i.fingerprint.clone()]),
        revoked: Some(Vec::new()),
    };
    let verdict = crate::agent_shell::check_certificate(&auth, now + 1, &policy);
    assert_eq!(verdict.verdict, Ok(()));
    assert_eq!(verdict.cert.unwrap().signer_fingerprint(), i.fingerprint);
    // and the same certificate is refused when the signer is not trusted, after it ended, or when it is revoked
    let other = crate::agent_shell::CertPolicy {
        trusted_signers: Some(vec![fake::signer_fingerprint(1)]),
        revoked: Some(Vec::new()),
    };
    assert!(
        crate::agent_shell::check_certificate(&auth, now + 1, &other)
            .verdict
            .is_err()
    );
    assert!(
        crate::agent_shell::check_certificate(&auth, now + 901, &policy)
            .verdict
            .is_err()
    );
    let revoked = crate::agent_shell::CertPolicy {
        trusted_signers: policy.trusted_signers.clone(),
        revoked: Some(vec![(s.serial, i.fingerprint.clone())]),
    };
    assert!(
        crate::agent_shell::check_certificate(&auth, now + 1, &revoked)
            .verdict
            .is_err()
    );
    // no private bytes anywhere in what was written next to the agent key
    let cert_text = std::fs::read_to_string(&s.file).unwrap();
    assert!(!cert_text.contains("PRIVATE"));
}

/// Prints what a person would see, for the description of a change: `cargo test -- --ignored --nocapture a_transcript`. Public data only, in a
/// temp folder, with a throw-away test passphrase that the test (never the program) hands to `ssh-keygen`.
#[test]
#[ignore = "prints a transcript for a pull request; run by hand"]
fn a_transcript_of_init_sign_and_ssh_keygen_l() {
    if !real_keygen_here() {
        return;
    }
    let t = Tmp::new("transcript");
    let kg = RealForTests {
        passphrase: "test-only-passphrase",
    };
    let p = paths(&t);
    let i = init(&kg, &p, &acl(), Lang::En).unwrap();
    println!("$ stonewave admin init");
    print!(
        "{}",
        init_text(&i, Lang::En).replace(&t.0.to_string_lossy().to_string(), "<temp>")
    );
    let agent = real_agent_key(&t);
    let req = SignRequest {
        agent_key: agent,
        principals: words(&["sw.logs", "sw.restart@systemd:caddy.service"]),
        valid_secs: 900,
        identity: "Sam@Example Co".into(),
        out: None,
    };
    let s = sign(&kg, &p, crate::daemon::now_secs(), &req, Lang::En).unwrap();
    println!("
$ stonewave admin sign --key agent.pub --principal sw.logs --principal sw.restart@systemd:caddy.service --identity \"Sam@Example Co\"");
    print!(
        "{}",
        sign_text(&s, Lang::En).replace(&t.0.to_string_lossy().to_string(), "<temp>")
    );
    println!(
        "
$ ssh-keygen -L -f agent-cert.pub"
    );
    print!(
        "{}",
        keygen_l(&s.file).replace(&t.0.to_string_lossy().to_string(), "<temp>")
    );
}

/// `ssh-keygen` with these arguments, in a temp folder of a test; the output is returned and nothing is printed.
fn keygen_run(args: &[&str]) -> std::process::Output {
    let o = std::process::Command::new("ssh-keygen")
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    o
}

#[test]
fn a_certificate_with_options_and_an_extension_signed_by_a_real_ecdsa_p256_key_is_judged_by_the_agent_shell()
 {
    if !real_keygen_here() {
        return;
    }
    let t = Tmp::new("ecdsa");
    let ca = t.path("ca");
    keygen_run(&[
        "-q",
        "-t",
        "ecdsa",
        "-b",
        "256",
        "-N",
        "",
        "-C",
        "test-ca",
        "-f",
        ca.to_str().unwrap(),
    ]);
    let ca_pub_text = std::fs::read_to_string(t.path("ca.pub")).unwrap();
    assert!(
        ca_pub_text.starts_with("ecdsa-sha2-nistp256 "),
        "an ECDSA P-256 key"
    );
    let agent_pub = real_agent_key(&t);
    let fp_shown =
        String::from_utf8_lossy(&keygen_run(&["-lf", t.path("ca.pub").to_str().unwrap()]).stdout)
            .split_whitespace()
            .nth(1)
            .unwrap()
            .to_owned();
    let now = crate::daemon::now_secs();

    // one certificate per call, each in a folder of its own (ssh-keygen writes `<name>-cert.pub` next to the key it signs)
    let n = std::cell::Cell::new(0);
    let issue = |valid: u64, principals: &str| -> String {
        n.set(n.get() + 1);
        let dir = t.path(&format!("issue-{}", n.get()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::copy(&agent_pub, dir.join("agent.pub")).unwrap();
        let start = ssh_cert::keygen_time(now - 10);
        let end = ssh_cert::keygen_time(now - 10 + valid);
        keygen_run(&[
            "-q",
            "-s",
            ca.to_str().unwrap(),
            "-I",
            "example-grant-7:by=sam:agent=agent-1",
            "-n",
            principals,
            "-z",
            "41",
            "-V",
            &format!("{start}Z:{end}Z"),
            "-O",
            "clear",
            "-O",
            "force-command=agent-shell",
            "-O",
            "source-address=127.0.0.1",
            "-O",
            "extension:example-ext@example.com=server-1",
            dir.join("agent.pub").to_str().unwrap(),
        ]);
        std::fs::read_to_string(dir.join("agent-cert.pub")).unwrap()
    };
    let good_principals = "sw.read,sw.logs,sw.health,sw.restart@systemd:caddy.service,sw.deploy@systemd:caddy.service";
    let line = issue(3600, good_principals);
    let cert = ssh_cert::parse_cert_line(&line).expect("the parser reads it");
    assert_eq!(cert.serial, 41);
    assert_eq!(cert.key_id, "example-grant-7:by=sam:agent=agent-1");
    assert_eq!(cert.window(), 3600);
    assert_eq!(
        cert.signer_fingerprint(),
        fp_shown,
        "an ECDSA signer is named like ssh-keygen -l names it"
    );
    assert_eq!(cert.critical_options, ["force-command", "source-address"]);
    assert_eq!(cert.extensions, ["example-ext@example.com"]);
    assert_eq!(cert.unknown_critical_option(), None);
    // the real thing says the same
    let l = keygen_l(&{
        let p = t.path("good-cert.pub");
        std::fs::write(&p, &line).unwrap();
        p
    });
    for need in [
        "force-command agent-shell",
        "source-address 127.0.0.1",
        "example-ext@example.com",
        "example-grant-7:by=sam:agent=agent-1",
        "Signing CA: ECDSA",
    ] {
        assert!(l.contains(need), "{need}: {l}");
    }

    // the trust list the server reads (the .pub file as it stands in the list) and the judgment of the agent shell
    let trusted = crate::agent_shell::trusted_fingerprints(&ca_pub_text);
    assert_eq!(trusted, std::slice::from_ref(&fp_shown));
    let policy = crate::agent_shell::CertPolicy {
        trusted_signers: Some(trusted),
        revoked: Some(Vec::new()),
    };
    let judge = |line: &str, policy: &crate::agent_shell::CertPolicy| {
        crate::agent_shell::check_certificate(&format!("publickey {line}"), now, policy).verdict
    };
    assert_eq!(
        judge(&line, &policy),
        Ok(()),
        "trusted CA, allowed principals, an hour, force-command and source-address"
    );
    // not trusted
    let other = crate::agent_shell::CertPolicy {
        trusted_signers: Some(vec![fake::signer_fingerprint(1)]),
        revoked: Some(Vec::new()),
    };
    assert!(judge(&line, &other).unwrap_err().contains("does not trust"));
    // longer than an hour
    assert!(
        judge(&issue(3601, good_principals), &policy)
            .unwrap_err()
            .contains("more than one hour")
    );
    // a right that never exists here
    for never in ["sw.elevate", "sw.shell"] {
        let e = judge(&issue(300, &format!("sw.read,{never}")), &policy).unwrap_err();
        assert!(e.contains(never), "{e}");
    }
    // a signer that was trusted and is not any more
    let revoked = crate::agent_shell::CertPolicy {
        trusted_signers: policy.trusted_signers.clone(),
        revoked: Some(vec![(41, fp_shown.clone())]),
    };
    assert!(judge(&line, &revoked).unwrap_err().contains("revoked"));

    // `admin trust` and `admin list` take the P-256 key line, and refuse every other type with a message that says what is allowed
    let f = root_server();
    let files = [("ca.pub", ca_pub_text.clone())];
    let (code, out, err) = run_cmd(&["trust", "ca.pub", "--json"], &Os::Linux, &f, &files);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    let v: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["fingerprint"], fp_shown.as_str());
    let (_, out, _) = run_cmd(&["list", "--json"], &Os::Linux, &f, &[]);
    let v: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["keys"][0]["type"], "ecdsa-sha2-nistp256");
    assert_eq!(v["keys"][0]["fingerprint"], fp_shown.as_str());
    for (kind, bits) in [("rsa", "2048"), ("ecdsa", "384")] {
        let key = t.path(&format!("other-{kind}"));
        keygen_run(&[
            "-q",
            "-t",
            kind,
            "-b",
            bits,
            "-N",
            "",
            "-f",
            key.to_str().unwrap(),
        ]);
        let text = std::fs::read_to_string(format!("{}.pub", key.display())).unwrap();
        let (code, _, err) = run_cmd(
            &["trust", "other.pub"],
            &Os::Linux,
            &f,
            &[("other.pub", text)],
        );
        assert_eq!(code, 1, "{kind}");
        assert!(
            err.contains("not allowed")
                && err.contains("ecdsa-sha2-nistp256")
                && err.contains("ssh-ed25519"),
            "{kind}: {err}"
        );
    }
}

#[test]
fn a_real_ssh_keygen_makes_the_unprotected_key_go_away() {
    if !real_keygen_here() {
        return;
    }
    let t = Tmp::new("realnopass");
    // the test answers the passphrase question with an empty passphrase: init must notice and remove the key
    let kg = RealForTests { passphrase: "" };
    let p = paths(&t);
    let f = init(&kg, &p, &acl(), Lang::En).unwrap_err();
    assert!(f.msg.contains("no passphrase"), "{}", f.msg);
    assert!(!p.key().exists() && !p.public().exists());
}

#[test]
fn a_real_ssh_keygen_refuses_a_wrong_passphrase_and_no_certificate_appears() {
    if !real_keygen_here() {
        return;
    }
    let t = Tmp::new("realwrong");
    let p = paths(&t);
    init(
        &RealForTests {
            passphrase: "right-test-passphrase",
        },
        &p,
        &acl(),
        Lang::En,
    )
    .unwrap();
    let agent = real_agent_key(&t);
    let f = sign(
        &RealForTests {
            passphrase: "wrong-test-passphrase",
        },
        &p,
        NOW,
        &request(&agent, &["sw.read"]),
        Lang::En,
    )
    .unwrap_err();
    assert!(f.msg.contains("did not sign"), "{}", f.msg);
    assert!(!t.path("agent-cert.pub").exists());
}
