//! `stonewave update [--check] [--json]`: brings this program to the newest release, with the checks of the installers.
//!
//! The checks are the installers' (`install/cli/install.sh.in`, `install/cli/install.ps1.in`), not new ones:
//! * the manifest is read as the installers read it (same format line, same patterns for version, commit, checksum, size and file name);
//! * size and SHA-256 of the download must equal the manifest;
//! * Windows: Windows' own verdict on the Authenticode signature, the exact subject and the pinned issuing authority between the signing
//!   certificate and the root. That is not rewritten here: the installer's own PowerShell functions are taken out of the template at build
//!   time (as `scripts/check-windows-signature.ps1` does) and run by PowerShell 5.1, so there is one check and no copy that can drift;
//! * macOS: `codesign --verify --strict -R=<our requirement>` and `codesign -dv`, with the Team ID pinned;
//! * Linux: SHA-256 over HTTPS only (there is no signature on Linux builds);
//! * the downloaded program runs once with `--version` and must say what the manifest says; only then it takes the place of this one;
//! * never to an older version; every refusal of `stonewave update` ends with "Nichts wurde installiert.": one fixed closing sentence, German in both
//!   languages.
//!
//! The text for people is German unless `--lang en` is given; the JSON (`--check --json`) is the same in both: its `error` is the German
//! sentence, so a check with `--json` always reads its errors in German.
//!
//! On a server install (root, or `/usr/local/bin`) only `--check` works: replacing stays with `install.sh`.
//!
//! Exit codes: 0 = checked and up to date (or installed); 1 = `--check` found a newer release; 2 = wrong command line; 3 = it could not
//! be checked, or the update was refused (`docs/json.md`).
//!
//! The address is fixed. For the tests only, `STONEWAVE_UPDATE_TEST_DIR` reads the same layout (`latest/manifest.txt`,
//! `<version>/<file>`) from a folder instead of the internet; every check stays on. It is not in the help on purpose.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use sha2::{Digest, Sha256};

use crate::lang::Lang;

/// The address of the public folder: the same as in the installers.
const BASE: &str = "https://stonewavetech.com/cli";

/// The Apple team that signs the macOS build (as in the macOS installer, which gets it when the release is made; the value is public,
/// see `docs/release.md`). A build can set another one with `STONEWAVE_MAC_TEAM_ID`.
const MAC_TEAM_ID: &str = match option_env!("STONEWAVE_MAC_TEAM_ID") {
    Some(t) => t,
    None => "TV5R62BGRZ",
};

/// The thumbprint(s) of the Microsoft authority that issues the Windows signing certificates (comma separated; "Microsoft ID Verified Code
/// Signing PCA 2021"), as pinned in the Windows installer. A build can set others with `STONEWAVE_WIN_CA_THUMBPRINTS`.
const WIN_CA_THUMBPRINTS: &str = match option_env!("STONEWAVE_WIN_CA_THUMBPRINTS") {
    Some(t) => t,
    None => "8E750F459DAF9A79D6370DB747AD2226866AD818",
};

/// The installer's text; the part between its two marker lines holds the signature functions.
const WINDOWS_INSTALLER: &str = include_str!("../install/cli/install.ps1.in");

const EXIT_NEWER: u8 = 1;
const EXIT_REFUSED: u8 = 3;
/// The last sentence of every refusal of `stonewave update`: one fixed closing sentence that a person or a script can rely on. It stays
/// German in both languages on purpose. The tests of `update` and the help pin it.
const REFUSED_END: &str = "Nichts wurde installiert.";

/// The help in German, the language of the program unless `--lang en` is given. Same options and exit codes as [`HELP_EN`].
const HELP_DE: &str = "\
Aufruf: stonewave update [--check] [--json]

Bringt dieses Programm auf die neueste Version, mit denselben Prüfungen wie die Installer
(Größe und SHA-256 aus dem Manifest; Windows: die Authenticode-Signatur der Firma;
macOS: die Developer ID des Teams der Firma; Linux: nur SHA-256 über HTTPS).
Es installiert nie eine ältere Version, und jede Ablehnung endet mit \"Nichts wurde installiert.\".
Bei einer Server-Installation (root, /usr/local/bin) geht nur --check: Dort ersetzt install.sh das Programm.

Optionen:
  --check   nur nachsehen: \"aktuell\" oder \"neu: x.y.z\"; nichts wird geladen oder geändert
  --json    mit --check: ein JSON-Objekt (Schema stonewave.update/1)
  --yes     mit --no-input: ja sagen (ohne --no-input fragt `update` nie; das Menü fragt vorher)
  --lang <de|en>  die Sprache der Texte (Standard: de); JSON ändert sich nicht
  -h, --help  Diese Hilfe

Exit-Codes: 0 aktuell (oder aktualisiert), 1 --check hat eine neuere Version gefunden, 2 falscher Aufruf,
3 nicht prüfbar, oder das Update wurde abgelehnt (nichts wurde installiert).
";

const HELP_EN: &str = "\
Usage: stonewave update [--check] [--json]

Brings this program to the newest release, with the same checks as the installers
(size and SHA-256 from the manifest; Windows: the Authenticode signature of the company;
macOS: the Developer ID of the company's team; Linux: SHA-256 over HTTPS only).
It never installs an older version, and every refusal ends with \"Nichts wurde installiert.\" (one fixed closing sentence, German in both languages).
On a server install (root, /usr/local/bin) only --check works: install.sh replaces there.

Options:
  --check   only look: \"up to date\" or \"new: x.y.z\", nothing is downloaded or changed
  --json    with --check: one JSON object (schema stonewave.update/1)
  --yes     with --no-input: say yes (without --no-input `update` never asks; the menu asks first)
  --lang <de|en>  the language of the text (default: de); JSON does not change
  -h, --help  This help

Exit codes: 0 up to date (or updated), 1 --check found a newer release, 2 wrong command line,
3 could not check, or the update was refused (nothing was installed).
";

// ------------------------------------------------------------------ the manifest

#[derive(Debug, Clone, PartialEq, Eq)]
struct Manifest {
    version: String,
    commit: String,
    file: String,
    sha: String,
    size: u64,
}

fn is_semver(s: &str) -> bool {
    let parts: Vec<&str> = s.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

fn is_hex(s: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&s.len()) && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Read as the installers read it: what came from outside must look exactly like what is expected before it is used in a path or a command.
fn parse_manifest(text: &str, target: &str, lang: Lang) -> Result<Manifest, String> {
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() < 3 || lines[0].trim() != "stonewave-manifest 1" {
        return Err(lang
            .pick(
                "das Manifest hat ein Format, das dieses Programm nicht kennt",
                "the manifest has a format this program does not know",
            )
            .into());
    }
    let (mut version, mut commit) = (String::new(), String::new());
    let mut file: Option<(String, String, String)> = None;
    for line in &lines {
        let w: Vec<&str> = line.split_whitespace().collect();
        match w.as_slice() {
            ["version", v, ..] => version = (*v).to_owned(),
            ["commit", c, ..] => commit = (*c).to_owned(),
            ["file", t, sha, size, name, ..] if *t == target => {
                file = Some(((*sha).to_owned(), (*size).to_owned(), (*name).to_owned()));
            }
            _ => {}
        }
    }
    if !is_semver(&version) {
        return Err(lang
            .pick(
                "das Manifest hat keine brauchbare Version",
                "the manifest has no usable version",
            )
            .into());
    }
    if !is_hex(&commit, 7, 40) {
        return Err(lang
            .pick(
                "das Manifest hat keinen brauchbaren Commit",
                "the manifest has no usable commit",
            )
            .into());
    }
    let Some((sha, size, name)) = file else {
        return Err(lang.pick(
            format!("die Version {version} hat kein Programm für {target}"),
            format!("version {version} has no program for {target}"),
        ));
    };
    if !is_hex(&sha, 64, 64) {
        return Err(lang.pick(
            format!("das Manifest hat keine brauchbare Prüfsumme für {target}"),
            format!("the manifest has no usable checksum for {target}"),
        ));
    }
    if size.is_empty() || size.len() > 12 || !size.bytes().all(|b| b.is_ascii_digit()) {
        return Err(lang.pick(
            format!("das Manifest hat keine brauchbare Größe für {target}"),
            format!("the manifest has no usable size for {target}"),
        ));
    }
    let want = file_name(&version, target);
    if name != want {
        return Err(lang.pick(
            format!("das Manifest nennt {name} für {target}, das passt nicht"),
            format!("the manifest names {name} for {target}, which does not fit"),
        ));
    }
    Ok(Manifest {
        version,
        commit,
        file: name,
        sha,
        size: size.parse().map_err(|_| {
            lang.pick("die Größe ist zu groß", "the size is too large")
                .to_owned()
        })?,
    })
}

fn file_name(version: &str, target: &str) -> String {
    let ext = if target.ends_with("-windows") {
        ".exe"
    } else {
        ""
    };
    format!("stonewave-{version}-{target}{ext}")
}

fn version_key(v: &str) -> (u64, u64, u64) {
    let mut it = v.split('.').map(|p| p.parse::<u64>().unwrap_or(0));
    (
        it.next().unwrap_or(0),
        it.next().unwrap_or(0),
        it.next().unwrap_or(0),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Relation {
    /// The same version and the same commit.
    Current,
    /// A newer version.
    Newer,
    /// The same version from another commit: an own build, not something the release should replace.
    OtherBuild,
    /// This program is newer than the latest release.
    Ahead,
}

fn relate(have_v: &str, have_c: &str, new_v: &str, new_c: &str) -> Relation {
    use std::cmp::Ordering::{Equal, Greater, Less};
    match version_key(new_v).cmp(&version_key(have_v)) {
        Greater => Relation::Newer,
        Less => Relation::Ahead,
        Equal if have_c == new_c => Relation::Current,
        Equal => Relation::OtherBuild,
    }
}

// ------------------------------------------------------------------ where it runs

/// `<cpu>-<system>` as in the manifest, or why there is no build for this machine.
fn target(lang: Lang) -> Result<String, String> {
    if cfg!(target_os = "windows") {
        if cfg!(target_arch = "x86_64") {
            return Ok("x86_64-windows".into());
        }
        return Err(lang
            .pick(
                "für diesen Windows-Prozessor gibt es keine Version",
                "there is no build for this Windows processor",
            )
            .into());
    }
    let arch = if cfg!(target_arch = "x86_64") {
        "x86_64"
    } else if cfg!(target_arch = "aarch64") {
        "aarch64"
    } else {
        return Err(lang
            .pick(
                "für diesen Prozessor gibt es keine Version",
                "there is no build for this processor",
            )
            .into());
    };
    if cfg!(target_os = "macos") {
        // a program that runs under Rosetta says x86_64 on an Apple silicon Mac: the native build is wanted
        let native_arm = arch == "x86_64"
            && Command::new("sysctl")
                .args(["-n", "hw.optional.arm64"])
                .output()
                .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "1");
        return Ok(format!(
            "{}-macos",
            if native_arm { "aarch64" } else { arch }
        ));
    }
    if cfg!(target_os = "linux") {
        return Ok(format!("{arch}-linux"));
    }
    Err(lang
        .pick(
            "für dieses System gibt es keine Version",
            "there is no build for this system",
        )
        .into())
}

/// A server install is replaced by `install.sh`, never by this command: root, or a system folder.
fn is_server_install(exe: &Path, root: bool) -> bool {
    if cfg!(windows) {
        return false;
    }
    const SYSTEM_DIRS: [&str; 5] = [
        "/usr/local/bin",
        "/usr/local/sbin",
        "/usr/bin",
        "/usr/sbin",
        "/bin",
    ];
    root || exe
        .parent()
        .is_some_and(|d| SYSTEM_DIRS.iter().any(|s| d == Path::new(s)))
}

// ------------------------------------------------------------------ fetching

enum Source {
    Web,
    /// Tests only: a folder with the layout of the public folder.
    Dir(PathBuf),
}

impl Source {
    fn from_env() -> Source {
        match std::env::var("STONEWAVE_UPDATE_TEST_DIR") {
            Ok(d) if !d.is_empty() => Source::Dir(PathBuf::from(d)),
            _ => Source::Web,
        }
    }

    /// The bytes of `relative` (at most `max` of them for the web). `into` writes them to a file instead and returns nothing.
    fn fetch(
        &self,
        relative: &str,
        max: u64,
        into: Option<&Path>,
        lang: Lang,
    ) -> Result<Vec<u8>, String> {
        match self {
            Source::Dir(d) => {
                let from = d.join(relative);
                if !from.is_file() {
                    return Err(lang.pick(
                        format!("nicht gefunden in {}: {relative}", d.to_string_lossy()),
                        format!("not found in {}: {relative}", d.to_string_lossy()),
                    ));
                }
                match into {
                    Some(to) => std::fs::copy(&from, to).map(|_| Vec::new()).map_err(|e| {
                        lang.pick(
                            format!("kann {relative} nicht kopieren: {e}"),
                            format!("cannot copy {relative}: {e}"),
                        )
                    }),
                    None => std::fs::read(&from).map_err(|e| {
                        lang.pick(
                            format!("kann {relative} nicht lesen: {e}"),
                            format!("cannot read {relative}: {e}"),
                        )
                    }),
                }
            }
            Source::Web => curl(&format!("{BASE}/{relative}"), max, into, lang),
        }
    }
}

/// The system's curl, fed through a config on stdin (`-q`: no ~/.curlrc). https only, also for redirects, TLS 1.2 or better.
fn curl(url: &str, max: u64, into: Option<&Path>, lang: Lang) -> Result<Vec<u8>, String> {
    let mut c = String::from(
        "silent\nshow-error\nfail\nlocation\nmax-redirs = 3\nproto = \"=https\"\nproto-redir = \"=https\"\ntlsv1.2\nretry = 2\nconnect-timeout = 20\nmax-time = 300\n",
    );
    c.push_str(&format!("max-filesize = {max}\n"));
    c.push_str(&format!(
        "user-agent = {}\nurl = {}\n",
        crate::connect::cfg_quote(&format!("stonewave/{}", crate::VERSION)),
        crate::connect::cfg_quote(url)
    ));
    if let Some(p) = into {
        c.push_str(&format!(
            "output = {}\n",
            crate::connect::cfg_quote(&p.to_string_lossy())
        ));
    }
    let mut child = Command::new("curl")
        .args(["-q", "--config", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                lang.pick(
                    "curl fehlt: bitte installieren und noch einmal versuchen",
                    "curl is missing: please install it and try again",
                )
                .to_owned()
            } else {
                lang.pick(
                    format!("curl lässt sich nicht starten: {e}"),
                    format!("curl cannot be started: {e}"),
                )
            }
        })?;
    let _ = child.stdin.take().map(|mut s| s.write_all(c.as_bytes()));
    let out = child.wait_with_output().map_err(|e| format!("curl: {e}"))?;
    if !out.status.success() {
        let why = String::from_utf8_lossy(&out.stderr);
        let first = why
            .lines()
            .next()
            .unwrap_or(lang.pick("curl ist fehlgeschlagen", "curl failed"));
        let first: String = first
            .trim_start_matches("curl: ")
            .chars()
            .take(160)
            .collect();
        return Err(lang.pick(
            format!("Download fehlgeschlagen: {url} ({first})"),
            format!("Download failed: {url} ({first})"),
        ));
    }
    Ok(out.stdout)
}

// ------------------------------------------------------------------ the checks of the download

fn sha256_of(path: &Path, lang: Lang) -> Result<String, String> {
    let unreadable = |e: std::io::Error| {
        lang.pick(
            format!("kann die Datei nicht lesen: {e}"),
            format!("cannot read the file: {e}"),
        )
    };
    let mut f = std::fs::File::open(path).map_err(unreadable)?;
    let mut h = Sha256::new();
    std::io::copy(&mut f, &mut h).map_err(unreadable)?;
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// The installer's own functions, taken out of its template: the lines between the two marker lines.
fn windows_installer_part() -> Option<String> {
    let lines: Vec<&str> = WINDOWS_INSTALLER.lines().collect();
    let first = lines
        .iter()
        .position(|l| l.trim_end().ends_with("stonewave-installer-begin"))?;
    let last = lines
        .iter()
        .rposition(|l| l.trim_end().ends_with("stonewave-installer-end"))?;
    (last > first).then(|| lines[first + 1..last].join("\r\n"))
}

/// What the wrapper asks of the installer's functions: the signature of one file, for the pins given. Ends 0 (ok) or 3 (refused, with the reason).
const WINDOWS_RUN: &str = "param([string]$File, [string]$Pins, [string]$ManifestVersion)\r\n\
. (Join-Path $PSScriptRoot 'installer-part.ps1')\r\n\
try {\r\n\
    $leaf = @()\r\n\
    if ($LegacyLeaf.ContainsKey($ManifestVersion)) { $leaf = @($LegacyLeaf[$ManifestVersion]) }\r\n\
    Test-StonewaveSignature $File $SignerSubject $Pins $leaf\r\n\
    exit 0\r\n\
} catch {\r\n\
    Write-Host ('REFUSED ' + $_.Exception.Message)\r\n\
    exit 3\r\n\
}\r\n";

/// The system folder as Windows itself says it (not the environment, which anyone can change).
#[cfg(windows)]
pub(crate) fn system_directory() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    unsafe extern "system" {
        fn GetSystemDirectoryW(buffer: *mut u16, size: u32) -> u32;
    }
    let mut buf = [0u16; 260];
    // SAFETY: the buffer is 260 wide and that is what is announced.
    let n = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), 260) } as usize;
    (n > 0 && n < buf.len()).then(|| PathBuf::from(std::ffi::OsString::from_wide(&buf[..n])))
}

#[cfg(not(windows))]
pub(crate) fn system_directory() -> Option<PathBuf> {
    None
}

/// Windows: the installer's check, run by PowerShell. Ok(lines to show) or Err(why).
fn check_windows_signature(
    file: &Path,
    work: &Path,
    version: &str,
    lang: Lang,
) -> Result<Vec<String>, String> {
    let part = windows_installer_part().ok_or_else(|| {
        lang.pick(
            "die Signaturprüfung ist in diesem Programm nicht vorbereitet",
            "the signature check is not prepared in this program",
        )
        .to_owned()
    })?;
    // PowerShell 5.1 reads a file without a byte order mark as ANSI
    let bom = "\u{feff}";
    std::fs::write(work.join("installer-part.ps1"), format!("{bom}{part}"))
        .and_then(|()| std::fs::write(work.join("check.ps1"), format!("{bom}{WINDOWS_RUN}")))
        .map_err(|e| {
            lang.pick(
                format!("kann die Signaturprüfung nicht vorbereiten: {e}"),
                format!("cannot prepare the signature check: {e}"),
            )
        })?;
    let ps = system_directory()
        .ok_or(lang.pick(
            "kann den Windows-Ordner nicht finden, die Signatur kann nicht geprüft werden",
            "cannot find the Windows folder, the signature cannot be checked",
        ))?
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
    let out = Command::new(ps)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(work.join("check.ps1"))
        .arg("-File")
        .arg(file)
        .args(["-Pins", WIN_CA_THUMBPRINTS, "-ManifestVersion", version])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| {
            lang.pick(
                format!(
                    "PowerShell lässt sich nicht starten, die Signatur kann nicht geprüft werden ({e})"
                ),
                format!("PowerShell cannot be started, the signature cannot be checked ({e})"),
            )
        })?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let lines: Vec<String> = text
        .lines()
        .map(|l| l.trim().to_owned())
        .filter(|l| !l.is_empty())
        .collect();
    if out.status.code() == Some(0) {
        return Ok(lines
            .into_iter()
            .map(|l| match l.strip_prefix("signature ok ") {
                Some(rest) => lang.pick(
                    format!("Signatur in Ordnung {rest}"),
                    format!("Signature OK {rest}"),
                ),
                None => match l.strip_prefix("note: ") {
                    Some(n) => lang.pick(format!("Hinweis: {n}"), format!("Note: {n}")),
                    None => l,
                },
            })
            .collect());
    }
    let reason = lines
        .iter()
        .find_map(|l| l.strip_prefix("REFUSED "))
        .map(|r| {
            r.trim_start_matches(concat!("stonewave", " install: "))
                .trim_end_matches(" Nothing was installed.")
                .to_owned()
        })
        .unwrap_or_else(|| {
            let err = String::from_utf8_lossy(&out.stderr);
            let first = err
                .lines()
                .next()
                .unwrap_or(lang.pick("kein Ergebnis", "no result"));
            lang.pick(
                format!("die Prüfung lief nicht durch ({first})"),
                format!("the check did not run through ({first})"),
            )
        });
    Err(lang.pick(
        format!("Signatur abgelehnt: {reason}"),
        format!("Signature refused: {reason}"),
    ))
}

/// macOS: a Developer ID signature of our team, checked against OUR requirement (not the one written into the file).
fn check_macos_signature(file: &Path, lang: Lang) -> Result<Vec<String>, String> {
    let team = MAC_TEAM_ID;
    if team.len() != 10
        || !team
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
    {
        return Err(lang
            .pick(
                "die Team-ID in diesem Programm ist nicht gültig",
                "the team ID in this program is not valid",
            )
            .into());
    }
    let req = format!(
        "anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"{team}\""
    );
    let verified = Command::new("codesign")
        .args(["--verify", "--strict"])
        .arg(format!("-R={req}"))
        .arg(file)
        .output()
        .map_err(|e| {
            lang.pick(
                format!("codesign fehlt, die Signatur kann nicht geprüft werden ({e})"),
                format!("codesign is missing, the signature cannot be checked ({e})"),
            )
        })?;
    if !verified.status.success() {
        return Err(lang
            .pick(
                "die Codesignatur ist keine gültige Developer-ID-Signatur unseres Teams",
                "the code signature is not a valid Developer ID signature of our team",
            )
            .into());
    }
    let info = Command::new("codesign")
        .args(["-dv", "--verbose=4"])
        .arg(file)
        .output()
        .map_err(|e| {
            lang.pick(
                format!("kann die Signatur nicht lesen: {e}"),
                format!("cannot read the signature: {e}"),
            )
        })?;
    // codesign writes this to stderr
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&info.stdout),
        String::from_utf8_lossy(&info.stderr)
    );
    if !info.status.success() {
        return Err(lang
            .pick(
                "kann die Codesignatur nicht lesen",
                "cannot read the code signature",
            )
            .into());
    }
    if !text
        .lines()
        .any(|l| l.starts_with("Authority=Developer ID Application"))
    {
        return Err(lang
            .pick(
                "die Datei ist nicht mit einem Developer-ID-Zertifikat signiert",
                "the file is not signed with a Developer ID certificate",
            )
            .into());
    }
    let got = text
        .lines()
        .find_map(|l| l.strip_prefix("TeamIdentifier="))
        .unwrap_or("");
    if got.is_empty() || got != team {
        return Err(lang.pick(
            format!("die Datei ist von einem anderen Team signiert ({got})"),
            format!("the file is signed by another team ({got})"),
        ));
    }
    let mut lines = vec![lang.pick(
        format!("Signatur in Ordnung (Developer ID, Team {got})"),
        format!("Signature OK (Developer ID, team {got})"),
    )];
    // Gatekeeper's word on the notarization is told only when it is good, as the installer does; it never decides
    if let Ok(o) = Command::new("spctl")
        .args(["--assess", "--type", "install", "-vv"])
        .arg(file)
        .output()
        && o.status.success()
    {
        let all = format!(
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        );
        let source: String = all
            .lines()
            .find_map(|l| l.strip_prefix("source="))
            .unwrap_or("")
            .chars()
            .filter(|c| !c.is_control())
            .collect();
        lines.push(match (source.is_empty(), lang) {
            (true, Lang::De) => "Gatekeeper: angenommen".into(),
            (true, Lang::En) => "Gatekeeper: accepted".into(),
            (false, Lang::De) => format!("Gatekeeper: angenommen ({source})"),
            (false, Lang::En) => format!("Gatekeeper: accepted ({source})"),
        });
    }
    Ok(lines)
}

/// What a program says to `--version`: its first line (empty when it cannot be run).
fn probe(file: &Path) -> String {
    Command::new(file)
        .arg("--version")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .next()
                .unwrap_or("")
                .trim()
                .to_owned()
        })
        .unwrap_or_default()
}

// ------------------------------------------------------------------ putting it in place

/// A folder for the download, next to the program (same volume, so the last step is one rename). Gone again when this goes out of scope.
struct Work(PathBuf);

impl Work {
    fn make(near: &Path, lang: Lang) -> Result<Work, String> {
        let dir = near
            .parent()
            .ok_or(lang.pick("kein Ordner für die Datei", "no folder for the file"))?;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let p = dir.join(format!(
            ".stonewave-update.{}-{stamp:x}",
            std::process::id()
        ));
        std::fs::create_dir(&p).map_err(|e| {
            lang.pick(
                format!("kann in {} nichts anlegen ({e})", dir.to_string_lossy()),
                format!("cannot create anything in {} ({e})", dir.to_string_lossy()),
            )
        })?;
        Ok(Work(p))
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Takes the checked file's place. Unix: one rename over the running program. Windows: the running program cannot be overwritten, but it can
/// be renamed: it is put aside (and keeps running), the new one takes its place, and when that fails the old one comes back.
fn put_in_place(new: &Path, exe: &Path, lang: Lang) -> Result<(), String> {
    let cannot_replace = |e: std::io::Error| {
        lang.pick(
            format!("kann {} nicht ersetzen ({e})", exe.to_string_lossy()),
            format!("cannot replace {} ({e})", exe.to_string_lossy()),
        )
    };
    if cfg!(windows) {
        let name = exe.file_name().map_or_else(
            || "stonewave.exe".into(),
            |n| n.to_string_lossy().into_owned(),
        );
        let aside = exe.with_file_name(format!("{name}.old-{}", std::process::id()));
        std::fs::rename(exe, &aside).map_err(|e| {
            lang.pick(
                format!("kann {} nicht zur Seite legen ({e})", exe.to_string_lossy()),
                format!("cannot put {} aside ({e})", exe.to_string_lossy()),
            )
        })?;
        if let Err(e) = std::fs::rename(new, exe) {
            let _ = std::fs::rename(&aside, exe);
            return Err(cannot_replace(e));
        }
        clean_aside(exe);
        Ok(())
    } else {
        std::fs::rename(new, exe).map_err(cannot_replace)
    }
}

/// Earlier copies put aside (`<name>.old-<pid>`) go once nobody runs them any more; one that still runs stays until the next time.
fn clean_aside(exe: &Path) {
    let (Some(dir), Some(name)) = (exe.parent(), exe.file_name()) else {
        return;
    };
    let prefix = format!("{}.old-", name.to_string_lossy());
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            if e.file_name().to_string_lossy().starts_with(&prefix) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

// ------------------------------------------------------------------ the command

#[derive(Debug)]
struct Opts {
    check: bool,
    json: bool,
    yes: bool,
}

/// Whether these words are a command line of `stonewave update` (the list of actions is tested against the parsers).
#[cfg(test)]
pub(crate) fn accepts(raw: &[String]) -> bool {
    parse_args(raw, Lang::En).is_ok()
}

fn parse_args(raw: &[String], lang: Lang) -> Result<Option<Opts>, String> {
    let mut o = Opts {
        check: false,
        json: false,
        yes: false,
    };
    for a in raw {
        match a.as_str() {
            "-h" | "--help" | "help" => return Ok(None),
            "--check" => o.check = true,
            "--json" => o.json = true,
            "--yes" => o.yes = true,
            s if s.starts_with('-') => {
                return Err(lang.pick(
                    format!("unbekannte Option {s}"),
                    format!("unknown option {s}"),
                ));
            }
            w => {
                return Err(lang.pick(
                    format!("unerwartetes Argument {w}"),
                    format!("unexpected argument {w}"),
                ));
            }
        }
    }
    if o.json && !o.check {
        return Err(lang
            .pick(
                "--json geht nur mit --check",
                "--json only works with --check",
            )
            .into());
    }
    Ok(Some(o))
}

struct Facts {
    target: Option<String>,
    latest: Option<Manifest>,
    relation: Option<Relation>,
    error: Option<String>,
    replace_allowed: bool,
}

fn gather(source: &Source, exe: &Path, lang: Lang) -> Facts {
    let server = is_server_install(exe, crate::setup::Sys::euid(&crate::realsys::RealSys) == 0);
    let mut facts = Facts {
        target: None,
        latest: None,
        relation: None,
        error: None,
        replace_allowed: !server,
    };
    let target = match target(lang) {
        Ok(t) => t,
        Err(e) => {
            facts.error = Some(e);
            return facts;
        }
    };
    facts.target = Some(target.clone());
    let text = match source.fetch("latest/manifest.txt", 65536, None, lang) {
        Ok(b) => String::from_utf8_lossy(&b).into_owned(),
        Err(e) => {
            facts.error = Some(e);
            return facts;
        }
    };
    match parse_manifest(&text, &target, lang) {
        Ok(m) => {
            facts.relation = Some(relate(crate::VERSION, crate::COMMIT, &m.version, &m.commit));
            facts.latest = Some(m);
        }
        Err(e) => facts.error = Some(e),
    }
    facts
}

fn json_report(f: &Facts) -> String {
    use serde_json::json;
    let latest = f
        .latest
        .as_ref()
        .map(|m| json!({"version": m.version, "commit": m.commit}));
    let update_available = f.relation == Some(Relation::Newer);
    let relation = f.relation.map(|r| match r {
        Relation::Current => "current",
        Relation::Newer => "newer_available",
        Relation::OtherBuild => "other_build",
        Relation::Ahead => "ahead",
    });
    json!({
        "schema": "stonewave.update/1",
        "current": {"version": crate::VERSION, "commit": crate::COMMIT},
        "latest": latest,
        "update_available": update_available,
        "relation": relation,
        "checked": f.error.is_none(),
        "error": f.error,
        "target": f.target,
        "replace_allowed": f.replace_allowed,
    })
    .to_string()
}

/// A refusal: one line on stderr that ends with [`REFUSED_END`], and the exit code.
fn refuse(why: &str) -> ExitCode {
    eprintln!("  {}. {REFUSED_END}", why.trim_end_matches('.'));
    ExitCode::from(EXIT_REFUSED)
}

fn say(text: &str) {
    println!("  {text}");
}

pub fn main(raw: &[String], lang: Lang) -> ExitCode {
    let opts = match parse_args(raw, lang) {
        Ok(Some(o)) => o,
        Ok(None) => {
            print!("{}", lang.pick(HELP_DE, HELP_EN));
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!(
                "stonewave: {e}\n{}",
                lang.pick(
                    "Hilfe: `stonewave update --help`.",
                    "Try `stonewave update --help`."
                )
            );
            return ExitCode::from(2);
        }
    };
    // the JSON of `--check --json` is the same in both languages, and its `error` is German: the facts are gathered in German then
    let gather_lang = if opts.json { Lang::De } else { lang };
    let source = Source::from_env();
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            return if opts.json {
                println!(
                    "{}",
                    json_report(&Facts {
                        target: None,
                        latest: None,
                        relation: None,
                        error: Some(format!(
                            "kann nicht feststellen, wo dieses Programm liegt: {e}"
                        )),
                        replace_allowed: false,
                    })
                );
                ExitCode::from(EXIT_REFUSED)
            } else {
                refuse(&lang.pick(
                    format!("kann nicht feststellen, wo dieses Programm liegt ({e})"),
                    format!("cannot tell where this program is ({e})"),
                ))
            };
        }
    };
    // `--no-input`: installing replaces this program; the menu asks first, so a run that never asks must say yes itself
    if crate::no_input::on() && !opts.check && !opts.yes {
        return crate::no_input::refuse(lang, opts.json, "update", "--yes");
    }
    let facts = gather(&source, &exe, gather_lang);
    if opts.check {
        return check(&opts, &facts, lang);
    }
    install(&source, &exe, facts, lang)
}

fn check(opts: &Opts, f: &Facts, lang: Lang) -> ExitCode {
    let code = match (&f.error, f.relation) {
        (Some(_), _) | (None, None) => EXIT_REFUSED,
        (None, Some(Relation::Newer)) => EXIT_NEWER,
        (None, Some(_)) => 0,
    };
    if opts.json {
        println!("{}", json_report(f));
        return ExitCode::from(code);
    }
    let have = format!("{} ({})", crate::VERSION, crate::COMMIT);
    match (&f.error, &f.latest, f.relation) {
        (Some(e), _, _) => eprintln!(
            "  {}: {e}",
            lang.pick(
                "Die Suche nach Updates hat nicht geklappt",
                "Looking for updates did not work"
            )
        ),
        (None, Some(_), Some(Relation::Current)) => say(&lang.pick(
            format!("aktuell: stonewave {have}"),
            format!("up to date: stonewave {have}"),
        )),
        (None, Some(m), Some(Relation::OtherBuild)) => say(&lang.pick(
            format!(
                "Eigener Build {have}; veröffentlicht ist {} ({}).",
                m.version, m.commit
            ),
            format!(
                "Own build {have}; the release is {} ({}).",
                m.version, m.commit
            ),
        )),
        (None, Some(m), Some(Relation::Ahead)) => say(&lang.pick(
            format!(
                "aktuell: du hast {have}, das ist neuer als die letzte Veröffentlichung {} ({})",
                m.version, m.commit
            ),
            format!(
                "up to date: you have {have}, which is newer than the latest release {} ({})",
                m.version, m.commit
            ),
        )),
        (None, Some(m), Some(Relation::Newer)) => {
            say(&lang.pick(
                format!("neu: {} ({}), du hast {have}", m.version, m.commit),
                format!("new: {} ({}), you have {have}", m.version, m.commit),
            ));
            if f.replace_allowed {
                say(lang.pick(
                    "Aktualisieren mit: stonewave update",
                    "Update with: stonewave update",
                ));
            } else {
                say(lang.pick(
                    "Auf einem Server ersetzt der Installer (install.sh) das Programm, nicht dieser Befehl.",
                    "On a server the installer (install.sh) replaces the program, not this command.",
                ));
            }
        }
        _ => eprintln!(
            "  {}.",
            lang.pick(
                "Die Suche nach Updates hat nicht geklappt",
                "Looking for updates did not work"
            )
        ),
    }
    ExitCode::from(code)
}

fn install(source: &Source, exe: &Path, facts: Facts, lang: Lang) -> ExitCode {
    if let Some(e) = &facts.error {
        return refuse(e);
    }
    let (Some(m), Some(rel), Some(_)) = (facts.latest, facts.relation, facts.target) else {
        return refuse(lang.pick(
            "das Manifest konnte nicht gelesen werden",
            "the manifest could not be read",
        ));
    };
    say(&lang.pick(
        format!("Neueste Version: {} ({})", m.version, m.commit),
        format!("Latest version: {} ({})", m.version, m.commit),
    ));
    say(&lang.pick(
        format!("Du hast:         {} ({})", crate::VERSION, crate::COMMIT),
        format!("You have:        {} ({})", crate::VERSION, crate::COMMIT),
    ));
    match rel {
        Relation::Current => {
            say(lang.pick(
                "aktuell: Es gibt nichts zu tun.",
                "up to date: nothing to do.",
            ));
            return ExitCode::SUCCESS;
        }
        Relation::Ahead => {
            return refuse(&lang.pick(
                format!(
                    "Du hast {}, das ist neuer als die letzte Veröffentlichung {}. Zurück gehst du nur mit dem Installer (sh: --version, PowerShell: -Version)",
                    crate::VERSION,
                    m.version
                ),
                format!(
                    "You have {}, which is newer than the latest release {}. You only go back with the installer (sh: --version, PowerShell: -Version)",
                    crate::VERSION,
                    m.version
                ),
            ));
        }
        Relation::OtherBuild => {
            return refuse(lang.pick(
                "Das ist ein eigener Build. Ersetzen nur mit dem Installer",
                "This is an own build. Replace it only with the installer",
            ));
        }
        Relation::Newer => {}
    }
    if !facts.replace_allowed {
        return refuse(lang.pick(
            "Das ist eine Server-Installation: dort ersetzt der Installer (install.sh) das Programm, `stonewave update --check` zeigt nur, ob es etwas Neues gibt",
            "This is a server install: there the installer (install.sh) replaces the program; `stonewave update --check` only shows whether there is something new",
        ));
    }
    let work = match Work::make(exe, lang) {
        Ok(w) => w,
        Err(e) => return refuse(&e),
    };
    let file = work.0.join(&m.file);
    say(&lang.pick(
        format!("Lade {} …", m.file),
        format!("Downloading {} …", m.file),
    ));
    if let Err(e) = source.fetch(
        &format!("{}/{}", m.version, m.file),
        m.size,
        Some(&file),
        lang,
    ) {
        return refuse(&e);
    }
    let got = std::fs::metadata(&file).map_or(0, |x| x.len());
    if got != m.size {
        return refuse(&lang.pick(
            format!("Die Größe ist {got}, das Manifest sagt {}", m.size),
            format!("The size is {got}, the manifest says {}", m.size),
        ));
    }
    let hash = match sha256_of(&file, lang) {
        Ok(h) => h,
        Err(e) => return refuse(&e),
    };
    say(&format!("sha256 {hash}"));
    if hash != m.sha {
        return refuse(&lang.pick(
            format!("Die Prüfsumme passt nicht zum Manifest ({})", m.sha),
            format!("The checksum does not match the manifest ({})", m.sha),
        ));
    }
    say(lang.pick("Prüfsumme in Ordnung", "Checksum OK"));
    let signed = if cfg!(target_os = "windows") {
        Some(check_windows_signature(&file, &work.0, &m.version, lang))
    } else if cfg!(target_os = "macos") {
        Some(check_macos_signature(&file, lang))
    } else {
        None
    };
    match signed {
        Some(Ok(lines)) => lines.iter().for_each(|l| say(l)),
        Some(Err(e)) => return refuse(&e),
        None => say(lang.pick(
            "Linux: nur die Prüfsumme (Programme für Linux sind nicht signiert)",
            "Linux: checksum only (Linux builds are not signed)",
        )),
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(e) = std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)) {
            return refuse(&lang.pick(
                format!("kann die Datei nicht ausführbar machen ({e})"),
                format!("cannot make the file executable ({e})"),
            ));
        }
    }
    // the program has been checked: now it may run once, to say who it is
    let want = format!("stonewave {} ({})", m.version, m.commit);
    let ran = probe(&file);
    if ran != want {
        return refuse(&lang.pick(
            format!("Das Programm sagt '{ran}', nicht '{want}'"),
            format!("The program says '{ran}', not '{want}'"),
        ));
    }
    say(&lang.pick(format!("Probelauf: {ran}"), format!("Test run: {ran}")));
    if let Err(e) = put_in_place(&file, exe, lang) {
        return refuse(&e);
    }
    drop(work);
    say(&lang.pick(
        format!("Ersetzt: {}", exe.to_string_lossy()),
        format!("Replaced: {}", exe.to_string_lossy()),
    ));
    say(&lang.pick(
        format!(
            "Fertig: {} ({}) ist da. Starte das Programm neu, um sie zu benutzen.",
            m.version, m.commit
        ),
        format!(
            "Done: {} ({}) is here. Restart the program to use it.",
            m.version, m.commit
        ),
    ));
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA: &str = "48a0771cedfb8b827fa5ee13fcd299d94cff93b7033cb154e2d3cdf581fee232";

    fn manifest(extra: &str) -> String {
        format!(
            "stonewave-manifest 1\nversion 0.3.0\ncommit 6e153d51\nfile x86_64-windows {SHA} 2810824 stonewave-0.3.0-x86_64-windows.exe\nfile x86_64-linux {SHA} 5 stonewave-0.3.0-x86_64-linux\n{extra}"
        )
    }

    #[test]
    fn the_manifest_is_read_as_the_installers_read_it() {
        let m = parse_manifest(&manifest(""), "x86_64-windows", Lang::De).unwrap();
        assert_eq!(m.version, "0.3.0");
        assert_eq!(m.commit, "6e153d51");
        assert_eq!(m.size, 2_810_824);
        assert_eq!(m.file, "stonewave-0.3.0-x86_64-windows.exe");
        let l = parse_manifest(&manifest(""), "x86_64-linux", Lang::De).unwrap();
        assert_eq!(l.file, "stonewave-0.3.0-x86_64-linux");
        // no build for this system
        assert!(
            parse_manifest(&manifest(""), "aarch64-linux", Lang::De)
                .unwrap_err()
                .contains("kein Programm")
        );
        // the same refusal in English on request
        assert!(
            parse_manifest(&manifest(""), "aarch64-linux", Lang::En)
                .unwrap_err()
                .contains("has no program for")
        );
    }

    #[test]
    fn a_manifest_that_does_not_look_right_is_refused() {
        let bad = |t: String| parse_manifest(&t, "x86_64-linux", Lang::De).is_err();
        assert!(bad(
            "stonewave-manifest 2\nversion 0.3.0\ncommit 6e153d51\n".into()
        ));
        assert!(bad(
            "stonewave-manifest 1\nversion 0.3\ncommit 6e153d51\n".into()
        ));
        assert!(bad(manifest("").replace("6e153d51", "6e153d51-dirty")));
        assert!(bad(manifest("").replace("commit 6e153d51", "commit XYZ")));
        assert!(bad(manifest("").replace(SHA, "abc")));
        assert!(bad(manifest("").replace(SHA, &SHA.to_uppercase())));
        assert!(bad(manifest("").replace(" 5 stonewave", " 5x stonewave")));
        assert!(bad(
            manifest("").replace(" 5 stonewave", " 1234567890123 stonewave")
        ));
        // a file name that does not fit the version and the target (also a path)
        assert!(bad(manifest("").replace(
            "stonewave-0.3.0-x86_64-linux",
            "stonewave-0.2.0-x86_64-linux"
        )));
        assert!(bad(manifest("").replace(
            "stonewave-0.3.0-x86_64-linux",
            "../stonewave-0.3.0-x86_64-linux"
        )));
        assert!(bad("stonewave-manifest 1\nversion 0.3.0\n".into()));
    }

    #[test]
    fn versions_and_commits_are_compared_as_the_installers_do() {
        use Relation::*;
        assert_eq!(relate("0.3.0", "aaaa1111", "0.3.0", "aaaa1111"), Current);
        assert_eq!(relate("0.3.0", "aaaa1111", "0.3.1", "bbbb2222"), Newer);
        assert_eq!(relate("0.3.9", "aaaa1111", "0.10.0", "bbbb2222"), Newer);
        // the same version from another commit is another build: it is offered, as the installers do
        assert_eq!(
            relate("0.3.0", "aaaa1111-dirty", "0.3.0", "bbbb2222"),
            OtherBuild
        );
        assert_eq!(relate("0.4.0", "aaaa1111", "0.3.0", "bbbb2222"), Ahead);
        assert_eq!(relate("1.0.0", "a", "0.99.99", "b"), Ahead);
    }

    #[test]
    fn a_server_install_is_only_checked() {
        let sys = Path::new("/usr/local/bin/stonewave");
        let home = Path::new("/home/x/.local/bin/stonewave");
        if cfg!(windows) {
            assert!(!is_server_install(sys, true));
            return;
        }
        assert!(is_server_install(sys, false));
        assert!(is_server_install(Path::new("/usr/bin/stonewave"), false));
        assert!(is_server_install(home, true));
        assert!(!is_server_install(home, false));
    }

    #[test]
    fn the_windows_check_is_the_installers_own_text() {
        let part = windows_installer_part().expect("markers");
        for f in [
            "function Test-StonewaveSignature",
            "function Test-SignerPins",
            "function Get-SignerChain",
            "function Get-EmbeddedCertificates",
            "$SignerSubject = 'CN=Stonewave Tech LLC",
            "$LegacyLeaf",
        ] {
            assert!(part.contains(f), "{f}");
        }
        assert!(WINDOWS_RUN.contains("Test-StonewaveSignature"));
        assert!(WIN_CA_THUMBPRINTS.split(',').all(|t| t.len() == 40));
        assert_eq!(MAC_TEAM_ID.len(), 10);
    }

    #[test]
    fn the_command_line() {
        let a = |v: &[&str]| {
            parse_args(
                &v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>(),
                Lang::En,
            )
        };
        assert!(a(&[]).unwrap().is_some_and(|o| !o.check && !o.json));
        assert!(
            a(&["--check", "--json"])
                .unwrap()
                .is_some_and(|o| o.check && o.json)
        );
        assert!(a(&["--help"]).unwrap().is_none());
        assert!(a(&["--json"]).is_err());
        assert!(a(&["--bogus"]).is_err());
        assert!(a(&["now"]).is_err());
    }

    #[test]
    fn the_mistakes_and_the_help_are_german_unless_english_is_asked() {
        let w = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert!(
            parse_args(&w(&["--bogus"]), Lang::De)
                .unwrap_err()
                .contains("unbekannte Option")
        );
        assert!(
            parse_args(&w(&["--bogus"]), Lang::En)
                .unwrap_err()
                .contains("unknown option")
        );
        assert!(
            parse_args(&w(&["now"]), Lang::De)
                .unwrap_err()
                .contains("unerwartetes Argument")
        );
        assert!(
            parse_args(&w(&["--json"]), Lang::De)
                .unwrap_err()
                .contains("geht nur mit --check")
        );
        assert!(
            parse_args(&w(&["--json"]), Lang::En)
                .unwrap_err()
                .contains("only works with --check")
        );
        assert!(
            HELP_DE.starts_with("Aufruf: stonewave update")
                && HELP_EN.starts_with("Usage: stonewave update")
        );
        // both helps name the installers' sentence, which is the one every refusal ends with
        assert!(HELP_DE.contains(REFUSED_END) && HELP_EN.contains(REFUSED_END));
    }
}
