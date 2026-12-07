//! `stonewave module apply` and `stonewave module remove`: the part of the template modules that changes a machine.
//!
//! `templates.rs` describes, checks and plans. This file does what the plan says, and nothing else:
//!
//! * **`apply <module> --plan-hash <sha256>`** recomputes the plan on this machine and refuses unless its hash is the one given, so the person
//!   (or the device that signs the hash) applies exactly the plan they saw. It needs root. It walks the steps in manifest order, looks at each
//!   one right before it acts (an earlier step changes what a later one finds), does what is not yet in the wanted state, stops at the first
//!   failure and ends with a check of every step.
//! * **State.** Everything an apply itself changed is written to `/var/lib/stonewave-modules/<module>.json` (mode 0600, root), step by step,
//!   and before the command that does it: packages it installed (not those that were there), files it created or replaced (the replaced
//!   content is kept as a backup), firewall rules it added, units it enabled or started. The folder is root's alone (it is not under the
//!   service user's `/var/lib/stonewave`), is checked on every use, and what `remove` reads back from it is validated before anything is touched.
//! * **`remove <module> --plan-hash <sha256>`** undoes only what that file says, in reverse order, and then deletes the file. The hash is the
//!   remove-plan hash of `templates::remove_plan_hash` (from the manifest alone). With no state file there is nothing to remove.
//!
//! Every command is a fixed argument list built from manifest fields; a parameter only ever reaches a file's content. Nothing here runs a
//! shell. The machine is reached through [`Host`], so the tests run the whole thing against a made-up server.
//!
//! Secrets (a file with a generated secret) are made by [`Host::random_hex`], written with mode 0600 and never printed, hashed, logged or put
//! into the state file.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use crate::doctor::{Presence, Probe, Ran};
use crate::lang::Lang;
use crate::templates::{
    self, FileSource, KeyVerdict, Module, Status, Step, StepKind, UFW, check_step, key_verdict,
    plan_hash, remove_plan_hash,
};

pub const APPLY_SCHEMA: &str = "stonewave.module_apply/1";
pub const REMOVE_SCHEMA: &str = "stonewave.module_remove/1";
pub const STATE_SCHEMA: &str = "stonewave.module_state/1";
/// Where the state files and the backups live: a folder of root's own, not below the folder of the service user (`/var/lib/stonewave`), so that
/// nobody but root can swap what `remove` reads.
pub const STATE_DIR: &str = "/var/lib/stonewave-modules";
/// The lock file in `STATE_DIR`: one apply or remove at a time.
const LOCK_FILE: &str = "/var/lib/stonewave-modules/lock";

const ROOT: &str = "root:root";

// ---------------------------------------------------------------- the machine

/// What apply and remove need from the machine, on top of what a check reads ([`Probe`]). The real one is [`RealHost`]; the tests bring a
/// made-up server.
pub trait Host: Probe {
    fn is_root(&self) -> bool;
    /// Runs a command that may change the machine: no shell, no input, killed after a long time limit. `None` when it did not run (not found,
    /// time up).
    fn exec(&self, cmd: &str, args: &[&str], env: &[(&str, &str)]) -> Option<Ran>;
    fn read_bytes(&self, path: &str) -> Option<Vec<u8>>;
    /// Writes a temp file in the folder of `path` with this mode and owner, then renames it over `path`: a reader sees the old or the new file.
    fn write_atomic(&self, path: &str, bytes: &[u8], mode: u32, owner: &str) -> Result<(), String>;
    fn set_mode_owner(&self, path: &str, mode: u32, owner: &str) -> Result<(), String>;
    /// Deletes a file; a file that is not there is fine.
    fn remove_file(&self, path: &str) -> Result<(), String>;
    /// Makes a folder and the missing ones above it, with this mode for the new ones.
    fn ensure_dir(&self, path: &str, mode: u32) -> Result<(), String>;
    /// A folder that only root may use (the state folder). `Ok(true)`: it is there and is safe (a real folder, owned by root, no access for group
    /// or others, in a folder that nobody but root can write to). `Ok(false)`: it is not there and `create` was not asked for. `create` makes
    /// it (mode 0700) when it is missing. `Err`: it is there and is not safe, or it could not be made.
    fn secure_dir(&self, path: &str, create: bool) -> Result<bool, String>;
    /// Whether the path itself is a symbolic link.
    fn is_symlink(&self, path: &str) -> bool;
    /// Takes an exclusive lock on this file (made when missing) for the rest of the run. `Ok(false)`: somebody else holds it. The lock goes
    /// with the process, so a run that was killed leaves nothing behind.
    fn lock(&self, path: &str) -> Result<bool, String>;
    /// Deletes an empty folder; anything else is left.
    fn remove_empty_dir(&self, path: &str);
    /// A new folder in the temp area that only root can enter (mode 0700). Returns its path.
    fn make_private_dir(&self) -> Result<String, String>;
    /// Deletes a folder made by `make_private_dir`, with everything in it. Refuses any other path.
    fn remove_private_dir(&self, path: &str);
    /// `bytes` random bytes as lower case hex.
    fn random_hex(&self, bytes: u32) -> Result<String, String>;
}

/// The real machine.
pub struct RealHost;

impl Probe for RealHost {
    fn read(&self, path: &str) -> Option<String> {
        crate::doctor::SYSTEM.read(path)
    }
    fn exists(&self, path: &str) -> bool {
        crate::doctor::SYSTEM.exists(path)
    }
    fn presence(&self, path: &str) -> Presence {
        crate::doctor::SYSTEM.presence(path)
    }
    fn run(&self, cmd: &str, args: &[&str]) -> Option<String> {
        crate::doctor::SYSTEM.run(cmd, args)
    }
    fn run_slow(&self, cmd: &str, args: &[&str]) -> Option<String> {
        crate::doctor::SYSTEM.run_slow(cmd, args)
    }
    fn run_checked(&self, cmd: &str, args: &[&str]) -> Option<Ran> {
        crate::doctor::SYSTEM.run_checked(cmd, args)
    }
    fn run_fixed(&self, cmd: &str, args: &[&str]) -> Option<Ran> {
        crate::doctor::SYSTEM.run_fixed(cmd, args)
    }
    fn key_colons(&self, file: &str) -> Option<Ran> {
        crate::doctor::SYSTEM.key_colons(file)
    }
    fn connect(&self, host: &str, port: u16) -> Result<std::time::Duration, String> {
        crate::doctor::SYSTEM.connect(host, port)
    }
    fn env(&self, name: &str) -> Option<String> {
        crate::doctor::SYSTEM.env(name)
    }
}

/// The time limit of one changing command (an `apt-get install` can take minutes).
#[cfg(unix)]
const EXEC_LIMIT: std::time::Duration = std::time::Duration::from_secs(900);

#[cfg(unix)]
mod real {
    use super::*;
    use std::io::Write;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
    use std::path::Path;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn rnd(n: usize) -> Result<String, String> {
        let mut b = vec![0u8; n];
        getrandom::getrandom(&mut b).map_err(|_| "no random bytes from the system".to_owned())?;
        Ok(hex(&b))
    }

    /// The ids of `user:group` (names are looked up like any program does it; numbers are taken as they are).
    pub(super) fn owner_ids(owner: &str) -> Result<(u32, u32), String> {
        let (u, g) = owner.split_once(':').ok_or("an owner is user:group")?;
        let uid = match u.parse::<u32>() {
            Ok(n) => n,
            Err(_) => {
                let name = std::ffi::CString::new(u).map_err(|_| "a user name is not valid")?;
                let mut pwd: libc::passwd = unsafe { std::mem::zeroed() };
                let mut buf = vec![0u8; 8192];
                let mut found: *mut libc::passwd = std::ptr::null_mut();
                // SAFETY: every pointer is valid for the call, `buf` is as long as it says.
                let rc = unsafe {
                    libc::getpwnam_r(
                        name.as_ptr(),
                        &mut pwd,
                        buf.as_mut_ptr().cast(),
                        buf.len(),
                        &mut found,
                    )
                };
                if rc != 0 || found.is_null() {
                    return Err(format!("the user {u} does not exist on this machine"));
                }
                pwd.pw_uid
            }
        };
        let gid = match g.parse::<u32>() {
            Ok(n) => n,
            Err(_) => {
                let name = std::ffi::CString::new(g).map_err(|_| "a group name is not valid")?;
                let mut grp: libc::group = unsafe { std::mem::zeroed() };
                let mut buf = vec![0u8; 8192];
                let mut found: *mut libc::group = std::ptr::null_mut();
                // SAFETY: as above.
                let rc = unsafe {
                    libc::getgrnam_r(
                        name.as_ptr(),
                        &mut grp,
                        buf.as_mut_ptr().cast(),
                        buf.len(),
                        &mut found,
                    )
                };
                if rc != 0 || found.is_null() {
                    return Err(format!("the group {g} does not exist on this machine"));
                }
                grp.gr_gid
            }
        };
        Ok((uid, gid))
    }

    /// Owner and mode of an open file, set on the descriptor: a link cannot send them to another file.
    fn set_on_fd(f: &std::fs::File, mode: u32, ids: (u32, u32)) -> Result<(), String> {
        // SAFETY: the descriptor belongs to `f`, which is open.
        if unsafe { libc::fchown(f.as_raw_fd(), ids.0, ids.1) } != 0 {
            return Err(io(
                "could not set the owner of a file",
                &std::io::Error::last_os_error(),
            ));
        }
        f.set_permissions(std::fs::Permissions::from_mode(mode))
            .map_err(|e| io("could not set the mode of a file", &e))
    }

    /// The check of a folder only root may use; `uid` is root's (the tests bring their own).
    pub(super) fn secure_dir_as(path: &str, create: bool, uid: u32) -> Result<bool, String> {
        let p = Path::new(path);
        match std::fs::symlink_metadata(p) {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if !create {
                    return Ok(false);
                }
                std::fs::DirBuilder::new()
                    .mode(0o700)
                    .create(p)
                    .map_err(|e| io("could not make the state folder", &e))?;
                std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700))
                    .map_err(|e| io("could not set the mode of the state folder", &e))?;
            }
            Err(e) => return Err(io("could not look at the state folder", &e)),
        }
        let m = std::fs::symlink_metadata(p)
            .map_err(|e| io("could not look at the state folder", &e))?;
        if !m.file_type().is_dir() {
            return Err("the state folder is not a plain folder (a link or a file)".into());
        }
        if m.uid() != uid {
            return Err("the state folder is not owned by root".into());
        }
        if m.mode() & 0o077 != 0 {
            return Err("the state folder can be used by others (its mode has to be 0700)".into());
        }
        if let Some(parent) = p.parent().filter(|d| !d.as_os_str().is_empty()) {
            let pm = std::fs::metadata(parent)
                .map_err(|e| io("could not look at the folder above the state folder", &e))?;
            if pm.uid() != uid || pm.mode() & 0o022 != 0 {
                return Err(
                    "the folder above the state folder is not root's alone (not owned by root, or writable by others)"
                        .into(),
                );
            }
        }
        Ok(true)
    }

    /// An exclusive, non-blocking `flock` on the file; `Ok(None)` when another process holds it.
    pub(super) fn lock_file(path: &str) -> Result<Option<std::fs::File>, String> {
        let f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
            .map_err(|e| io("could not open the lock file", &e))?;
        // SAFETY: the descriptor belongs to `f`, which is open.
        if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(Some(f));
        }
        let e = std::io::Error::last_os_error();
        if e.raw_os_error() == Some(libc::EWOULDBLOCK) {
            Ok(None)
        } else {
            Err(io("could not lock", &e))
        }
    }

    /// The lock of this run: held until the process ends.
    static HELD: std::sync::Mutex<Option<std::fs::File>> = std::sync::Mutex::new(None);

    fn io(what: &str, e: &std::io::Error) -> String {
        format!("{what}: {}", e.kind())
    }

    impl Host for RealHost {
        fn is_root(&self) -> bool {
            // SAFETY: geteuid has no arguments and cannot fail.
            unsafe { libc::geteuid() == 0 }
        }

        fn exec(&self, cmd: &str, args: &[&str], env: &[(&str, &str)]) -> Option<Ran> {
            let bin = crate::doctor::resolve_bin(cmd)?;
            // nothing of the caller's environment reaches the command: a fixed PATH, `LC_ALL=C` and `LANG=C`, and what the step names
            let mut all: Vec<(&str, &str)> = vec![("PATH", crate::doctor::FIXED_PATH)];
            all.extend_from_slice(env);
            crate::doctor::run_clean(&bin, args, &all, EXEC_LIMIT)
        }

        fn read_bytes(&self, path: &str) -> Option<Vec<u8>> {
            std::fs::read(path).ok()
        }

        fn write_atomic(
            &self,
            path: &str,
            bytes: &[u8],
            mode: u32,
            owner: &str,
        ) -> Result<(), String> {
            let p = Path::new(path);
            let dir = p.parent().ok_or("a file needs a folder")?;
            let name = p
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or("a file needs a name")?;
            // a link at the target is not followed and not silently replaced: the admin's link stays, the step fails
            if self.is_symlink(path) {
                return Err("the path is a symbolic link; it was left alone".into());
            }
            let ids = owner_ids(owner)?;
            if !dir.exists() {
                self.ensure_dir(&dir.to_string_lossy(), 0o755)?;
            }
            let tmp = dir.join(format!(".{name}.stonewave-{}.tmp", rnd(6)?));
            let written = (|| -> Result<(), String> {
                // `create_new` is O_EXCL: a link at the temp name is not followed either
                let mut f = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .custom_flags(libc::O_NOFOLLOW)
                    .open(&tmp)
                    .map_err(|e| io("could not write a file", &e))?;
                f.write_all(bytes)
                    .and_then(|()| f.sync_all())
                    .map_err(|e| io("could not write a file", &e))?;
                set_on_fd(&f, mode, ids)
            })();
            let step = written.and_then(|()| {
                std::fs::rename(&tmp, p).map_err(|e| io("could not replace a file", &e))
            });
            if step.is_err() {
                let _ = std::fs::remove_file(&tmp);
            }
            step
        }

        fn set_mode_owner(&self, path: &str, mode: u32, owner: &str) -> Result<(), String> {
            let ids = owner_ids(owner)?;
            let f = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW)
                .open(path)
                .map_err(|e| io("could not open a file", &e))?;
            set_on_fd(&f, mode, ids)
        }

        fn remove_file(&self, path: &str) -> Result<(), String> {
            match std::fs::remove_file(path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(io("could not delete a file", &e)),
            }
        }

        fn ensure_dir(&self, path: &str, mode: u32) -> Result<(), String> {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(mode)
                .create(path)
                .map_err(|e| io("could not make a folder", &e))
        }

        fn remove_empty_dir(&self, path: &str) {
            let _ = std::fs::remove_dir(path);
        }

        fn secure_dir(&self, path: &str, create: bool) -> Result<bool, String> {
            secure_dir_as(path, create, 0)
        }

        fn is_symlink(&self, path: &str) -> bool {
            std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
        }

        fn lock(&self, path: &str) -> Result<bool, String> {
            let mut held = HELD.lock().map_err(|_| "the lock is not usable")?;
            if held.is_some() {
                return Ok(true);
            }
            match lock_file(path)? {
                Some(f) => {
                    *held = Some(f);
                    Ok(true)
                }
                None => Ok(false),
            }
        }

        fn make_private_dir(&self) -> Result<String, String> {
            for _ in 0..5 {
                let path = format!("/tmp/stonewave-{}", rnd(8)?);
                match std::fs::DirBuilder::new().mode(0o700).create(&path) {
                    Ok(()) => return Ok(path),
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(io("could not make a temp folder", &e)),
                }
            }
            Err("could not make a temp folder".into())
        }

        fn remove_private_dir(&self, path: &str) {
            let plain = path.len() > "/tmp/stonewave-".len()
                && path.starts_with("/tmp/stonewave-")
                && !path.contains("..")
                && path[1..].matches('/').count() == 1;
            if plain {
                let _ = std::fs::remove_dir_all(path);
            }
        }

        fn random_hex(&self, bytes: u32) -> Result<String, String> {
            rnd(bytes as usize)
        }
    }
}

#[cfg(not(unix))]
mod real {
    use super::*;

    const NO: &str = "this system cannot be changed by modules";

    impl Host for RealHost {
        fn is_root(&self) -> bool {
            false
        }
        fn exec(&self, _: &str, _: &[&str], _: &[(&str, &str)]) -> Option<Ran> {
            None
        }
        fn read_bytes(&self, _: &str) -> Option<Vec<u8>> {
            None
        }
        fn write_atomic(&self, _: &str, _: &[u8], _: u32, _: &str) -> Result<(), String> {
            Err(NO.into())
        }
        fn set_mode_owner(&self, _: &str, _: u32, _: &str) -> Result<(), String> {
            Err(NO.into())
        }
        fn remove_file(&self, _: &str) -> Result<(), String> {
            Err(NO.into())
        }
        fn ensure_dir(&self, _: &str, _: u32) -> Result<(), String> {
            Err(NO.into())
        }
        fn remove_empty_dir(&self, _: &str) {}
        fn secure_dir(&self, _: &str, _: bool) -> Result<bool, String> {
            Err(NO.into())
        }
        fn is_symlink(&self, _: &str) -> bool {
            false
        }
        fn lock(&self, _: &str) -> Result<bool, String> {
            Err(NO.into())
        }
        fn make_private_dir(&self) -> Result<String, String> {
            Err(NO.into())
        }
        fn remove_private_dir(&self, _: &str) {}
        fn random_hex(&self, _: u32) -> Result<String, String> {
            Err(NO.into())
        }
    }
}

// ---------------------------------------------------------------- results

/// A fixed sentence in both languages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Note(pub &'static str, pub &'static str);

impl Note {
    fn pick(self, lang: Lang) -> &'static str {
        lang.pick(self.1, self.0)
    }
}

const NOTE_NO_FIREWALL: Note = Note(
    "ufw is not installed: no firewall is managed, nothing was done",
    "ufw ist nicht installiert: keine Firewall wird verwaltet, nichts wurde getan",
);
const NOTE_RELOADED: Note = Note(
    "the unit was reloaded because a file it uses changed",
    "die Unit wurde neu geladen, weil sich eine Datei von ihr geändert hat",
);
const NOTE_MODE_FIXED: Note = Note(
    "the mode and owner of the secret file were set; its content was not touched",
    "Rechte und Besitzer der Geheimnis-Datei wurden gesetzt; der Inhalt blieb unberührt",
);
const NOTE_RULE_EXISTED: Note = Note(
    "ufw already had this rule; it is not recorded as set up by this module",
    "ufw hatte diese Regel schon; sie gilt nicht als von diesem Modul eingerichtet",
);

/// What happened to one step.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Outcome {
    /// Already in the wanted state; nothing done.
    Unchanged,
    Applied,
    /// A dry run: this step would change something.
    WouldChange,
    /// The step does not apply on this machine (no ufw). Not a failure.
    Skipped,
    Failed,
    /// An earlier step failed, so this one was not tried.
    NotRun,
    // remove only:
    #[default]
    Removed,
    /// `on_remove` says keep, or the data stays.
    Kept,
    /// A file that changed since the apply, or a rule that is gone already: left as it is.
    LeftInPlace,
    WouldRemove,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Unchanged => "unchanged",
            Outcome::Applied => "applied",
            Outcome::WouldChange => "would_change",
            Outcome::Skipped => "skipped",
            Outcome::Failed => "failed",
            Outcome::NotRun => "not_run",
            Outcome::Removed => "removed",
            Outcome::Kept => "kept",
            Outcome::LeftInPlace => "left_in_place",
            Outcome::WouldRemove => "would_remove",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepResult {
    pub id: String,
    pub kind: &'static str,
    /// What the check said right before the step (apply only).
    pub before: Option<Status>,
    pub outcome: Outcome,
    pub note: Option<Note>,
    /// For a failed step: a fixed sentence, and for a command that failed its exit code and the last lines of its error output (cleaned).
    pub error: Option<String>,
}

/// Why a command was refused before anything happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    PlanHashMissing,
    PlanHashMismatch,
    NeedsRoot,
    ParamsMissing,
    PathNotAllowed,
    StateUnreadable,
    StateOtherVersion,
    /// The state folder is not root's alone (or could not be made): nothing in it can be trusted.
    StateDirUnsafe,
    /// The state file names something this module's apply could never have recorded.
    StateInvalid,
    /// Another apply or remove is running.
    Busy,
}

impl Refusal {
    pub fn as_str(self) -> &'static str {
        match self {
            Refusal::PlanHashMissing => "plan_hash_missing",
            Refusal::PlanHashMismatch => "plan_hash_mismatch",
            Refusal::NeedsRoot => "needs_root",
            Refusal::ParamsMissing => "params_missing",
            Refusal::PathNotAllowed => "path_not_allowed",
            Refusal::StateUnreadable => "state_unreadable",
            Refusal::StateOtherVersion => "state_other_version",
            Refusal::StateDirUnsafe => "state_dir_unsafe",
            Refusal::StateInvalid => "state_invalid",
            Refusal::Busy => "busy",
        }
    }

    pub fn note(self) -> Note {
        match self {
            Refusal::PlanHashMissing => Note(
                "--plan-hash is needed: run `stonewave module plan` (or `module apply --dry-run`) and pass its hash",
                "--plan-hash ist nötig: `stonewave module plan` (oder `module apply --dry-run`) zeigt den Hash",
            ),
            Refusal::PlanHashMismatch => Note(
                "the plan on this machine does not have the hash you gave: nothing was changed (module, version or parameters differ from the plan that was shown)",
                "der Plan auf diesem Rechner hat nicht den angegebenen Hash: nichts wurde geändert (Modul, Version oder Parameter weichen vom gezeigten Plan ab)",
            ),
            Refusal::NeedsRoot => Note(
                "this needs root: run it with sudo; nothing was changed",
                "dafür braucht es root: mit sudo ausführen; nichts wurde geändert",
            ),
            Refusal::ParamsMissing => Note(
                "a parameter the plan needs was not given; nothing was changed",
                "ein Parameter, den der Plan braucht, fehlt; nichts wurde geändert",
            ),
            Refusal::PathNotAllowed => Note(
                "a step names a path that is not on the module's allowed_paths (a bug in the module); nothing was changed",
                "ein Schritt nennt einen Pfad, der nicht in allowed_paths des Moduls steht (ein Fehler im Modul); nichts wurde geändert",
            ),
            Refusal::StateUnreadable => Note(
                "the state file of this module could not be read or is not valid; nothing was changed",
                "die Zustandsdatei dieses Moduls ließ sich nicht lesen oder ist ungültig; nichts wurde geändert",
            ),
            Refusal::StateOtherVersion => Note(
                "the state file was written by another version of this module; remove it with that version first; nothing was changed",
                "die Zustandsdatei stammt von einer anderen Version dieses Moduls; zuerst mit jener Version entfernen; nichts wurde geändert",
            ),
            Refusal::StateDirUnsafe => Note(
                "the state folder /var/lib/stonewave-modules is not safe (it has to be a plain folder owned by root with mode 0700, in a folder only root can write to), or it could not be made; nothing was changed",
                "der Zustandsordner /var/lib/stonewave-modules ist nicht sicher (er muss ein normaler, root gehörender Ordner mit Modus 0700 sein, in einem Ordner, den nur root beschreiben kann) oder ließ sich nicht anlegen; nichts wurde geändert",
            ),
            Refusal::StateInvalid => Note(
                "the state file names a path, a backup, an owner or a mode that this module could not have recorded; it is not trusted and nothing was changed",
                "die Zustandsdatei nennt einen Pfad, ein Backup, einen Besitzer oder einen Modus, den dieses Modul nicht eingetragen haben kann; ihr wird nicht vertraut, nichts wurde geändert",
            ),
            Refusal::Busy => Note(
                "another module apply or remove is running on this machine; nothing was changed",
                "ein anderes module apply oder remove läuft gerade auf diesem Rechner; nichts wurde geändert",
            ),
        }
    }

    /// The exit code: 2 a wrong command line, 3 the plan is not the one that was signed, 4 not for this caller, 1 anything else.
    pub fn exit_code(self) -> u8 {
        match self {
            Refusal::PlanHashMissing | Refusal::ParamsMissing => 2,
            Refusal::PlanHashMismatch => 3,
            Refusal::NeedsRoot => 4,
            _ => 1,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Finish {
    Refused(Refusal),
    /// A dry run: the plan was shown, nothing changed.
    Planned,
    /// Every step was already in the wanted state.
    Unchanged,
    Applied,
    /// A step failed, or the final check found a step not in the wanted state.
    Failed,
    Removed,
    NothingToRemove,
}

impl Finish {
    pub fn as_str(self) -> &'static str {
        match self {
            Finish::Refused(_) => "refused",
            Finish::Planned => "planned",
            Finish::Unchanged => "unchanged",
            Finish::Applied => "applied",
            Finish::Failed => "failed",
            Finish::Removed => "removed",
            Finish::NothingToRemove => "nothing_to_remove",
        }
    }
}

/// The report of an apply or a remove.
pub struct Report {
    pub schema: &'static str,
    pub module: String,
    pub version: String,
    pub params: BTreeMap<String, String>,
    /// `plan_hash` for an apply, the remove-plan hash for a remove.
    pub hash: String,
    pub dry_run: bool,
    pub result: Finish,
    pub steps: Vec<StepResult>,
    /// The check after an apply: one status per step (empty when it did not run).
    pub after: Vec<(String, Status)>,
    /// Remove only: backups that stay in the backup folder (the original of a file that was left in place, copies of hand edits).
    pub kept: Vec<String>,
}

impl Report {
    pub fn exit_code(&self) -> u8 {
        match self.result {
            Finish::Refused(r) => r.exit_code(),
            Finish::Failed => 1,
            _ => 0,
        }
    }

    fn refused(module: &Module, apply: bool, hash: String, why: Refusal, dry_run: bool) -> Report {
        Report {
            schema: if apply { APPLY_SCHEMA } else { REMOVE_SCHEMA },
            module: module.name.clone(),
            version: module.version.clone(),
            params: BTreeMap::new(),
            hash,
            dry_run,
            result: Finish::Refused(why),
            steps: Vec::new(),
            after: Vec::new(),
            kept: Vec::new(),
        }
    }
}

// ---------------------------------------------------------------- state

/// What an apply changed in one file.
#[derive(Clone, Debug, PartialEq, Eq)]
struct FileRec {
    path: String,
    /// The path was there when the apply began (so a backup was kept and a removal restores it).
    existed_before: bool,
    /// The backup file of the old content, in `<STATE_DIR>/<module>.backups/`.
    backup: Option<String>,
    orig_mode: Option<u32>,
    orig_owner: Option<String>,
    /// SHA-256 of what was written; `None` for a generated secret (it is never hashed).
    sha256: Option<String>,
    secret: bool,
    /// Copies of what stood in the file when a later apply repaired it and it was not what the apply had written (a hand edit). Never deleted.
    edits: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct StepState {
    id: String,
    kind: String,
    files: Vec<FileRec>,
    package_installed: bool,
    unit_enabled: bool,
    unit_started: bool,
    rule_added: bool,
}

impl StepState {
    fn is_empty(&self) -> bool {
        self.files.is_empty()
            && !self.package_installed
            && !self.unit_enabled
            && !self.unit_started
            && !self.rule_added
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct State {
    module: String,
    version: String,
    plan_hash: String,
    applied_at: u64,
    params: BTreeMap<String, String>,
    steps: Vec<StepState>,
}

impl State {
    fn entry(&mut self, id: &str, kind: &str) -> &mut StepState {
        if let Some(i) = self.steps.iter().position(|s| s.id == id) {
            return &mut self.steps[i];
        }
        self.steps.push(StepState {
            id: id.to_owned(),
            kind: kind.to_owned(),
            ..StepState::default()
        });
        self.steps.last_mut().expect("just pushed")
    }

    fn to_json(&self) -> Value {
        json!({
            "schema": STATE_SCHEMA,
            "module": self.module,
            "version": self.version,
            "plan_hash": self.plan_hash,
            "applied_at": self.applied_at,
            "params": self.params,
            "steps": self.steps.iter().map(|s| json!({
                "id": s.id,
                "kind": s.kind,
                "files": s.files.iter().map(|f| json!({
                    "path": f.path,
                    "existed_before": f.existed_before,
                    "backup": f.backup,
                    "orig_mode": f.orig_mode,
                    "orig_owner": f.orig_owner,
                    "sha256": f.sha256,
                    "secret": f.secret,
                    "edits": f.edits,
                })).collect::<Vec<_>>(),
                "package_installed": s.package_installed,
                "unit_enabled": s.unit_enabled,
                "unit_started": s.unit_started,
                "rule_added": s.rule_added,
            })).collect::<Vec<_>>(),
        })
    }

    fn from_json(v: &Value) -> Option<State> {
        let o = v.as_object()?;
        if o.get("schema")?.as_str()? != STATE_SCHEMA {
            return None;
        }
        let text =
            |m: &Map<String, Value>, k: &str| m.get(k).and_then(Value::as_str).map(str::to_owned);
        let flag = |m: &Map<String, Value>, k: &str| m.get(k).and_then(Value::as_bool);
        let mut steps = Vec::new();
        for s in o.get("steps")?.as_array()? {
            let m = s.as_object()?;
            let mut files = Vec::new();
            for f in m.get("files")?.as_array()? {
                let f = f.as_object()?;
                files.push(FileRec {
                    path: text(f, "path")?,
                    existed_before: flag(f, "existed_before")?,
                    backup: text(f, "backup"),
                    orig_mode: match f.get("orig_mode") {
                        None | Some(Value::Null) => None,
                        Some(m) => Some(u32::try_from(m.as_u64()?).ok()?),
                    },
                    orig_owner: text(f, "orig_owner"),
                    sha256: text(f, "sha256"),
                    secret: flag(f, "secret")?,
                    edits: match f.get("edits") {
                        None => Vec::new(),
                        Some(e) => e
                            .as_array()?
                            .iter()
                            .map(|x| x.as_str().map(str::to_owned))
                            .collect::<Option<Vec<_>>>()?,
                    },
                });
            }
            steps.push(StepState {
                id: text(m, "id")?,
                kind: text(m, "kind")?,
                files,
                package_installed: flag(m, "package_installed")?,
                unit_enabled: flag(m, "unit_enabled")?,
                unit_started: flag(m, "unit_started")?,
                rule_added: flag(m, "rule_added")?,
            });
        }
        let mut params = BTreeMap::new();
        for (k, v) in o.get("params")?.as_object()? {
            params.insert(k.clone(), v.as_str()?.to_owned());
        }
        Some(State {
            module: text(o, "module")?,
            version: text(o, "version")?,
            plan_hash: text(o, "plan_hash")?,
            applied_at: o.get("applied_at")?.as_u64()?,
            params,
            steps,
        })
    }
}

fn state_path(module: &str) -> String {
    format!("{STATE_DIR}/{module}.json")
}

fn backup_dir(module: &str) -> String {
    format!("{STATE_DIR}/{module}.backups")
}

/// A backup name this program makes: `<step id>-<12 hex of the path hash>.<n>` in the module's backup folder, nothing else.
fn backup_name_ok(name: &str, module: &str, step_id: &str) -> bool {
    let dir = backup_dir(module);
    let Some(file) = name.strip_prefix(&format!("{dir}/")) else {
        return false;
    };
    !file.is_empty()
        && file.len() <= 120
        && file.starts_with(&format!("{step_id}-"))
        && !file.starts_with('.')
        && !file.contains("..")
        && file
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// What `remove` reads back is only trusted when it is what an apply of this module could have written: every step is one of the module's, with
/// its kind; every path is one the step touches and is on `allowed_paths`; every backup is a plain name in the module's backup folder; an owner
/// is a `user:group` of the manifest's form (it ends up in a command line) and a mode has no set-id bits.
fn state_valid(module: &Module, st: &State) -> bool {
    st.steps.iter().all(|s| {
        let Some(step) = module.steps.iter().find(|m| m.id == s.id) else {
            return false;
        };
        let touches = step.touches();
        step.kind_name() == s.kind
            && s.files.iter().all(|f| {
                !f.path.contains("..")
                    && module.allowed_paths.contains(&f.path)
                    && touches.contains(&format!("path:{}", f.path))
                    && f.backup
                        .iter()
                        .chain(f.edits.iter())
                        .all(|b| backup_name_ok(b, &module.name, &s.id))
                    && f.orig_owner.as_deref().is_none_or(templates::valid_owner)
                    && f.orig_mode.is_none_or(|m| m <= 0o777)
                    && f.sha256
                        .as_deref()
                        .is_none_or(|h| h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit()))
            })
    })
}

/// The state of a module: `Ok(None)` when there is none, `Err` when there is one that cannot be read, is not for this module and version, or
/// is not trusted. The state folder is checked first, on every use.
fn load_state(host: &dyn Host, module: &Module) -> Result<Option<State>, Refusal> {
    match host.secure_dir(STATE_DIR, false) {
        Ok(true) => {}
        Ok(false) => return Ok(None),
        Err(_) => return Err(Refusal::StateDirUnsafe),
    }
    match host.presence(&state_path(&module.name)) {
        Presence::Absent => return Ok(None),
        Presence::Unknown => return Err(Refusal::StateUnreadable),
        Presence::Present => {}
    }
    if host.is_symlink(&state_path(&module.name)) {
        return Err(Refusal::StateInvalid);
    }
    let bytes = host
        .read_bytes(&state_path(&module.name))
        .ok_or(Refusal::StateUnreadable)?;
    let v: Value = serde_json::from_slice(&bytes).map_err(|_| Refusal::StateUnreadable)?;
    let st = State::from_json(&v).ok_or(Refusal::StateUnreadable)?;
    if st.module != module.name {
        return Err(Refusal::StateUnreadable);
    }
    if st.version != module.version {
        return Err(Refusal::StateOtherVersion);
    }
    if !state_valid(module, &st) {
        return Err(Refusal::StateInvalid);
    }
    Ok(Some(st))
}

fn save_state(host: &dyn Host, st: &State) -> Result<(), String> {
    host.secure_dir(STATE_DIR, true)?;
    let text = format!("{}\n", st.to_json());
    host.write_atomic(&state_path(&st.module), text.as_bytes(), 0o600, ROOT)
}

// ---------------------------------------------------------------- small helpers

fn sha(bytes: &[u8]) -> String {
    crate::relay::sha256_hex(bytes)
}

/// The last lines of a command's error output, with control characters removed and cut short.
fn tail(text: &str) -> String {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let from = lines.len().saturating_sub(5);
    let joined = lines[from..].join(" | ");
    let clean: String = joined
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(500)
        .collect();
    clean
}

fn failed(what: &str, r: Option<&Ran>) -> String {
    match r {
        None => format!("{what}: the command did not run (not found, or it took too long)"),
        Some(r) => {
            let code = r.code.map_or("none".to_owned(), |c| c.to_string());
            let t = tail(&r.stderr);
            if t.is_empty() {
                format!("{what}: failed (exit code {code})")
            } else {
                format!("{what}: failed (exit code {code}): {t}")
            }
        }
    }
}

fn exec_ok(
    host: &dyn Host,
    what: &str,
    cmd: &str,
    args: &[&str],
    env: &[(&str, &str)],
) -> Result<Ran, String> {
    match host.exec(cmd, args, env) {
        Some(r) if r.code == Some(0) => Ok(r),
        other => Err(failed(what, other.as_ref())),
    }
}

const APT_ENV: &[(&str, &str)] = &[("DEBIAN_FRONTEND", "noninteractive")];

/// Options of every `apt-get` call that changes something: wait for the dpkg lock (an automatic update often holds it for minutes on a new
/// server) and keep a configuration file the admin changed instead of asking (there is no one to ask).
const APT_OPTS: &[&str] = &[
    "-o",
    "DPkg::Lock::Timeout=120",
    "-o",
    "Dpkg::Options::=--force-confdef",
    "-o",
    "Dpkg::Options::=--force-confold",
];

/// `apt-get <verb> <APT_OPTS> <rest>`.
fn apt_args<'a>(verb: &'a str, rest: &[&'a str]) -> Vec<&'a str> {
    let mut v = vec![verb];
    v.extend_from_slice(APT_OPTS);
    v.extend_from_slice(rest);
    v
}

/// Mode and owner of a file as `stat` says it.
fn meta_of(host: &dyn Host, path: &str) -> Option<(u32, String)> {
    let r = host.run_fixed("stat", &["-c", "%a:%U:%G", path])?;
    if r.code != Some(0) {
        return None;
    }
    let (m, o) = r.stdout.trim().split_once(':')?;
    Some((u32::from_str_radix(m, 8).ok()?, o.to_owned()))
}

fn plain(step: &Step) -> StepResult {
    StepResult {
        id: step.id.clone(),
        kind: step.kind_name(),
        before: None,
        outcome: Outcome::NotRun,
        note: None,
        error: None,
    }
}

/// `(enabled, active)` of a unit as systemd says it now.
fn unit_state(host: &dyn Host, unit: &str) -> (bool, bool) {
    let word = |args: &[&str]| {
        host.run_fixed("systemctl", args)
            .and_then(|r| r.stdout.split_whitespace().next().map(str::to_owned))
    };
    (
        word(&["is-enabled", unit]).as_deref() == Some("enabled"),
        word(&["is-active", unit]).as_deref() == Some("active"),
    )
}

// ---------------------------------------------------------------- apply

struct Run<'a> {
    host: &'a dyn Host,
    module: &'a Module,
    params: &'a BTreeMap<String, String>,
    state: State,
    /// Whether each path of the module was there when the apply began.
    before: BTreeMap<String, bool>,
    /// A file a unit uses changed: the units that run are reloaded.
    reload: bool,
}

/// What one step did.
#[derive(Default)]
struct Done {
    changed: bool,
    skipped: bool,
    note: Option<Note>,
}

impl Run<'_> {
    fn save(&self) -> Result<(), String> {
        save_state(self.host, &self.state)
    }

    /// A name in the backup folder that is not taken: `<step id>-<hash of the path>.<n>`. A backup is never overwritten.
    fn free_backup_name(&self, step: &Step, path: &str) -> Result<String, String> {
        let dir = backup_dir(&self.module.name);
        let stem = format!("{}-{}", step.id, &sha(path.as_bytes())[..12]);
        for n in 1..1000 {
            let name = format!("{dir}/{stem}.{n}");
            if self.host.presence(&name) == Presence::Absent {
                return Ok(name);
            }
        }
        Err("there are too many backups of one file".into())
    }

    /// Writes `bytes` as a new backup of `path` and returns its name.
    fn keep_copy(&self, step: &Step, path: &str, bytes: &[u8]) -> Result<String, String> {
        self.host.secure_dir(STATE_DIR, true)?;
        self.host.secure_dir(&backup_dir(&self.module.name), true)?;
        let name = self.free_backup_name(step, path)?;
        self.host.write_atomic(&name, bytes, 0o600, ROOT)?;
        Ok(name)
    }

    /// Puts `bytes` at `path` (atomically, with this mode and owner) unless it is that already. Keeps a backup of what was there when the apply
    /// began, once, and a copy of what was there when it is not what an earlier apply wrote (a hand edit), and records what was written.
    /// Returns whether anything changed. A path that is a symbolic link is refused.
    fn put_file(
        &mut self,
        step: &Step,
        path: &str,
        bytes: &[u8],
        mode: u32,
        owner: &str,
    ) -> Result<bool, String> {
        if self.host.is_symlink(path) {
            return Err("a path of the module is a symbolic link; it was left alone".into());
        }
        let there = match self.host.presence(path) {
            Presence::Absent => None,
            Presence::Present => Some(
                self.host
                    .read_bytes(path)
                    .ok_or("a file that is in the way could not be read")?,
            ),
            Presence::Unknown => return Err("a path could not be looked at".into()),
        };
        if there.as_deref() == Some(bytes)
            && meta_of(self.host, path).is_some_and(|(m, o)| m == mode && o == owner)
        {
            return Ok(false);
        }
        let known = self
            .state
            .steps
            .iter()
            .any(|s| s.id == step.id && s.files.iter().any(|f| f.path == path));
        if !known {
            let existed = self.before.get(path).copied().unwrap_or(true);
            let mut rec = FileRec {
                path: path.to_owned(),
                existed_before: existed,
                backup: None,
                orig_mode: None,
                orig_owner: None,
                sha256: None,
                secret: false,
                edits: Vec::new(),
            };
            if existed && let Some(old) = &there {
                rec.backup = Some(self.keep_copy(step, path, old)?);
                if let Some((m, o)) = meta_of(self.host, path) {
                    rec.orig_mode = Some(m & 0o777);
                    rec.orig_owner = Some(o);
                }
            }
            self.state.entry(&step.id, step.kind_name()).files.push(rec);
            // the record is on disk before the file is touched: a crash in between leaves a backup and a state, never a lost file
            self.save()?;
        } else if let Some(old) = &there {
            let recorded = self
                .state
                .steps
                .iter()
                .find(|s| s.id == step.id)
                .and_then(|s| s.files.iter().find(|f| f.path == path))
                .and_then(|f| f.sha256.clone());
            if recorded.as_deref() != Some(sha(old).as_str()) {
                // not what this module wrote last: somebody edited it. The edit is kept before it is overwritten.
                let name = self.keep_copy(step, path, old)?;
                if let Some(rec) = self
                    .state
                    .entry(&step.id, step.kind_name())
                    .files
                    .iter_mut()
                    .find(|f| f.path == path)
                {
                    rec.edits.push(name);
                }
                self.save()?;
            }
        }
        self.host.write_atomic(path, bytes, mode, owner)?;
        if let Some(rec) = self
            .state
            .entry(&step.id, step.kind_name())
            .files
            .iter_mut()
            .find(|f| f.path == path)
        {
            rec.sha256 = Some(sha(bytes));
        }
        self.save()?;
        Ok(true)
    }

    fn apt_repo(&mut self, step: &Step, f: &StepKind) -> Result<Done, String> {
        let StepKind::AptRepo {
            key_url,
            key_fingerprint,
            keyring_path,
            list_path,
            list_content,
        } = f
        else {
            unreachable!("an apt_repo step")
        };
        let host = self.host;
        let tmp = host.make_private_dir()?;
        let result = (|| -> Result<Vec<u8>, String> {
            let home = format!("{tmp}/gnupg");
            host.ensure_dir(&home, 0o700)?;
            let (armored, binary) = (format!("{tmp}/key.asc"), format!("{tmp}/key.gpg"));
            let env = [("GNUPGHOME", home.as_str())];
            exec_ok(
                host,
                "downloading the signing key",
                "curl",
                &[
                    "-q",
                    "-fsSL",
                    "--proto",
                    "=https",
                    "--proto-redir",
                    "=https",
                    "--max-time",
                    "120",
                    "-o",
                    &armored,
                    key_url,
                ],
                &[],
            )?;
            let show = |file: &str| -> Result<(), String> {
                let r = exec_ok(
                    host,
                    "reading the signing key",
                    "gpg",
                    &["--batch", "--no-tty", "--show-keys", "--with-colons", file],
                    &env,
                )?;
                match key_verdict(&r.stdout, key_fingerprint) {
                    KeyVerdict::Pinned => Ok(()),
                    KeyVerdict::Empty => Err("the downloaded file holds no OpenPGP key".into()),
                    KeyVerdict::Other => Err("the downloaded file holds a key that is not the pinned one (the set of primary keys has to be exactly the pinned fingerprint): nothing was installed".into()),
                    KeyVerdict::Expired => Err("the pinned signing key in the downloaded file has expired or was revoked: nothing was installed".into()),
                }
            };
            show(&armored)?;
            exec_ok(
                host,
                "converting the signing key",
                "gpg",
                &[
                    "--batch",
                    "--no-tty",
                    "--yes",
                    "--dearmor",
                    "--output",
                    &binary,
                    &armored,
                ],
                &env,
            )?;
            // what is installed is what was checked
            show(&binary)?;
            host.read_bytes(&binary)
                .ok_or_else(|| "the converted key could not be read".to_owned())
        })();
        let key = match result {
            Ok(k) => k,
            Err(e) => {
                host.remove_private_dir(&tmp);
                return Err(e);
            }
        };
        host.remove_private_dir(&tmp);
        self.put_file(step, keyring_path, &key, 0o644, ROOT)?;
        self.put_file(step, list_path, list_content.as_bytes(), 0o644, ROOT)?;
        // only apt itself knows whether it accepts the repository (an expired signing subkey shows up here and nowhere else)
        exec_ok(
            host,
            "apt-get update",
            "apt-get",
            &apt_args("update", &[]),
            APT_ENV,
        )
        .map_err(|e| {
            format!("{e}. The repository may not be accepted by apt (for example an expired signing subkey)")
        })?;
        Ok(Done {
            changed: true,
            ..Done::default()
        })
    }

    fn apt_package(&mut self, step: &Step, package: &str, before: Status) -> Result<Done, String> {
        let ours = before == Status::Missing;
        // what an earlier run recorded stays recorded when this run's install does not happen
        let recorded_before = self
            .state
            .steps
            .iter()
            .any(|s| s.id == step.id && s.package_installed);
        if ours {
            // the intent is on disk before the install: a crash in the middle still leaves a state that `remove` can act on
            self.state
                .entry(&step.id, step.kind_name())
                .package_installed = true;
            self.save()?;
        }
        let args = apt_args("install", &["-y", "--no-install-recommends", package]);
        if let Err(e) = exec_ok(self.host, "apt-get install", "apt-get", &args, APT_ENV) {
            // nothing was installed (not even half): the intent is taken back
            if ours && check_step(self.host, step, self.params).status == Status::Missing {
                self.state
                    .entry(&step.id, step.kind_name())
                    .package_installed = recorded_before;
                if self.state.entry(&step.id, step.kind_name()).is_empty() {
                    self.state.steps.retain(|s| s.id != step.id);
                }
                let _ = self.save();
            }
            return Err(e);
        }
        Ok(Done {
            changed: true,
            ..Done::default()
        })
    }

    fn file(&mut self, step: &Step, f: &StepKind, before: Status) -> Result<Done, String> {
        let StepKind::File {
            path,
            source,
            mode,
            owner,
        } = f
        else {
            unreachable!("a file step")
        };
        if !self.module.allowed_paths.iter().any(|a| a == path) {
            return Err("this path is not on the module's allowed_paths".into());
        }
        match source {
            FileSource::Template { .. } => {
                let text = step
                    .rendered(self.params)
                    .ok()
                    .flatten()
                    .ok_or("the file could not be rendered")?;
                let changed = self.put_file(step, path, text.as_bytes(), *mode, owner)?;
                if changed {
                    self.reload = true;
                }
                Ok(Done {
                    changed,
                    ..Done::default()
                })
            }
            FileSource::Secret { bytes } => {
                if self.host.is_symlink(path) {
                    return Err("a path of the module is a symbolic link; it was left alone".into());
                }
                if self.host.presence(path) == Presence::Absent {
                    let value = self.host.random_hex(*bytes)?;
                    let existed = self.before.get(path).copied().unwrap_or(false);
                    self.state
                        .entry(&step.id, step.kind_name())
                        .files
                        .push(FileRec {
                            path: path.clone(),
                            existed_before: existed,
                            backup: None,
                            orig_mode: None,
                            orig_owner: None,
                            sha256: None,
                            secret: true,
                            edits: Vec::new(),
                        });
                    self.save()?;
                    self.host
                        .write_atomic(path, value.as_bytes(), *mode, owner)?;
                    self.reload = true;
                    Ok(Done {
                        changed: true,
                        ..Done::default()
                    })
                } else if before == Status::Ok {
                    Ok(Done::default())
                } else {
                    // never write a secret again: only repair the mode and the owner
                    self.host.set_mode_owner(path, *mode, owner)?;
                    Ok(Done {
                        changed: true,
                        note: Some(NOTE_MODE_FIXED),
                        ..Done::default()
                    })
                }
            }
        }
    }

    fn unit(
        &mut self,
        step: &Step,
        unit: &str,
        start: bool,
        before: Status,
    ) -> Result<Done, String> {
        let host = self.host;
        let (_, was_active) = unit_state(host, unit);
        if before != Status::Ok {
            let mut args = vec!["enable"];
            if start {
                args.push("--now");
            }
            args.push(unit);
            // the intent first, then the command (a crash in between is handled by `remove`, which looks at the real state). What an
            // earlier run recorded stays: a unit that run enabled is still ours when this run meets it enabled but stopped.
            let (was_enabled_by_us, was_started_by_us) = self
                .state
                .steps
                .iter()
                .find(|s| s.id == step.id)
                .map_or((false, false), |s| (s.unit_enabled, s.unit_started));
            let (will_enable, will_start) = (before == Status::Missing, start && !was_active);
            let e = self.state.entry(&step.id, step.kind_name());
            e.unit_enabled = was_enabled_by_us || will_enable;
            e.unit_started = was_started_by_us || will_start;
            self.save()?;
            if let Err(err) = exec_ok(host, "systemctl enable", "systemctl", &args, &[]) {
                // only this run's part of the intent is taken back, and only where the command did not do it
                let (en, act) = unit_state(host, unit);
                let e = self.state.entry(&step.id, step.kind_name());
                e.unit_enabled = was_enabled_by_us || (will_enable && en);
                e.unit_started = was_started_by_us || (will_start && act);
                if e.is_empty() {
                    self.state.steps.retain(|s| s.id != step.id);
                }
                let _ = self.save();
                return Err(err);
            }
            if self.state.entry(&step.id, step.kind_name()).is_empty() {
                self.state.steps.retain(|s| s.id != step.id);
                self.save()?;
            }
            return Ok(Done {
                changed: true,
                ..Done::default()
            });
        }
        if self.reload && start && was_active {
            exec_ok(
                host,
                "systemctl reload-or-restart",
                "systemctl",
                &["reload-or-restart", unit],
                &[],
            )?;
            return Ok(Done {
                changed: true,
                note: Some(NOTE_RELOADED),
                ..Done::default()
            });
        }
        Ok(Done::default())
    }

    fn firewall(&mut self, step: &Step, port: u16, proto: &str) -> Result<Done, String> {
        match self.host.presence(UFW) {
            Presence::Absent => {
                return Ok(Done {
                    skipped: true,
                    note: Some(NOTE_NO_FIREWALL),
                    ..Done::default()
                });
            }
            Presence::Unknown => {
                return Err("whether ufw is installed could not be looked at".into());
            }
            Presence::Present => {}
        }
        let rule = format!("{port}/{proto}");
        // the intent first; "Rule added" confirms it, "Skipping adding existing rule" takes it back (that rule was somebody else's and must
        // survive a removal). A rule that an earlier run recorded stays recorded: this run only withdraws what it set itself.
        let ours_already = self
            .state
            .steps
            .iter()
            .any(|s| s.id == step.id && s.rule_added);
        self.state.entry(&step.id, step.kind_name()).rule_added = true;
        self.save()?;
        let r = match exec_ok(self.host, "ufw allow", "ufw", &["allow", &rule], &[]) {
            Ok(r) => r,
            Err(e) => {
                if !ours_already {
                    self.state.steps.retain(|s| s.id != step.id);
                }
                let _ = self.save();
                return Err(e);
            }
        };
        if r.stdout.contains("Rule added") {
            Ok(Done {
                changed: true,
                ..Done::default()
            })
        } else {
            if !ours_already {
                self.state.steps.retain(|s| s.id != step.id);
            }
            self.save()?;
            Ok(Done {
                changed: false,
                note: Some(NOTE_RULE_EXISTED),
                ..Done::default()
            })
        }
    }
}

/// Every path a step touches has to be on the module's `allowed_paths`.
fn paths_allowed(module: &Module) -> bool {
    module.steps.iter().all(|s| {
        s.touches()
            .iter()
            .filter_map(|t| t.strip_prefix("path:"))
            .all(|p| module.allowed_paths.iter().any(|a| a == p))
    })
}

/// `apply`: see the module comment. `given` is the `--plan-hash`; with `dry_run` it may be left out (the plan is shown and nothing changes).
pub fn apply(
    host: &dyn Host,
    module: &Module,
    params: &BTreeMap<String, String>,
    given: Option<&str>,
    dry_run: bool,
) -> Report {
    let refuse = |hash: String, why| Report {
        params: params.clone(),
        ..Report::refused(module, true, hash, why, dry_run)
    };
    let hash = match plan_hash(module, params) {
        Ok((h, _)) => h,
        Err(_) => return refuse(String::new(), Refusal::ParamsMissing),
    };
    match given {
        Some(g) if g != hash => return refuse(hash, Refusal::PlanHashMismatch),
        None if !dry_run => return refuse(hash, Refusal::PlanHashMissing),
        _ => {}
    }
    let mut report = Report {
        schema: APPLY_SCHEMA,
        module: module.name.clone(),
        version: module.version.clone(),
        params: params.clone(),
        hash: hash.clone(),
        dry_run,
        result: Finish::Unchanged,
        steps: Vec::new(),
        after: Vec::new(),
        kept: Vec::new(),
    };
    if dry_run {
        for step in &module.steps {
            let f = check_step(host, step, params);
            let mut r = plain(step);
            r.before = Some(f.status);
            r.outcome = if f.status == Status::Ok {
                Outcome::Unchanged
            } else {
                Outcome::WouldChange
            };
            report.steps.push(r);
        }
        report.result = Finish::Planned;
        return report;
    }
    if !host.is_root() {
        return refuse(hash, Refusal::NeedsRoot);
    }
    if !paths_allowed(module) {
        return refuse(hash, Refusal::PathNotAllowed);
    }
    if let Err(why) = guard(host, true) {
        return refuse(hash, why);
    }
    let state = match load_state(host, module) {
        Ok(Some(mut s)) => {
            s.plan_hash = hash.clone();
            s.params = params.clone();
            s
        }
        Ok(None) => State {
            module: module.name.clone(),
            version: module.version.clone(),
            plan_hash: hash.clone(),
            applied_at: host.now_secs(),
            params: params.clone(),
            steps: Vec::new(),
        },
        Err(why) => return refuse(hash, why),
    };
    let before: BTreeMap<String, bool> = module
        .allowed_paths
        .iter()
        .map(|p| (p.clone(), host.presence(p) != Presence::Absent))
        .collect();
    let mut run = Run {
        host,
        module,
        params,
        state,
        before,
        reload: false,
    };
    let mut stopped = false;
    for step in &module.steps {
        let mut r = plain(step);
        if stopped {
            report.steps.push(r);
            continue;
        }
        let finding = check_step(host, step, params);
        r.before = Some(finding.status);
        let ufw_absent = matches!(step.kind, StepKind::FirewallAllow { .. })
            && host.presence(UFW) == Presence::Absent;
        // a unit that is fine still has to hear about a changed file; a firewall step on a machine without ufw is reported, not skipped silently
        let needed = finding.status != Status::Ok
            || ufw_absent
            || (run.reload && matches!(step.kind, StepKind::UnitEnabled { start: true, .. }));
        if !needed {
            r.outcome = Outcome::Unchanged;
            report.steps.push(r);
            continue;
        }
        let done = match &step.kind {
            StepKind::AptRepo { .. } => run.apt_repo(step, &step.kind),
            StepKind::AptPackage { package } => run.apt_package(step, package, finding.status),
            StepKind::File { .. } => run.file(step, &step.kind, finding.status),
            StepKind::UnitEnabled { unit, start } => run.unit(step, unit, *start, finding.status),
            StepKind::FirewallAllow { port, proto } => run.firewall(step, *port, proto_str(*proto)),
        };
        match done {
            Ok(d) => {
                r.note = d.note;
                r.outcome = if d.skipped {
                    Outcome::Skipped
                } else if d.changed {
                    Outcome::Applied
                } else {
                    Outcome::Unchanged
                };
            }
            Err(e) => {
                r.outcome = Outcome::Failed;
                r.error = Some(e);
                stopped = true;
            }
        }
        report.steps.push(r);
    }
    let after = templates::check(host, module, params);
    report.after = after
        .steps
        .iter()
        .map(|c| (c.step.id.clone(), c.finding.status))
        .collect();
    let all_ok = report.after.iter().all(|(_, s)| *s == Status::Ok);
    let changed = report.steps.iter().any(|s| s.outcome == Outcome::Applied);
    report.result = if stopped || !all_ok {
        Finish::Failed
    } else if changed {
        Finish::Applied
    } else {
        Finish::Unchanged
    };
    report
}

/// The state folder is made (apply) or looked at (remove) and checked, and the lock is taken: one run at a time. `Ok(false)`: remove found no
/// state folder, so there is nothing to look at.
fn guard(host: &dyn Host, create: bool) -> Result<bool, Refusal> {
    match host.secure_dir(STATE_DIR, create) {
        Ok(true) => {}
        Ok(false) => return Ok(false),
        Err(_) => return Err(Refusal::StateDirUnsafe),
    }
    match host.lock(LOCK_FILE) {
        Ok(true) => Ok(true),
        Ok(false) => Err(Refusal::Busy),
        Err(_) => Err(Refusal::StateDirUnsafe),
    }
}

fn proto_str(p: templates::Proto) -> &'static str {
    match p {
        templates::Proto::Tcp => "tcp",
        templates::Proto::Udp => "udp",
    }
}

// ---------------------------------------------------------------- remove

/// `remove`: see the module comment. `given` is the remove-plan hash; with `dry_run` it may be left out.
pub fn remove(host: &dyn Host, module: &Module, given: Option<&str>, dry_run: bool) -> Report {
    let hash = remove_plan_hash(module);
    let refuse = |why| Report::refused(module, false, hash.clone(), why, dry_run);
    match given {
        Some(g) if g != hash => return refuse(Refusal::PlanHashMismatch),
        None if !dry_run => return refuse(Refusal::PlanHashMissing),
        _ => {}
    }
    // also for a dry run: what a remove would undo is in the state folder, and only root can read that (a caller who is not root would be
    // told "state unreadable", which looks like a damaged file)
    if !host.is_root() {
        return refuse(Refusal::NeedsRoot);
    }
    let mut report = Report {
        schema: REMOVE_SCHEMA,
        module: module.name.clone(),
        version: module.version.clone(),
        params: BTreeMap::new(),
        hash: hash.clone(),
        dry_run,
        result: Finish::Removed,
        steps: Vec::new(),
        after: Vec::new(),
        kept: Vec::new(),
    };
    if !dry_run {
        match guard(host, false) {
            Ok(true) => {}
            Ok(false) => {
                report.result = Finish::NothingToRemove;
                return report;
            }
            Err(why) => return refuse(why),
        }
    }
    let mut state = match load_state(host, module) {
        Ok(Some(s)) => s,
        Ok(None) => {
            report.result = Finish::NothingToRemove;
            return report;
        }
        Err(why) => return refuse(why),
    };
    // reverse manifest order; a state entry the manifest does not know cannot be undone safely
    let mut order: Vec<(usize, StepState)> = Vec::new();
    for s in &state.steps {
        match module.steps.iter().position(|m| m.id == s.id) {
            Some(i) if module.steps[i].kind_name() == s.kind => order.push((i, s.clone())),
            _ => return refuse(Refusal::StateUnreadable),
        }
    }
    order.sort_by_key(|(i, _)| std::cmp::Reverse(*i));
    if dry_run {
        for (i, _) in &order {
            let step = &module.steps[*i];
            let mut r = plain(step);
            r.outcome = if step.on_remove == "keep" {
                Outcome::Kept
            } else {
                Outcome::WouldRemove
            };
            report.steps.push(r);
        }
        report.result = Finish::Planned;
        return report;
    }
    let mut stopped = false;
    for (i, s) in &order {
        let step = &module.steps[*i];
        let mut r = plain(step);
        if stopped {
            report.steps.push(r);
            continue;
        }
        let res = if step.on_remove == "keep" {
            // the step stays as it is, and so do the copies of what it replaced
            Ok(Undone {
                outcome: Outcome::Kept,
                kept: s
                    .files
                    .iter()
                    .flat_map(|f| f.backup.iter().chain(f.edits.iter()).cloned())
                    .collect(),
                ..Undone::default()
            })
        } else {
            undo(host, module, step, s)
        };
        match res {
            Ok(u) => {
                r.outcome = u.outcome;
                r.note = u.note;
                state.steps.retain(|x| x.id != s.id);
                // what is left is still on disk, so a later remove can finish
                if !state.steps.is_empty()
                    && let Err(e) = save_state(host, &state)
                {
                    r.outcome = Outcome::Failed;
                    r.error = Some(e);
                    stopped = true;
                }
                if !stopped {
                    // the backup of a file that was put back or deleted has done its job; the others stay, and the report says where
                    for b in &u.delete {
                        let _ = host.remove_file(b);
                    }
                    report.kept.extend(u.kept);
                }
            }
            Err(e) => {
                r.outcome = Outcome::Failed;
                r.error = Some(e);
                stopped = true;
            }
        }
        report.steps.push(r);
    }
    if stopped {
        report.result = Finish::Failed;
        return report;
    }
    // everything is handled: the state file goes (a backup folder with something kept in it stays)
    host.remove_empty_dir(&backup_dir(&module.name));
    if let Err(e) = host.remove_file(&state_path(&module.name)) {
        report.result = Finish::Failed;
        report.steps.push(StepResult {
            id: "state".into(),
            kind: "state",
            before: None,
            outcome: Outcome::Failed,
            note: None,
            error: Some(e),
        });
    }
    report
}

/// What undoing one step did.
#[derive(Default)]
struct Undone {
    outcome: Outcome,
    note: Option<Note>,
    /// Backups that are not needed any more.
    delete: Vec<String>,
    /// Backups that stay.
    kept: Vec<String>,
}

/// Undoes one step from what the state file says. What the state says is an intent as much as a fact (it is written before the command), so
/// the real state is looked at again before anything is undone.
fn undo(host: &dyn Host, module: &Module, step: &Step, s: &StepState) -> Result<Undone, String> {
    let none = BTreeMap::new();
    let simple = |outcome, note| Undone {
        outcome,
        note,
        ..Undone::default()
    };
    match &step.kind {
        StepKind::AptRepo { .. } | StepKind::File { .. } => {
            let mut u = Undone::default();
            for f in &s.files {
                let o = undo_file(host, f)?;
                match o {
                    Outcome::Removed => u.delete.extend(f.backup.iter().cloned()),
                    Outcome::LeftInPlace => u.kept.extend(f.backup.iter().cloned()),
                    _ => {}
                }
                u.kept.extend(f.edits.iter().cloned());
                if o != Outcome::Removed {
                    u.outcome = o;
                }
            }
            Ok(u)
        }
        StepKind::AptPackage { package } => {
            if !s.package_installed || check_step(host, step, &none).status == Status::Missing {
                return Ok(simple(Outcome::Kept, None));
            }
            // `remove`, not `purge`: configuration files the package keeps stay, as does anything it created
            exec_ok(
                host,
                "apt-get remove",
                "apt-get",
                &apt_args("remove", &["-y", package]),
                APT_ENV,
            )?;
            // taking a package off masks the services it brought (`systemctl is-enabled` says `masked`, the unit file is gone): the units this
            // module manages are unmasked again, so that the machine looks as it did before the package came
            for u in module.steps.iter().filter_map(|m| match &m.kind {
                StepKind::UnitEnabled { unit, .. } => Some(unit.as_str()),
                _ => None,
            }) {
                let masked = host
                    .run_fixed("systemctl", &["is-enabled", u])
                    .is_some_and(|r| r.stdout.split_whitespace().next() == Some("masked"));
                if masked {
                    exec_ok(host, "systemctl unmask", "systemctl", &["unmask", u], &[])?;
                }
            }
            Ok(simple(Outcome::Removed, None))
        }
        StepKind::UnitEnabled { unit, .. } => {
            let (enabled, active) = unit_state(host, unit);
            if s.unit_enabled && enabled {
                exec_ok(
                    host,
                    "systemctl disable",
                    "systemctl",
                    &["disable", unit],
                    &[],
                )?;
            }
            if s.unit_started && active {
                exec_ok(host, "systemctl stop", "systemctl", &["stop", unit], &[])?;
            }
            Ok(simple(Outcome::Removed, None))
        }
        StepKind::FirewallAllow { port, proto } => {
            if !s.rule_added {
                return Ok(simple(Outcome::Kept, None));
            }
            if host.presence(UFW) != Presence::Present {
                return Ok(simple(Outcome::Skipped, Some(NOTE_NO_FIREWALL)));
            }
            if check_step(host, step, &none).status == Status::Missing {
                // the rule is not there (the apply was cut off before ufw added it): nothing to delete
                return Ok(simple(Outcome::Kept, None));
            }
            let rule = format!("{port}/{}", proto_str(*proto));
            exec_ok(
                host,
                "ufw delete",
                "ufw",
                &["--force", "delete", "allow", &rule],
                &[],
            )?;
            Ok(simple(Outcome::Removed, None))
        }
    }
}

/// A file the apply wrote: deleted when the apply created it, the backup put back when it replaced one. A file that is not what the apply wrote
/// any more is left as it is. A generated secret is never deleted (data stays).
fn undo_file(host: &dyn Host, f: &FileRec) -> Result<Outcome, String> {
    if f.secret {
        return Ok(Outcome::Kept);
    }
    if host.is_symlink(&f.path) {
        return Ok(Outcome::LeftInPlace);
    }
    match host.presence(&f.path) {
        Presence::Absent => return Ok(Outcome::LeftInPlace),
        Presence::Unknown => return Err("a path could not be looked at".into()),
        Presence::Present => {}
    }
    let now = host
        .read_bytes(&f.path)
        .ok_or("a file of the module could not be read")?;
    if f.sha256.as_deref() != Some(sha(&now).as_str()) {
        return Ok(Outcome::LeftInPlace);
    }
    match (&f.backup, f.existed_before) {
        (Some(b), true) => {
            let old = host
                .read_bytes(b)
                .ok_or("a backup could not be read, so the file was not restored")?;
            host.write_atomic(
                &f.path,
                &old,
                f.orig_mode.unwrap_or(0o644),
                f.orig_owner.as_deref().unwrap_or(ROOT),
            )?;
        }
        (None, true) => return Ok(Outcome::LeftInPlace),
        _ => host.remove_file(&f.path)?,
    }
    Ok(Outcome::Removed)
}

// ---------------------------------------------------------------- output

fn note_json(n: Option<Note>) -> Value {
    n.map_or(Value::Null, |n| json!(n.0))
}

pub fn report_json(now: u64, r: &Report) -> Value {
    let refusal = match r.result {
        Finish::Refused(w) => Some(w),
        _ => None,
    };
    let apply = r.schema == APPLY_SCHEMA;
    let mut o = Map::new();
    o.insert("schema".into(), json!(r.schema));
    o.insert("ts".into(), json!(now));
    o.insert("module".into(), json!(r.module));
    o.insert("version".into(), json!(r.version));
    if apply {
        o.insert("params".into(), json!(r.params));
        o.insert("plan_hash".into(), json!(r.hash));
    } else {
        o.insert("remove_plan_hash".into(), json!(r.hash));
    }
    o.insert("dry_run".into(), json!(r.dry_run));
    o.insert("result".into(), json!(r.result.as_str()));
    o.insert("reason".into(), json!(refusal.map(Refusal::as_str)));
    o.insert("message".into(), note_json(refusal.map(Refusal::note)));
    if refusal.is_some_and(|w| w == Refusal::NeedsRoot) {
        o.insert("applicable".into(), json!(false));
    }
    o.insert(
        "steps".into(),
        json!(
            r.steps
                .iter()
                .map(|s| json!({
                    "id": s.id,
                    "kind": s.kind,
                    "before": s.before.map(Status::as_str),
                    "outcome": s.outcome.as_str(),
                    "note": note_json(s.note),
                    "error": s.error,
                }))
                .collect::<Vec<_>>()
        ),
    );
    if !apply {
        o.insert("kept_backups".into(), json!(r.kept));
    }
    if apply {
        let n = |s: Status| r.after.iter().filter(|(_, x)| *x == s).count();
        o.insert(
            "after".into(),
            json!({
                "ran": !r.after.is_empty(),
                "steps": r.after.iter().map(|(id, s)| json!({"id": id, "status": s.as_str()})).collect::<Vec<_>>(),
                "summary": {
                    "ok": n(Status::Ok),
                    "missing": n(Status::Missing),
                    "differs": n(Status::Differs),
                    "not_collected": n(Status::NotCollected),
                    "all_ok": !r.after.is_empty() && r.after.iter().all(|(_, s)| *s == Status::Ok),
                },
            }),
        );
    }
    Value::Object(o)
}

pub fn report_text(r: &Report, lang: Lang) -> String {
    let apply = r.schema == APPLY_SCHEMA;
    let mut out = format!(
        "{} {} v{}\n",
        if apply {
            lang.pick("Einrichten:", "Apply:")
        } else {
            lang.pick("Entfernen:", "Remove:")
        },
        r.module,
        r.version
    );
    out.push_str(&format!(
        "{}: {}\n\n",
        if apply {
            "plan_hash"
        } else {
            "remove_plan_hash"
        },
        r.hash
    ));
    if let Finish::Refused(w) = r.result {
        out.push_str(&format!("{}\n", w.note().pick(lang)));
        return out;
    }
    if r.result == Finish::NothingToRemove {
        out.push_str(lang.pick(
            "Nichts zu entfernen: es gibt keine Zustandsdatei, dieses Modul hat hier nichts eingerichtet.\n",
            "Nothing to remove: there is no state file, this module set nothing up here.\n",
        ));
        return out;
    }
    if r.dry_run {
        out.push_str(lang.pick(
            "Probelauf: es wird nichts geändert.\n\n",
            "Dry run: nothing is changed.\n\n",
        ));
    }
    for (i, s) in r.steps.iter().enumerate() {
        out.push_str(&format!(
            "  {}. {}  [{}]\n",
            i + 1,
            s.id,
            outcome_label(s.outcome, lang)
        ));
        if let Some(n) = s.note {
            out.push_str(&format!("      {}\n", n.pick(lang)));
        }
        if let Some(e) = &s.error {
            out.push_str(&format!("      {}: {e}\n", lang.pick("Fehler", "error")));
        }
    }
    if apply && !r.after.is_empty() {
        let ok = r.after.iter().filter(|(_, s)| *s == Status::Ok).count();
        out.push_str(&format!(
            "\n{}: {ok}/{} {}\n",
            lang.pick("Prüfung danach", "Check afterwards"),
            r.after.len(),
            lang.pick(
                "Schritte im gewünschten Zustand",
                "steps in the wanted state"
            )
        ));
        for (id, s) in r.after.iter().filter(|(_, s)| *s != Status::Ok) {
            out.push_str(&format!("      {id}: {}\n", s.as_str()));
        }
    }
    if !r.kept.is_empty() {
        out.push_str(&format!(
            "\n{}\n",
            lang.pick(
                "Diese Sicherungen bleiben liegen (Original einer Datei, die nicht mehr so war, wie das Modul sie schrieb, oder Kopien von Handänderungen):",
                "These backups stay (the original of a file that was no longer as the module wrote it, or copies of hand edits):"
            )
        ));
        for b in &r.kept {
            out.push_str(&format!("      {b}\n"));
        }
    }
    out.push_str(&format!("\n{}\n", result_line(r.result, lang)));
    out
}

fn outcome_label(o: Outcome, lang: Lang) -> &'static str {
    match (o, lang) {
        (Outcome::Unchanged, Lang::De) => "unverändert",
        (Outcome::Applied, Lang::De) => "eingerichtet",
        (Outcome::WouldChange, Lang::De) => "würde sich ändern",
        (Outcome::Skipped, Lang::De) => "übersprungen",
        (Outcome::Failed, Lang::De) => "fehlgeschlagen",
        (Outcome::NotRun, Lang::De) => "nicht versucht",
        (Outcome::Removed, Lang::De) => "entfernt",
        (Outcome::Kept, Lang::De) => "bleibt",
        (Outcome::LeftInPlace, Lang::De) => "bleibt liegen",
        (Outcome::WouldRemove, Lang::De) => "würde entfernt",
        (o, _) => o.as_str(),
    }
}

fn result_line(r: Finish, lang: Lang) -> &'static str {
    match r {
        Finish::Planned => lang.pick("Probelauf beendet.", "Dry run done."),
        Finish::Unchanged => lang.pick(
            "Nichts geändert: alles war schon im gewünschten Zustand.",
            "Nothing changed: everything was in the wanted state already.",
        ),
        Finish::Applied => lang.pick(
            "Fertig: alle Schritte sind im gewünschten Zustand.",
            "Done: every step is in the wanted state.",
        ),
        Finish::Failed => lang.pick(
            "Fehlgeschlagen oder nicht im gewünschten Zustand: siehe oben. Der Zustand ist gespeichert, `module remove` räumt auf.",
            "Failed, or not in the wanted state: see above. The state is saved; `module remove` cleans up.",
        ),
        Finish::Removed => lang.pick(
            "Entfernt: was dieses Modul eingerichtet hat, ist zurückgenommen (Pakete mit remove, nicht purge).",
            "Removed: what this module set up is undone (packages with remove, not purge).",
        ),
        Finish::NothingToRemove | Finish::Refused(_) => "",
    }
}

// ---------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;
    use crate::templates::{load, resolve_params};
    use std::collections::BTreeSet;
    use std::sync::Mutex;
    use std::time::Duration;

    const KEYRING: &str = "/usr/share/keyrings/caddy-stable-archive-keyring.gpg";
    const LIST: &str = "/etc/apt/sources.list.d/caddy-stable.list";
    const CADDYFILE: &str = "/etc/caddy/Caddyfile";
    const FP: &str = "65760C51EDEA2017CEA2CA15155B6D79CA56EA34";
    const OTHER_FP: &str = "0000000000000000000000000000000000000001";
    const SECRET_VALUE: &str = "c0ffee00c0ffee00c0ffee00c0ffee00";

    fn key_text(primaries: &[(&str, char)]) -> String {
        let mut t = String::from("tru::1:1:1:0:3:1:5\n");
        for (fp, v) in primaries {
            t.push_str(&format!(
                "pub:{v}:4096:1:{}:1459530465:::-:::scSC::::::23::0:\nfpr:::::::::{fp}:\nsub:-:4096:1:ABA1F9B8875A6661:1609276560::::::s::::::23:\nfpr:::::::::2F5C3BE9886ACD2913299EFBABA1F9B8875A6661:\n",
                &fp[24..]
            ));
        }
        t
    }

    #[derive(Clone, Debug)]
    struct F {
        bytes: Vec<u8>,
        mode: u32,
        owner: String,
    }

    struct World {
        files: BTreeMap<String, F>,
        dirs: BTreeSet<String>,
        tmps: BTreeSet<String>,
        pkgs: BTreeSet<String>,
        /// removed but not purged: dpkg says `deinstall ok config-files`
        config_files: BTreeSet<String>,
        /// units a package removal masked (a link to /dev/null)
        masked: BTreeSet<String>,
        enabled: BTreeSet<String>,
        active: BTreeSet<String>,
        /// `Some((active, rules))` when ufw is installed
        ufw: Option<(bool, Vec<String>)>,
        /// rules ufw has but that `ufw status` shows in a form the check does not understand
        ufw_hidden: Vec<String>,
        root: bool,
        served: String,
        curl_fails: bool,
        update_fails: bool,
        install_fails: bool,
        /// `systemctl enable` fails
        enable_fails: bool,
        remove_fails: bool,
        /// folders that are not safe (not root's alone)
        bad_dirs: BTreeSet<String>,
        /// paths that are symbolic links
        symlinks: BTreeSet<String>,
        /// another run holds the lock
        lock_busy: bool,
        /// `ufw status` ends each row with a comment, as ufw does for a rule added with `comment`
        ufw_comments: bool,
        /// a package postinst starts and enables the service, as Debian packages usually do
        postinst_starts: bool,
        /// every command that changes something, in order
        log: Vec<String>,
        /// things a command did that it must never do (wrong flags, wrong home)
        broken: Vec<String>,
        counter: u32,
    }

    struct Sim(Mutex<World>);

    impl Sim {
        fn new() -> Sim {
            Sim(Mutex::new(World {
                files: BTreeMap::new(),
                dirs: BTreeSet::new(),
                tmps: BTreeSet::new(),
                pkgs: BTreeSet::new(),
                config_files: BTreeSet::new(),
                masked: BTreeSet::new(),
                enabled: BTreeSet::new(),
                active: BTreeSet::new(),
                ufw: None,
                ufw_hidden: Vec::new(),
                root: true,
                served: key_text(&[(FP, '-')]),
                curl_fails: false,
                update_fails: false,
                install_fails: false,
                enable_fails: false,
                remove_fails: false,
                bad_dirs: BTreeSet::new(),
                symlinks: BTreeSet::new(),
                lock_busy: false,
                ufw_comments: false,
                postinst_starts: true,
                log: Vec::new(),
                broken: Vec::new(),
                counter: 0,
            }))
        }
        fn w(&self) -> std::sync::MutexGuard<'_, World> {
            self.0.lock().unwrap()
        }
        fn with(self, f: impl FnOnce(&mut World)) -> Sim {
            f(&mut self.w());
            self
        }
        fn put(&self, path: &str, text: &str, mode: u32) {
            self.w().files.insert(
                path.into(),
                F {
                    bytes: text.as_bytes().to_vec(),
                    mode,
                    owner: ROOT.into(),
                },
            );
        }
        fn text(&self, path: &str) -> Option<String> {
            self.w()
                .files
                .get(path)
                .map(|f| String::from_utf8_lossy(&f.bytes).into_owned())
        }
        fn mode(&self, path: &str) -> Option<u32> {
            self.w().files.get(path).map(|f| f.mode)
        }
        fn log(&self) -> Vec<String> {
            self.w().log.clone()
        }
        fn clear_log(&self) {
            self.w().log.clear();
        }
        fn snapshot(&self) -> String {
            let w = self.w();
            format!(
                "{:?}|{:?}|{:?}|{:?}|{:?}|{:?}",
                w.files, w.pkgs, w.enabled, w.active, w.ufw, w.masked
            )
        }
    }

    fn ran(code: i32, stdout: &str, stderr: &str) -> Ran {
        Ran {
            code: Some(code),
            stdout: stdout.into(),
            stderr: stderr.into(),
        }
    }

    impl Probe for Sim {
        fn read(&self, path: &str) -> Option<String> {
            self.text(path)
        }
        fn exists(&self, path: &str) -> bool {
            self.w().files.contains_key(path)
        }
        fn run(&self, cmd: &str, args: &[&str]) -> Option<String> {
            self.run_checked(cmd, args).map(|r| r.stdout)
        }
        fn run_checked(&self, cmd: &str, args: &[&str]) -> Option<Ran> {
            let w = self.w();
            match (cmd, args) {
                ("dpkg-query", ["-W", "-f=${Status}", p]) => Some(if w.pkgs.contains(*p) {
                    ran(0, "install ok installed", "")
                } else if w.config_files.contains(*p) {
                    ran(0, "deinstall ok config-files", "")
                } else {
                    ran(1, "", "dpkg-query: no packages found matching")
                }),
                ("stat", ["-c", "%a:%U:%G", p]) => Some(match w.files.get(*p) {
                    Some(f) => ran(0, &format!("{:o}:{}\n", f.mode, f.owner), ""),
                    None => ran(1, "", "No such file or directory"),
                }),
                ("systemctl", ["is-enabled", u]) => Some(if w.masked.contains(*u) {
                    ran(1, "masked\n", "")
                } else if w.enabled.contains(*u) {
                    ran(0, "enabled\n", "")
                } else if w.pkgs.contains("caddy") {
                    ran(1, "disabled\n", "")
                } else {
                    // systemd 255: the answer is on stdout, exit code 4
                    ran(4, "not-found\n", "")
                }),
                ("systemctl", ["is-active", u]) => Some(if w.active.contains(*u) {
                    ran(0, "active\n", "")
                } else {
                    ran(3, "inactive\n", "")
                }),
                ("ufw", ["status"]) => w.ufw.as_ref().map(|(active, rules)| {
                    if !active {
                        return ran(0, "Status: inactive\n", "");
                    }
                    let mut t = String::from("Status: active\n\nTo                         Action      From\n--                         ------      ----\n");
                    for r in rules {
                        t.push_str(&format!("{r:<26} ALLOW       Anywhere\n"));
                    }
                    for r in &w.ufw_hidden {
                        t.push_str(&format!("{:<26} ALLOW       Anywhere\n", format!("{r} on eth0")));
                    }
                    ran(0, &t, "")
                }),
                ("gpg", ["--show-keys", "--with-colons", p]) => w
                    .files
                    .get(*p)
                    .map(|f| ran(0, &String::from_utf8_lossy(&f.bytes), "")),
                _ => None,
            }
        }
        fn connect(&self, _: &str, _: u16) -> Result<Duration, String> {
            Err("not asked".into())
        }
        fn env(&self, _: &str) -> Option<String> {
            None
        }
        fn now_secs(&self) -> u64 {
            1_800_000_000
        }
    }

    impl Host for Sim {
        fn is_root(&self) -> bool {
            self.w().root
        }

        fn exec(&self, cmd: &str, args: &[&str], env: &[(&str, &str)]) -> Option<Ran> {
            let mut w = self.w();
            w.log.push(format!("{cmd} {}", args.join(" ")));
            let tmp_of =
                |w: &World, p: &str| w.tmps.iter().any(|t| p.starts_with(&format!("{t}/")));
            match cmd {
                "curl" => {
                    let out = args[args.iter().position(|a| *a == "-o")? + 1];
                    let url = args.last()?;
                    if !(args.contains(&"-fsSL")
                        && args.windows(2).any(|p| p == ["--proto", "=https"])
                        && url.starts_with("https://"))
                        || !tmp_of(&w, out)
                    {
                        w.broken.push("curl was not run as required".into());
                    }
                    if w.curl_fails {
                        return Some(ran(
                            22,
                            "",
                            "curl: (22) The requested URL returned error: 404",
                        ));
                    }
                    let bytes = w.served.clone().into_bytes();
                    w.files.insert(
                        out.into(),
                        F {
                            bytes,
                            mode: 0o600,
                            owner: ROOT.into(),
                        },
                    );
                    Some(ran(0, "", ""))
                }
                "gpg" => {
                    let home = env.iter().find(|(k, _)| *k == "GNUPGHOME").map(|(_, v)| *v);
                    if !home.is_some_and(|h| tmp_of(&w, h)) {
                        w.broken
                            .push("gpg ran without a throw-away GNUPGHOME".into());
                    }
                    let last = args.last()?;
                    let bytes = w.files.get(*last)?.bytes.clone();
                    if args.contains(&"--dearmor") {
                        let out = args[args.iter().position(|a| *a == "--output")? + 1];
                        w.files.insert(
                            out.into(),
                            F {
                                bytes,
                                mode: 0o600,
                                owner: ROOT.into(),
                            },
                        );
                        Some(ran(0, "", ""))
                    } else {
                        Some(ran(
                            0,
                            &String::from_utf8_lossy(&bytes),
                            "gpg: keybox created",
                        ))
                    }
                }
                "apt-get" => match args[0] {
                    "update" => Some(if w.update_fails {
                        ran(
                            100,
                            "",
                            "E: The repository is not signed.\nW: signature expired",
                        )
                    } else {
                        ran(0, "", "")
                    }),
                    "install" => {
                        if !env.contains(&("DEBIAN_FRONTEND", "noninteractive"))
                            || !args.contains(&"-y")
                            || !args.contains(&"--no-install-recommends")
                        {
                            w.broken
                                .push("apt-get install was not run as required".into());
                        }
                        if w.install_fails {
                            return Some(ran(100, "", "E: Unable to locate package"));
                        }
                        let pkg = args.last()?.to_string();
                        w.pkgs.insert(pkg.clone());
                        w.config_files.remove(&pkg);
                        if pkg == "caddy" {
                            w.files.insert(
                                CADDYFILE.into(),
                                F {
                                    bytes: b"default caddyfile\n".to_vec(),
                                    mode: 0o644,
                                    owner: ROOT.into(),
                                },
                            );
                            if w.postinst_starts {
                                w.enabled.insert("caddy.service".into());
                                w.active.insert("caddy.service".into());
                            }
                        }
                        Some(ran(0, "", ""))
                    }
                    "remove" => {
                        if w.remove_fails {
                            return Some(ran(100, "", "E: dpkg was interrupted"));
                        }
                        let pkg = args.last()?.to_string();
                        w.pkgs.remove(&pkg);
                        w.config_files.insert(pkg.clone());
                        if pkg == "caddy" {
                            w.masked.insert("caddy.service".into());
                        }
                        // the service goes with the package; the configuration files stay (remove, not purge)
                        w.enabled.remove("caddy.service");
                        w.active.remove("caddy.service");
                        Some(ran(0, "", ""))
                    }
                    _ => None,
                },
                "systemctl" => {
                    let unit = args.last()?.to_string();
                    match args[0] {
                        "enable" => {
                            if w.enable_fails {
                                return Some(ran(1, "", "Failed to enable unit"));
                            }
                            w.enabled.insert(unit.clone());
                            if args.contains(&"--now") {
                                w.active.insert(unit);
                            }
                        }
                        "disable" => {
                            w.enabled.remove(&unit);
                        }
                        "unmask" => {
                            w.masked.remove(&unit);
                        }
                        "stop" => {
                            w.active.remove(&unit);
                        }
                        "reload-or-restart" => {}
                        _ => return None,
                    }
                    Some(ran(0, "", ""))
                }
                "ufw" => {
                    let hidden = w.ufw_hidden.clone();
                    let (_, rules) = w.ufw.as_mut()?;
                    if args[0] == "allow" {
                        let r = args[1].to_string();
                        if rules.contains(&r) || hidden.contains(&r) {
                            return Some(ran(0, "Skipping adding existing rule\n", ""));
                        }
                        rules.push(r);
                        Some(ran(0, "Rule added\nRule added (v6)\n", ""))
                    } else if args[..3] == ["--force", "delete", "allow"] {
                        rules.retain(|x| x != args[3]);
                        Some(ran(0, "Rule deleted\n", ""))
                    } else {
                        None
                    }
                }
                _ => None,
            }
        }

        fn read_bytes(&self, path: &str) -> Option<Vec<u8>> {
            self.w().files.get(path).map(|f| f.bytes.clone())
        }

        fn write_atomic(
            &self,
            path: &str,
            bytes: &[u8],
            mode: u32,
            owner: &str,
        ) -> Result<(), String> {
            let mut w = self.w();
            w.log.push(format!("write {path} {mode:04o}"));
            w.files.insert(
                path.into(),
                F {
                    bytes: bytes.to_vec(),
                    mode,
                    owner: owner.into(),
                },
            );
            Ok(())
        }

        fn set_mode_owner(&self, path: &str, mode: u32, owner: &str) -> Result<(), String> {
            let mut w = self.w();
            w.log.push(format!("chmod {path} {mode:04o}"));
            let f = w.files.get_mut(path).ok_or("no such file")?;
            f.mode = mode;
            f.owner = owner.into();
            Ok(())
        }

        fn remove_file(&self, path: &str) -> Result<(), String> {
            let mut w = self.w();
            w.log.push(format!("delete {path}"));
            w.files.remove(path);
            Ok(())
        }

        fn ensure_dir(&self, path: &str, _: u32) -> Result<(), String> {
            self.w().dirs.insert(path.into());
            Ok(())
        }

        fn remove_empty_dir(&self, path: &str) {
            let mut w = self.w();
            let prefix = format!("{path}/");
            if !w.files.keys().any(|k| k.starts_with(&prefix)) {
                w.dirs.remove(path);
            }
        }

        fn secure_dir(&self, path: &str, create: bool) -> Result<bool, String> {
            let mut w = self.w();
            if w.bad_dirs.contains(path) {
                return Err("not safe".into());
            }
            if w.dirs.contains(path) {
                return Ok(true);
            }
            if create {
                w.dirs.insert(path.into());
                return Ok(true);
            }
            Ok(false)
        }

        fn is_symlink(&self, path: &str) -> bool {
            self.w().symlinks.contains(path)
        }

        fn lock(&self, _: &str) -> Result<bool, String> {
            Ok(!self.w().lock_busy)
        }

        fn make_private_dir(&self) -> Result<String, String> {
            let mut w = self.w();
            w.counter += 1;
            let p = format!("/tmp/stonewave-sim{}", w.counter);
            w.tmps.insert(p.clone());
            Ok(p)
        }

        fn remove_private_dir(&self, path: &str) {
            let mut w = self.w();
            w.tmps.remove(path);
            let prefix = format!("{path}/");
            w.files.retain(|k, _| !k.starts_with(&prefix));
            w.dirs.retain(|k| !k.starts_with(&prefix));
        }

        fn random_hex(&self, bytes: u32) -> Result<String, String> {
            Ok(SECRET_VALUE
                .chars()
                .cycle()
                .take(bytes as usize * 2)
                .collect())
        }
    }

    fn web() -> Module {
        load("web").unwrap().unwrap()
    }

    fn params() -> BTreeMap<String, String> {
        resolve_params(&web(), &["domain=app.example.com".to_owned()], true).unwrap()
    }

    fn hash() -> String {
        plan_hash(&web(), &params()).unwrap().0
    }

    fn do_apply(sim: &Sim) -> Report {
        apply(sim, &web(), &params(), Some(&hash()), false)
    }

    fn do_remove(sim: &Sim) -> Report {
        remove(sim, &web(), Some(&remove_plan_hash(&web())), false)
    }

    fn outcomes(r: &Report) -> Vec<(&str, &'static str)> {
        r.steps
            .iter()
            .map(|s| (s.id.as_str(), s.outcome.as_str()))
            .collect()
    }

    fn statuses(sim: &Sim) -> Vec<(String, Status)> {
        let m = web();
        templates::check(sim, &m, &params())
            .steps
            .iter()
            .map(|c| (c.step.id.clone(), c.finding.status))
            .collect()
    }

    fn state_json(sim: &Sim) -> Value {
        serde_json::from_str(&sim.text(&state_path("web")).expect("a state file")).unwrap()
    }

    fn assert_clean(sim: &Sim) {
        let w = sim.w();
        assert!(w.broken.is_empty(), "{:?}", w.broken);
        assert!(
            w.tmps.is_empty(),
            "the temp folder is cleaned up: {:?}",
            w.tmps
        );
        assert!(
            !w.files.keys().any(|k| k.starts_with("/tmp/")),
            "no file is left in the temp area"
        );
    }

    // ---- refusals

    #[test]
    fn a_wrong_plan_hash_changes_nothing() {
        let sim = Sim::new();
        let before = sim.snapshot();
        let bad = "0".repeat(64);
        let r = apply(&sim, &web(), &params(), Some(&bad), false);
        assert_eq!(r.result, Finish::Refused(Refusal::PlanHashMismatch));
        assert_eq!(r.exit_code(), 3);
        assert!(sim.log().is_empty());
        assert_eq!(sim.snapshot(), before);
        // another parameter is another plan: the hash of the first does not fit it
        let other = resolve_params(&web(), &["domain=other.example.com".to_owned()], true).unwrap();
        let r = apply(&sim, &web(), &other, Some(&hash()), false);
        assert_eq!(r.result, Finish::Refused(Refusal::PlanHashMismatch));
        // the same for remove
        let r = remove(&sim, &web(), Some(&bad), false);
        assert_eq!(r.result, Finish::Refused(Refusal::PlanHashMismatch));
        assert_eq!(r.exit_code(), 3);
        // an apply hash is not a remove hash
        let r = remove(&sim, &web(), Some(&hash()), false);
        assert_eq!(r.result, Finish::Refused(Refusal::PlanHashMismatch));
        assert!(sim.log().is_empty());
    }

    #[test]
    fn a_missing_plan_hash_is_a_wrong_command_line_but_a_dry_run_does_not_need_one() {
        let sim = Sim::new();
        let r = apply(&sim, &web(), &params(), None, false);
        assert_eq!(r.result, Finish::Refused(Refusal::PlanHashMissing));
        assert_eq!(r.exit_code(), 2);
        let r = remove(&sim, &web(), None, false);
        assert_eq!(r.exit_code(), 2);
        let r = apply(&sim, &web(), &params(), None, true);
        assert_eq!(r.result, Finish::Planned);
        assert!(sim.log().is_empty());
    }

    #[test]
    fn without_root_nothing_happens_and_the_exit_code_is_4() {
        let sim = Sim::new().with(|w| w.root = false);
        let before = sim.snapshot();
        let r = do_apply(&sim);
        assert_eq!(r.result, Finish::Refused(Refusal::NeedsRoot));
        assert_eq!(r.exit_code(), 4);
        let j = report_json(1, &r);
        assert_eq!(j["applicable"], false);
        assert_eq!(j["reason"], "needs_root");
        let r = do_remove(&sim);
        assert_eq!(r.result, Finish::Refused(Refusal::NeedsRoot));
        assert!(sim.log().is_empty());
        assert_eq!(sim.snapshot(), before);
        // a dry run only looks, and does not need root
        let r = apply(&sim, &web(), &params(), Some(&hash()), true);
        assert_eq!(r.result, Finish::Planned);
        assert!(r.dry_run);
        assert_eq!(r.exit_code(), 0);
        assert_eq!(
            outcomes(&r),
            [
                ("apt-repo", "would_change"),
                ("package", "would_change"),
                ("caddyfile", "would_change"),
                ("service", "would_change"),
                ("firewall-http", "unchanged"),
                ("firewall-https", "unchanged"),
            ]
        );
        assert!(sim.log().is_empty());
        assert_eq!(sim.snapshot(), before);
    }

    #[test]
    fn a_path_outside_allowed_paths_is_refused_before_anything_is_touched() {
        let sim = Sim::new();
        let mut m = web();
        m.allowed_paths.retain(|p| p != CADDYFILE);
        let h = plan_hash(&m, &params()).unwrap().0;
        let r = apply(&sim, &m, &params(), Some(&h), false);
        assert_eq!(r.result, Finish::Refused(Refusal::PathNotAllowed));
        assert!(sim.log().is_empty());
        assert!(sim.w().files.is_empty());
    }

    // ---- apt_repo

    #[test]
    fn the_key_is_fetched_over_https_checked_in_a_throwaway_home_and_installed_atomically() {
        let sim = Sim::new();
        let r = do_apply(&sim);
        assert_eq!(r.result, Finish::Applied, "{:?}", r.steps);
        let log = sim.log();
        let at = |needle: &str| {
            log.iter()
                .position(|l| l.starts_with(needle))
                .unwrap_or_else(|| panic!("{needle} in {log:?}"))
        };
        assert!(at("curl") < at("gpg --batch --no-tty --show-keys"));
        assert!(
            at("gpg --batch --no-tty --show-keys") < at("gpg --batch --no-tty --yes --dearmor")
        );
        assert!(at("gpg --batch --no-tty --yes --dearmor") < at(&format!("write {KEYRING} 0644")));
        assert!(at(&format!("write {KEYRING}")) < at(&format!("write {LIST} 0644")));
        assert!(at(&format!("write {LIST}")) < at("apt-get update"));
        assert!(at("apt-get update") < at("apt-get install"));
        assert_eq!(sim.mode(KEYRING), Some(0o644));
        assert_eq!(sim.mode(LIST), Some(0o644));
        // the list is exactly list_content
        let m = web();
        let StepKind::AptRepo { list_content, .. } = &m.steps[0].kind else {
            panic!()
        };
        assert_eq!(sim.text(LIST).as_deref(), Some(list_content.as_str()));
        assert_clean(&sim);
    }

    fn fails_before_installing(sim: &Sim, why: &str) {
        let r = do_apply(sim);
        assert_eq!(r.result, Finish::Failed, "{why}");
        assert_eq!(r.exit_code(), 1);
        assert_eq!(r.steps[0].outcome, Outcome::Failed, "{why}");
        assert!(
            r.steps[1..].iter().all(|s| s.outcome == Outcome::NotRun),
            "{why}"
        );
        assert!(sim.text(KEYRING).is_none(), "{why}: no key was installed");
        assert!(sim.text(LIST).is_none(), "{why}: no list was written");
        assert!(!sim.log().iter().any(|l| l.starts_with("apt-get")), "{why}");
        assert!(
            sim.text(&state_path("web")).is_none(),
            "{why}: nothing to record"
        );
        assert_clean(sim);
    }

    #[test]
    fn a_key_that_is_not_the_pinned_one_is_refused() {
        let sim = Sim::new().with(|w| w.served = key_text(&[(OTHER_FP, '-')]));
        fails_before_installing(&sim, "other key");
        let r = do_apply(&sim);
        assert!(
            r.steps[0]
                .error
                .as_deref()
                .unwrap()
                .contains("not the pinned one")
        );
    }

    #[test]
    fn two_primary_keys_in_the_file_are_refused_even_when_one_is_the_pin() {
        let sim = Sim::new().with(|w| w.served = key_text(&[(FP, '-'), (OTHER_FP, '-')]));
        fails_before_installing(&sim, "two primaries");
        let sim = Sim::new().with(|w| w.served = key_text(&[(OTHER_FP, '-'), (FP, '-')]));
        fails_before_installing(&sim, "two primaries, other order");
    }

    #[test]
    fn an_expired_or_revoked_primary_key_is_refused() {
        for v in ['e', 'r'] {
            let sim = Sim::new().with(|w| w.served = key_text(&[(FP, v)]));
            fails_before_installing(&sim, "expired or revoked");
        }
        let sim = Sim::new().with(|w| w.served = String::new());
        fails_before_installing(&sim, "no key at all");
    }

    #[test]
    fn a_failed_download_fails_the_step_and_cleans_up() {
        let sim = Sim::new().with(|w| w.curl_fails = true);
        fails_before_installing(&sim, "download");
        let r = do_apply(&sim);
        assert!(
            r.steps[0]
                .error
                .as_deref()
                .unwrap()
                .contains("exit code 22")
        );
    }

    #[test]
    fn a_failed_apt_update_fails_the_step_but_the_files_are_recorded_so_remove_cleans_up() {
        let sim = Sim::new().with(|w| w.update_fails = true);
        let r = do_apply(&sim);
        assert_eq!(r.result, Finish::Failed);
        assert_eq!(r.steps[0].outcome, Outcome::Failed);
        let e = r.steps[0].error.as_deref().unwrap();
        assert!(
            e.contains("apt-get update") && e.contains("signing subkey"),
            "{e}"
        );
        assert!(r.steps[1..].iter().all(|s| s.outcome == Outcome::NotRun));
        assert!(!sim.log().iter().any(|l| l.starts_with("apt-get install")));
        assert_clean(&sim);
        // the key and the list are on disk and in the state
        assert!(sim.text(KEYRING).is_some() && sim.text(LIST).is_some());
        assert_eq!(state_json(&sim)["steps"][0]["id"], "apt-repo");
        let r = do_remove(&sim);
        assert_eq!(r.result, Finish::Removed, "{:?}", r.steps);
        assert!(sim.text(KEYRING).is_none() && sim.text(LIST).is_none());
        assert!(sim.text(&state_path("web")).is_none());
    }

    // ---- the whole thing

    #[test]
    fn apply_sets_everything_up_and_a_second_apply_changes_nothing() {
        let sim = Sim::new();
        let start = statuses(&sim);
        // everything is missing, except the two firewall steps: with no ufw nothing blocks the ports
        assert_eq!(
            start.iter().filter(|(_, s)| *s == Status::Missing).count(),
            4
        );
        assert!(start[4..].iter().all(|(_, s)| *s == Status::Ok));
        let r = do_apply(&sim);
        assert_eq!(r.result, Finish::Applied, "{:?}", r.steps);
        assert_eq!(r.exit_code(), 0);
        assert_eq!(
            outcomes(&r),
            [
                ("apt-repo", "applied"),
                ("package", "applied"),
                ("caddyfile", "applied"),
                // the package started the service; it hears about the new Caddyfile
                ("service", "applied"),
                // no ufw: reported, not failed
                ("firewall-http", "skipped"),
                ("firewall-https", "skipped"),
            ]
        );
        assert_eq!(r.steps[3].note, Some(NOTE_RELOADED));
        assert!(
            r.steps[4]
                .note
                .unwrap()
                .0
                .contains("no firewall is managed")
        );
        assert!(
            r.after.iter().all(|(_, s)| *s == Status::Ok),
            "{:?}",
            r.after
        );
        assert!(
            sim.log()
                .contains(&"systemctl reload-or-restart caddy.service".to_owned())
        );
        assert!(
            sim.log().iter().all(|l| !l.contains("app.example.com")),
            "no parameter reaches a command"
        );
        let want = sim.text(CADDYFILE).unwrap();
        assert!(want.contains("app.example.com {"), "{want}");
        assert_eq!(sim.mode(CADDYFILE), Some(0o644));
        assert_clean(&sim);

        // the state: what this apply changed, mode 0600
        assert_eq!(sim.mode(&state_path("web")), Some(0o600));
        let st = state_json(&sim);
        assert_eq!(st["schema"], STATE_SCHEMA);
        assert_eq!(st["plan_hash"], hash());
        let ids: Vec<&str> = st["steps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["id"].as_str().unwrap())
            .collect();
        assert_eq!(
            ids,
            ["apt-repo", "package", "caddyfile"],
            "the service and the rules were not set up by this apply"
        );
        assert_eq!(st["steps"][1]["package_installed"], true);
        assert_eq!(st["steps"][2]["files"][0]["existed_before"], false);

        // a second apply: nothing runs, nothing changes
        let after_first = sim.snapshot();
        sim.clear_log();
        let r2 = do_apply(&sim);
        assert_eq!(r2.result, Finish::Unchanged);
        assert_eq!(r2.exit_code(), 0);
        assert!(
            r2.steps
                .iter()
                .all(|s| matches!(s.outcome, Outcome::Unchanged | Outcome::Skipped)),
            "{:?}",
            outcomes(&r2)
        );
        assert!(sim.log().is_empty(), "{:?}", sim.log());
        assert_eq!(sim.snapshot(), after_first);
        assert_eq!(state_json(&sim)["steps"], st["steps"]);
    }

    #[test]
    fn remove_undoes_only_what_apply_did_and_checks_are_back_to_the_start() {
        let sim = Sim::new();
        let start = statuses(&sim);
        let start_snapshot = sim.snapshot();
        assert_eq!(do_apply(&sim).result, Finish::Applied);
        let r = do_remove(&sim);
        assert_eq!(r.result, Finish::Removed, "{:?}", r.steps);
        assert_eq!(r.exit_code(), 0);
        // reverse manifest order; the service and the rules were not this apply's, so they are not in the list
        assert_eq!(
            outcomes(&r),
            [
                ("caddyfile", "removed"),
                ("package", "removed"),
                ("apt-repo", "removed")
            ]
        );
        let log = sim.log();
        let del = log
            .iter()
            .position(|l| l == &format!("delete {CADDYFILE}"))
            .unwrap();
        let rm = log
            .iter()
            .position(|l| l.starts_with("apt-get remove") && l.ends_with(" -y caddy"))
            .unwrap();
        assert!(del < rm, "reverse order: the file before the package");
        assert!(
            log.contains(&format!("delete {LIST}")) && log.contains(&format!("delete {KEYRING}"))
        );
        // `remove`, never `purge`
        assert!(!log.iter().any(|l| l.contains("purge")));
        // the package removal masked the service; the module's unit is unmasked again
        assert!(log.contains(&"systemctl unmask caddy.service".to_owned()));
        assert!(sim.text(&state_path("web")).is_none());
        assert_eq!(
            statuses(&sim),
            start,
            "the check is back to what it was before the apply"
        );
        assert_eq!(sim.snapshot(), start_snapshot);
        assert_clean(&sim);
    }

    #[test]
    fn a_second_remove_has_nothing_to_remove_and_apply_then_remove_twice_gives_the_same() {
        let sim = Sim::new();
        let start = sim.snapshot();
        for round in 0..2 {
            let a = do_apply(&sim);
            assert_eq!(a.result, Finish::Applied, "round {round}");
            let r = do_remove(&sim);
            assert_eq!(r.result, Finish::Removed, "round {round}");
            assert_eq!(sim.snapshot(), start, "round {round}");
            sim.clear_log();
            let again = do_remove(&sim);
            assert_eq!(again.result, Finish::NothingToRemove);
            assert_eq!(again.exit_code(), 0);
            assert!(again.steps.is_empty());
            assert!(sim.log().is_empty());
            assert!(report_text(&again, Lang::En).contains("Nothing to remove"));
            assert_eq!(report_json(1, &again)["result"], "nothing_to_remove");
        }
    }

    #[test]
    fn remove_never_deletes_what_apply_did_not_create() {
        // somebody installed caddy and runs it with their own Caddyfile; the repo was added by hand with the same key
        let sim = Sim::new().with(|w| {
            w.pkgs.insert("caddy".into());
            w.enabled.insert("caddy.service".into());
            w.active.insert("caddy.service".into());
        });
        sim.put(CADDYFILE, "mine {\n\trespond \"hi\"\n}\n", 0o640);
        sim.w().files.get_mut(CADDYFILE).unwrap().owner = "root:caddy".into();
        let r = do_apply(&sim);
        assert_eq!(r.result, Finish::Applied, "{:?}", r.steps);
        // the package was there: not installed again, not recorded
        assert_eq!(r.steps[1].outcome, Outcome::Unchanged);
        let st = state_json(&sim);
        assert!(
            st["steps"]
                .as_array()
                .unwrap()
                .iter()
                .all(|s| s["package_installed"] == false)
        );
        // the Caddyfile was replaced, and the old one is kept as a backup in the state folder, mode 0600
        let rec = &st["steps"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == "caddyfile")
            .unwrap()["files"][0];
        assert_eq!(rec["existed_before"], true);
        let backup = rec["backup"].as_str().unwrap();
        assert!(backup.starts_with(&format!("{STATE_DIR}/web.backups/")));
        assert_eq!(
            sim.text(backup).as_deref(),
            Some("mine {\n\trespond \"hi\"\n}\n")
        );
        assert_eq!(sim.mode(backup), Some(0o600));
        // the running service heard about the change
        assert!(
            sim.log()
                .contains(&"systemctl reload-or-restart caddy.service".to_owned())
        );

        let r = do_remove(&sim);
        assert_eq!(r.result, Finish::Removed, "{:?}", r.steps);
        // the package stays (apply did not install it), the service is not touched
        assert!(!sim.log().iter().any(|l| l.starts_with("apt-get remove")
            || l.starts_with("systemctl disable")
            || l.starts_with("systemctl stop")));
        assert!(sim.w().pkgs.contains("caddy"));
        // the old Caddyfile is back, with its mode and owner, and the backup is gone
        assert_eq!(
            sim.text(CADDYFILE).as_deref(),
            Some("mine {\n\trespond \"hi\"\n}\n")
        );
        assert_eq!(sim.mode(CADDYFILE), Some(0o640));
        assert_eq!(sim.w().files[CADDYFILE].owner, "root:caddy");
        assert!(sim.text(backup).is_none());
        assert!(sim.text(&state_path("web")).is_none());
    }

    #[test]
    fn a_file_that_changed_after_the_apply_is_left_in_place() {
        let sim = Sim::new();
        assert_eq!(do_apply(&sim).result, Finish::Applied);
        sim.put(CADDYFILE, "edited by hand\n", 0o644);
        let r = do_remove(&sim);
        assert_eq!(r.result, Finish::Removed);
        assert_eq!(r.steps[0].id, "caddyfile");
        assert_eq!(r.steps[0].outcome, Outcome::LeftInPlace);
        assert_eq!(sim.text(CADDYFILE).as_deref(), Some("edited by hand\n"));
        assert!(sim.text(&state_path("web")).is_none());
    }

    #[test]
    fn a_failed_remove_keeps_what_is_left_in_the_state_and_a_second_try_finishes() {
        let sim = Sim::new();
        assert_eq!(do_apply(&sim).result, Finish::Applied);
        sim.w().remove_fails = true;
        let r = do_remove(&sim);
        assert_eq!(r.result, Finish::Failed);
        assert_eq!(r.exit_code(), 1);
        assert_eq!(
            outcomes(&r),
            [
                ("caddyfile", "removed"),
                ("package", "failed"),
                ("apt-repo", "not_run")
            ]
        );
        let st = state_json(&sim);
        let ids: Vec<&str> = st["steps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["id"].as_str().unwrap())
            .collect();
        assert_eq!(
            ids,
            ["apt-repo", "package"],
            "the Caddyfile is done, the rest is still to do"
        );
        sim.w().remove_fails = false;
        let r = do_remove(&sim);
        assert_eq!(r.result, Finish::Removed, "{:?}", r.steps);
        assert!(sim.text(&state_path("web")).is_none());
        assert!(sim.text(KEYRING).is_none() && sim.text(LIST).is_none());
    }

    #[test]
    fn a_failed_package_install_stops_the_run_and_records_nothing_it_did_not_do() {
        let sim = Sim::new().with(|w| w.install_fails = true);
        let r = do_apply(&sim);
        assert_eq!(r.result, Finish::Failed);
        assert_eq!(
            outcomes(&r),
            [
                ("apt-repo", "applied"),
                ("package", "failed"),
                ("caddyfile", "not_run"),
                ("service", "not_run"),
                ("firewall-http", "not_run"),
                ("firewall-https", "not_run"),
            ]
        );
        assert!(
            r.steps[1]
                .error
                .as_deref()
                .unwrap()
                .contains("Unable to locate package")
        );
        let st = state_json(&sim);
        assert_eq!(st["steps"].as_array().unwrap().len(), 1, "only the repo");
        assert_eq!(st["steps"][0]["id"], "apt-repo");
    }

    #[test]
    fn a_hand_edit_is_repaired_and_the_running_service_reloads() {
        let sim = Sim::new();
        assert_eq!(do_apply(&sim).result, Finish::Applied);
        sim.put(CADDYFILE, "drift\n", 0o644);
        sim.clear_log();
        let r = do_apply(&sim);
        assert_eq!(r.result, Finish::Applied, "{:?}", r.steps);
        assert_eq!(r.steps[2].outcome, Outcome::Applied);
        assert!(sim.text(CADDYFILE).unwrap().contains("app.example.com"));
        assert_eq!(r.steps[3].note, Some(NOTE_RELOADED));
        assert!(
            sim.log()
                .contains(&"systemctl reload-or-restart caddy.service".to_owned())
        );
        // the original backup of the first apply is not replaced by the drifted file
        let st = state_json(&sim);
        let rec = &st["steps"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == "caddyfile")
            .unwrap()["files"][0];
        assert_eq!(rec["existed_before"], false);
        assert!(rec["backup"].is_null());
    }

    #[test]
    fn a_unit_that_this_apply_enabled_and_started_is_stopped_and_disabled_by_remove() {
        // the package does not start the service by itself here
        let sim = Sim::new().with(|w| w.postinst_starts = false);
        let r = do_apply(&sim);
        assert_eq!(r.result, Finish::Applied, "{:?}", r.steps);
        assert_eq!(r.steps[3].outcome, Outcome::Applied);
        assert!(
            sim.log()
                .contains(&"systemctl enable --now caddy.service".to_owned())
        );
        assert!(
            !sim.log().iter().any(|l| l.contains("reload-or-restart")),
            "a fresh start needs no reload"
        );
        let st = state_json(&sim);
        let unit = st["steps"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == "service")
            .unwrap();
        assert_eq!(
            (
                unit["unit_enabled"].as_bool(),
                unit["unit_started"].as_bool()
            ),
            (Some(true), Some(true))
        );
        sim.clear_log();
        let r = do_remove(&sim);
        assert_eq!(r.result, Finish::Removed, "{:?}", r.steps);
        let log = sim.log();
        assert!(log.contains(&"systemctl disable caddy.service".to_owned()));
        assert!(log.contains(&"systemctl stop caddy.service".to_owned()));
        assert!(
            log.iter()
                .position(|l| l.starts_with("systemctl stop"))
                .unwrap()
                < log
                    .iter()
                    .position(|l| l.starts_with("apt-get remove"))
                    .unwrap()
        );
    }

    // ---- ufw

    #[test]
    fn with_ufw_the_rules_are_added_recorded_and_removed_and_a_rule_that_was_there_stays() {
        let sim = Sim::new().with(|w| w.ufw = Some((true, vec!["443/tcp".into()])));
        sim.put(UFW, "", 0o755);
        let r = do_apply(&sim);
        assert_eq!(r.result, Finish::Applied, "{:?}", r.steps);
        // 443 was already allowed: ok already, so not even tried; 80 was added
        assert_eq!(r.steps[4].outcome, Outcome::Applied);
        assert_eq!(r.steps[5].outcome, Outcome::Unchanged);
        assert!(sim.log().contains(&"ufw allow 80/tcp".to_owned()));
        assert!(!sim.log().contains(&"ufw allow 443/tcp".to_owned()));
        assert_eq!(sim.w().ufw.as_ref().unwrap().1, ["443/tcp", "80/tcp"]);
        let st = state_json(&sim);
        let rules: Vec<&str> = st["steps"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|s| s["rule_added"] == true)
            .map(|s| s["id"].as_str().unwrap())
            .collect();
        assert_eq!(rules, ["firewall-http"]);
        let r = do_remove(&sim);
        assert_eq!(r.result, Finish::Removed, "{:?}", r.steps);
        assert_eq!(
            sim.w().ufw.as_ref().unwrap().1,
            ["443/tcp"],
            "only our rule went"
        );
        assert!(
            sim.log()
                .contains(&"ufw --force delete allow 80/tcp".to_owned())
        );
    }

    #[test]
    fn a_rule_ufw_says_it_already_had_is_not_recorded_and_stays_after_a_remove() {
        // a rule for the port that the check cannot read (it names an interface): the check says `missing`, ufw says it has the rule
        let sim = Sim::new().with(|w| {
            w.ufw = Some((true, vec!["443/tcp".into()]));
            w.ufw_hidden = vec!["80/tcp".into()];
        });
        sim.put(UFW, "", 0o755);
        let r = do_apply(&sim);
        assert_eq!(
            r.result,
            Finish::Failed,
            "the check afterwards still cannot read the rule: {:?}",
            r.after
        );
        assert_eq!(r.steps[4].outcome, Outcome::Unchanged);
        assert_eq!(r.steps[4].note, Some(NOTE_RULE_EXISTED));
        let st = state_json(&sim);
        assert!(
            st["steps"]
                .as_array()
                .unwrap()
                .iter()
                .all(|s| s["rule_added"] == false)
        );
        assert_eq!(do_remove(&sim).result, Finish::Removed);
        assert!(
            !sim.log()
                .iter()
                .any(|l| l.starts_with("ufw --force delete")),
            "the rule was not ours"
        );
        assert!(sim.w().ufw_hidden.contains(&"80/tcp".to_owned()));
    }

    #[test]
    fn an_inactive_ufw_is_left_alone() {
        let sim = Sim::new().with(|w| w.ufw = Some((false, vec![])));
        sim.put(UFW, "", 0o755);
        let r = do_apply(&sim);
        assert_eq!(r.result, Finish::Applied);
        assert!(!sim.log().iter().any(|l| l.starts_with("ufw")));
        assert_eq!(r.steps[4].outcome, Outcome::Unchanged);
    }

    // ---- secrets

    fn secret_module() -> Module {
        let manifest = r#"{
  "schema": "stonewave.module/1", "name": "vault", "version": "1",
  "description": {"en": "A secret file", "de": "Eine Geheimnis-Datei"},
  "service_kind": "caddy",
  "allowed_paths": ["/etc/vault/token", "/etc/vault/conf"],
  "params": [{"name": "domain", "type": "domain", "required": true, "description": {"en": "d", "de": "d"}}],
  "steps": [
    {"id": "token", "kind": "file", "description": {"en": "token", "de": "token"},
     "path": "/etc/vault/token", "secret": {"bytes": 16, "encoding": "hex"}, "mode": "0600", "owner": "root:root", "on_remove": "keep"},
    {"id": "conf", "kind": "file", "description": {"en": "conf", "de": "conf"},
     "path": "/etc/vault/conf", "template": "conf.tmpl", "mode": "0640", "owner": "root:root", "on_remove": "delete"}
  ]
}"#;
        Module::parse(manifest, &|f| {
            (f == "conf.tmpl").then_some("host {{domain}}\n")
        })
        .unwrap()
    }

    #[test]
    fn a_generated_secret_is_written_0600_and_never_printed_hashed_logged_or_stored() {
        let sim = Sim::new();
        let m = secret_module();
        let ps = resolve_params(&m, &["domain=app.example.com".to_owned()], true).unwrap();
        let h = plan_hash(&m, &ps).unwrap().0;
        let r = apply(&sim, &m, &ps, Some(&h), false);
        assert_eq!(r.result, Finish::Applied, "{:?}", r.steps);
        let token = "/etc/vault/token";
        assert_eq!(sim.mode(token), Some(0o600));
        assert_eq!(sim.text(token).unwrap(), SECRET_VALUE.to_owned());
        // not in any output, log or state
        let all = format!(
            "{}\n{}\n{}\n{:?}\n{}",
            report_json(1, &r),
            report_text(&r, Lang::En),
            report_text(&r, Lang::De),
            sim.log(),
            sim.text(&state_path("vault")).unwrap()
        );
        assert!(!all.contains(SECRET_VALUE), "{all}");
        assert!(
            !all.contains(&sha(sim.text(token).unwrap().as_bytes())),
            "never hashed"
        );
        let st: Value = serde_json::from_str(&sim.text(&state_path("vault")).unwrap()).unwrap();
        let rec = &st["steps"][0]["files"][0];
        assert_eq!(
            (rec["secret"].as_bool(), rec["sha256"].is_null()),
            (Some(true), true)
        );

        // a second apply does not write it again, even when its mode was changed: only the mode is repaired
        sim.w().files.get_mut(token).unwrap().mode = 0o644;
        let written = sim.text(token);
        sim.w().files.get_mut(token).unwrap().bytes = b"rotated-by-hand".to_vec();
        let r = apply(&sim, &m, &ps, Some(&h), false);
        assert_eq!(r.steps[0].note, Some(NOTE_MODE_FIXED));
        assert_eq!(sim.mode(token), Some(0o600));
        assert_eq!(
            sim.text(token).as_deref(),
            Some("rotated-by-hand"),
            "the content is not touched"
        );
        assert_ne!(written.as_deref(), Some("rotated-by-hand"));

        // remove keeps the secret (data stays) and removes the config
        let rr = remove(&sim, &m, Some(&remove_plan_hash(&m)), false);
        assert_eq!(rr.result, Finish::Removed, "{:?}", rr.steps);
        assert!(sim.text(token).is_some(), "a secret is never deleted");
        assert!(sim.text("/etc/vault/conf").is_none());
    }

    // ---- state files that are not right

    #[test]
    fn a_state_file_of_another_version_or_that_is_garbage_stops_both_commands() {
        let sim = Sim::new();
        assert_eq!(do_apply(&sim).result, Finish::Applied);
        let mut st = state_json(&sim);
        st["version"] = json!("0");
        sim.put(&state_path("web"), &st.to_string(), 0o600);
        let snap = sim.snapshot();
        assert_eq!(
            do_apply(&sim).result,
            Finish::Refused(Refusal::StateOtherVersion)
        );
        assert_eq!(
            do_remove(&sim).result,
            Finish::Refused(Refusal::StateOtherVersion)
        );
        sim.put(&state_path("web"), "not json", 0o600);
        assert_eq!(
            do_apply(&sim).result,
            Finish::Refused(Refusal::StateUnreadable)
        );
        assert_eq!(
            do_remove(&sim).result,
            Finish::Refused(Refusal::StateUnreadable)
        );
        let snap2 = sim.snapshot();
        assert_ne!(snap, snap2);
        // an entry the manifest does not know cannot be undone
        let mut st = state_json_of(&snap_state());
        st["steps"][0]["id"] = json!("nope");
        sim.put(&state_path("web"), &st.to_string(), 0o600);
        assert_eq!(
            do_remove(&sim).result,
            Finish::Refused(Refusal::StateInvalid)
        );
    }

    fn snap_state() -> String {
        let sim = Sim::new();
        assert_eq!(do_apply(&sim).result, Finish::Applied);
        sim.text(&state_path("web")).unwrap()
    }

    fn state_json_of(t: &str) -> Value {
        serde_json::from_str(t).unwrap()
    }

    // ---- flags that an earlier run recorded

    /// A flag of a step in the state file (`None`: there is no entry for the step).
    fn flag(sim: &Sim, id: &str, key: &str) -> Option<bool> {
        state_json(sim)["steps"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == id)
            .and_then(|s| s[key].as_bool())
    }

    #[test]
    fn a_unit_an_earlier_run_enabled_is_still_recorded_when_a_later_run_meets_it_stopped() {
        let sim = Sim::new().with(|w| w.postinst_starts = false);
        assert_eq!(do_apply(&sim).result, Finish::Applied);
        assert_eq!(flag(&sim, "service", "unit_enabled"), Some(true));
        // the admin stops the unit: enabled but not running, so the second run starts it again
        sim.w().active.remove("caddy.service");
        sim.clear_log();
        let r = do_apply(&sim);
        assert_eq!(r.result, Finish::Applied, "{:?}", r.steps);
        assert!(
            sim.log()
                .contains(&"systemctl enable --now caddy.service".to_owned())
        );
        assert_eq!(flag(&sim, "service", "unit_enabled"), Some(true));
        assert_eq!(flag(&sim, "service", "unit_started"), Some(true));
        sim.clear_log();
        assert_eq!(do_remove(&sim).result, Finish::Removed);
        assert!(
            sim.log()
                .contains(&"systemctl disable caddy.service".to_owned()),
            "the unit that the first run enabled is disabled again"
        );
    }

    #[test]
    fn a_rule_an_earlier_run_added_is_still_recorded_when_a_later_run_meets_it_as_existing() {
        let sim = Sim::new().with(|w| w.ufw = Some((true, Vec::new())));
        sim.put(UFW, "", 0o755);
        assert_eq!(do_apply(&sim).result, Finish::Applied);
        assert_eq!(flag(&sim, "firewall-http", "rule_added"), Some(true));
        // later the rule shows up in a form the check cannot read, so the second run asks ufw and is told that the rule exists
        sim.w().ufw.as_mut().unwrap().1.retain(|r| r != "80/tcp");
        sim.w().ufw_hidden = vec!["80/tcp".into()];
        let r = do_apply(&sim);
        assert_eq!(r.steps[4].outcome, Outcome::Unchanged);
        assert_eq!(r.steps[4].note, Some(NOTE_RULE_EXISTED));
        assert_eq!(
            flag(&sim, "firewall-http", "rule_added"),
            Some(true),
            "the rule the first run added stays recorded"
        );
        assert_eq!(flag(&sim, "firewall-https", "rule_added"), Some(true));
    }

    #[test]
    fn a_unit_an_earlier_run_enabled_stays_recorded_when_a_later_enable_fails() {
        let sim = Sim::new().with(|w| w.postinst_starts = false);
        assert_eq!(do_apply(&sim).result, Finish::Applied);
        // the admin stops the unit; the second run tries to start it again and `systemctl enable` fails
        {
            let mut w = sim.w();
            w.active.remove("caddy.service");
            w.enable_fails = true;
        }
        sim.clear_log();
        let r = do_apply(&sim);
        assert_eq!(r.result, Finish::Failed, "{:?}", r.steps);
        assert!(
            sim.log()
                .contains(&"systemctl enable --now caddy.service".to_owned())
        );
        assert_eq!(flag(&sim, "service", "unit_enabled"), Some(true));
        assert_eq!(flag(&sim, "service", "unit_started"), Some(true));
        // a first run whose enable fails records nothing for the unit
        let fresh = Sim::new().with(|w| {
            w.postinst_starts = false;
            w.enable_fails = true;
        });
        assert_eq!(do_apply(&fresh).result, Finish::Failed);
        assert_eq!(flag(&fresh, "service", "unit_enabled"), None);
    }

    #[test]
    fn the_probes_of_apply_never_use_the_callers_environment() {
        // every read-only probe in this file goes through `run_fixed` (fixed PATH and a cleared environment on a real machine); the only
        // `run_checked` left outside the tests is the trait wiring of `RealHost`
        let src = include_str!("apply.rs");
        let code = src.split("mod tests {").next().unwrap();
        let left: Vec<&str> = code
            .lines()
            .filter(|l| l.contains("run_checked"))
            .filter(|l| !l.contains("fn run_checked") && !l.contains("SYSTEM.run_checked"))
            .collect();
        assert!(left.is_empty(), "{left:?}");
    }

    #[test]
    fn a_package_an_earlier_run_installed_stays_recorded_when_a_later_install_fails() {
        let sim = Sim::new();
        assert_eq!(do_apply(&sim).result, Finish::Applied);
        assert_eq!(flag(&sim, "package", "package_installed"), Some(true));
        // somebody removed the package by hand; the second run tries to install it again and fails
        {
            let mut w = sim.w();
            w.pkgs.remove("caddy");
            w.enabled.remove("caddy.service");
            w.active.remove("caddy.service");
            w.install_fails = true;
        }
        let r = do_apply(&sim);
        assert_eq!(r.result, Finish::Failed, "{:?}", r.steps);
        assert_eq!(flag(&sim, "package", "package_installed"), Some(true));
    }

    // ---- dry runs and output

    #[test]
    fn a_dry_run_of_remove_without_root_says_it_needs_root() {
        let sim = Sim::new();
        assert_eq!(do_apply(&sim).result, Finish::Applied);
        sim.w().root = false;
        sim.clear_log();
        for given in [None, Some(remove_plan_hash(&web()))] {
            let r = remove(&sim, &web(), given.as_deref(), true);
            assert_eq!(r.result, Finish::Refused(Refusal::NeedsRoot));
            assert_eq!(r.exit_code(), 4);
            let j = report_json(1, &r);
            assert_eq!(j["reason"], "needs_root");
            assert_eq!(j["applicable"], false);
            assert_eq!(j["dry_run"], true);
        }
        assert!(sim.log().is_empty());
    }

    #[test]
    fn a_dry_run_of_remove_lists_what_would_go_and_changes_nothing() {
        let sim = Sim::new();
        assert_eq!(do_apply(&sim).result, Finish::Applied);
        let snap = sim.snapshot();
        sim.clear_log();
        let r = remove(&sim, &web(), None, true);
        assert_eq!(r.result, Finish::Planned);
        assert_eq!(
            outcomes(&r),
            [
                ("caddyfile", "would_remove"),
                ("package", "would_remove"),
                ("apt-repo", "would_remove")
            ]
        );
        assert!(sim.log().is_empty());
        assert_eq!(sim.snapshot(), snap);
    }

    #[test]
    fn the_reports_are_one_object_with_the_documented_keys_and_no_escape_codes() {
        let sim = Sim::new();
        let r = do_apply(&sim);
        let j = report_json(1_800_000_000, &r);
        let mut keys: Vec<&str> = j.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "after",
                "dry_run",
                "message",
                "module",
                "params",
                "plan_hash",
                "reason",
                "result",
                "schema",
                "steps",
                "ts",
                "version"
            ]
        );
        assert_eq!(j["schema"], "stonewave.module_apply/1");
        assert_eq!(j["plan_hash"], hash());
        assert_eq!(j["result"], "applied");
        assert_eq!(j["after"]["summary"]["all_ok"], true);
        assert_eq!(j["after"]["ran"], true);
        let mut step_keys: Vec<&str> = j["steps"][0]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        step_keys.sort_unstable();
        assert_eq!(
            step_keys,
            ["before", "error", "id", "kind", "note", "outcome"]
        );
        for lang in [Lang::De, Lang::En] {
            let t = report_text(&r, lang);
            assert!(!t.contains('\u{1b}') && t.contains(&hash()));
        }
        let rm = do_remove(&sim);
        let j = report_json(1, &rm);
        let mut keys: Vec<&str> = j.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "dry_run",
                "kept_backups",
                "message",
                "module",
                "reason",
                "remove_plan_hash",
                "result",
                "schema",
                "steps",
                "ts",
                "version"
            ]
        );
        assert_eq!(j["schema"], "stonewave.module_remove/1");
        assert_eq!(j["remove_plan_hash"], remove_plan_hash(&web()));
    }

    #[test]
    fn every_changing_command_is_a_fixed_one_and_no_parameter_reaches_it() {
        let sim = Sim::new().with(|w| w.ufw = Some((true, vec![])));
        sim.put(UFW, "", 0o755);
        assert_eq!(do_apply(&sim).result, Finish::Applied);
        assert_eq!(do_remove(&sim).result, Finish::Removed);
        let allowed = [
            "curl",
            "gpg",
            "apt-get",
            "systemctl",
            "ufw",
            "write ",
            "delete ",
            "chmod ",
        ];
        for l in sim.log() {
            assert!(allowed.iter().any(|a| l.starts_with(a)), "{l}");
            assert!(
                !l.contains("example.com") || l.contains("dl.cloudsmith.io"),
                "{l}"
            );
        }
        assert_clean(&sim);
    }

    #[test]
    fn a_failure_text_is_cleaned_and_cut() {
        let t = tail(&format!("a\n\n{}\nb\u{7}c\n", "x".repeat(900)));
        assert!(t.chars().count() <= 500);
        assert!(!t.chars().any(char::is_control));
        assert!(tail("one\ntwo\nthree\nfour\nfive\nsix\nseven").starts_with("three"));
    }

    // ---- after the independent review: a state folder that is root's, a state that is validated, backups that are never lost

    const SERVICE: &str = "caddy.service";

    /// A machine where the user already had a Caddy package, a Caddyfile of their own and a keyring and a source list.
    fn lived_in() -> Sim {
        let sim = Sim::new().with(|w| {
            w.pkgs.insert("caddy".into());
            w.enabled.insert(SERVICE.into());
            w.active.insert(SERVICE.into());
        });
        sim.put(CADDYFILE, "my own caddyfile\n", 0o640);
        sim.put(KEYRING, "old key", 0o640);
        sim.put(LIST, "old list\n", 0o640);
        sim
    }

    fn backup_of(sim: &Sim, path: &str) -> String {
        state_json(sim)["steps"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|s| s["files"].as_array().unwrap().iter())
            .find(|f| f["path"] == path)
            .and_then(|f| f["backup"].as_str().map(str::to_owned))
            .unwrap_or_else(|| panic!("a backup of {path}"))
    }

    #[test]
    fn a_state_folder_that_is_not_roots_alone_stops_both_commands_before_anything_happens() {
        let sim = Sim::new();
        assert_eq!(do_apply(&sim).result, Finish::Applied);
        sim.w().bad_dirs.insert(STATE_DIR.to_owned());
        let snap = sim.snapshot();
        sim.clear_log();
        for r in [do_apply(&sim), do_remove(&sim)] {
            assert_eq!(r.result, Finish::Refused(Refusal::StateDirUnsafe));
            assert_eq!(r.exit_code(), 1);
            assert!(r.steps.is_empty());
        }
        let r = apply(&sim, &web(), &params(), Some(&hash()), false);
        assert_eq!(report_json(1, &r)["reason"], "state_dir_unsafe");
        assert!(sim.log().is_empty(), "{:?}", sim.log());
        assert_eq!(sim.snapshot(), snap);
        // the backup folder is checked as well
        let sim = lived_in();
        sim.w().bad_dirs.insert(backup_dir("web"));
        let r = do_apply(&sim);
        assert_eq!(r.result, Finish::Failed);
        assert!(!sim.log().iter().any(|l| l.starts_with("apt-get install")));
    }

    #[test]
    fn a_state_file_that_names_things_this_module_never_recorded_is_refused_and_nothing_is_touched()
    {
        let sim = lived_in();
        assert_eq!(do_apply(&sim).result, Finish::Applied);
        let good = state_json(&sim);
        let name = backup_of(&sim, KEYRING);
        type Change = Box<dyn Fn(&mut Value)>;
        let tamper: Vec<(&str, Change)> = vec![
            (
                "a path outside allowed_paths",
                Box::new(|v| v["steps"][0]["files"][0]["path"] = json!("/etc/passwd")),
            ),
            (
                "a path with ..",
                Box::new(|v| {
                    v["steps"][0]["files"][0]["path"] =
                        json!("/usr/share/keyrings/../../../etc/passwd")
                }),
            ),
            (
                "a path of another step",
                Box::new(|v| v["steps"][0]["files"][0]["path"] = json!(CADDYFILE)),
            ),
            (
                "a backup outside the folder",
                Box::new(|v| v["steps"][0]["files"][0]["backup"] = json!("/etc/shadow")),
            ),
            (
                "a backup with ..",
                Box::new(|v| {
                    v["steps"][0]["files"][0]["backup"] =
                        json!(format!("{}/../../../etc/shadow", backup_dir("web")))
                }),
            ),
            (
                "a backup in a sub folder",
                Box::new(|v| {
                    v["steps"][0]["files"][0]["backup"] =
                        json!(format!("{}/x/apt-repo-1", backup_dir("web")))
                }),
            ),
            (
                "a backup of another step",
                Box::new(|v| {
                    v["steps"][0]["files"][0]["backup"] =
                        json!(format!("{}/caddyfile-1", backup_dir("web")))
                }),
            ),
            (
                "an owner that is an option",
                Box::new(|v| {
                    v["steps"][0]["files"][0]["orig_owner"] = json!("--reference=/etc/shadow:root")
                }),
            ),
            (
                "an owner with an upper case name",
                Box::new(|v| v["steps"][0]["files"][0]["orig_owner"] = json!("Root:root")),
            ),
            (
                "a set-id mode",
                Box::new(|v| v["steps"][0]["files"][0]["orig_mode"] = json!(0o4755)),
            ),
            (
                "an edit copy outside the folder",
                Box::new(|v| v["steps"][0]["files"][0]["edits"] = json!(["/etc/shadow"])),
            ),
            (
                "a hash that is not a hash",
                Box::new(|v| v["steps"][0]["files"][0]["sha256"] = json!("../etc")),
            ),
            (
                "a step of another kind",
                Box::new(|v| v["steps"][0]["kind"] = json!("file")),
            ),
        ];
        for (what, f) in tamper {
            let mut st = good.clone();
            f(&mut st);
            sim.put(&state_path("web"), &st.to_string(), 0o600);
            let snap = sim.snapshot();
            sim.clear_log();
            for r in [do_remove(&sim), do_apply(&sim)] {
                assert_eq!(r.result, Finish::Refused(Refusal::StateInvalid), "{what}");
                assert_eq!(r.exit_code(), 1, "{what}");
            }
            let r = remove(&sim, &web(), None, true);
            assert_eq!(r.result, Finish::Refused(Refusal::StateInvalid), "{what}");
            assert!(sim.log().is_empty(), "{what}: {:?}", sim.log());
            assert_eq!(sim.snapshot(), snap, "{what}");
        }
        // the untouched state still works, and puts the old content back
        sim.put(&state_path("web"), &good.to_string(), 0o600);
        assert_eq!(do_remove(&sim).result, Finish::Removed);
        assert_eq!(sim.text(KEYRING).as_deref(), Some("old key"));
        assert!(sim.text(&name).is_none());
    }

    #[test]
    fn a_second_run_at_the_same_time_is_refused() {
        let sim = Sim::new().with(|w| w.lock_busy = true);
        let before = sim.snapshot();
        let r = do_apply(&sim);
        assert_eq!(r.result, Finish::Refused(Refusal::Busy));
        assert_eq!(r.exit_code(), 1);
        assert_eq!(report_json(1, &r)["reason"], "busy");
        sim.w().dirs.insert(STATE_DIR.to_owned());
        assert_eq!(do_remove(&sim).result, Finish::Refused(Refusal::Busy));
        assert!(sim.log().is_empty());
        assert_eq!(sim.snapshot(), before);
        // a dry run only looks and does not wait for anybody
        assert_eq!(
            remove(&sim, &web(), None, true).result,
            Finish::NothingToRemove
        );
    }

    #[test]
    fn a_path_that_is_a_symbolic_link_is_refused_and_left_alone() {
        let sim = Sim::new();
        sim.put(LIST, "somewhere else\n", 0o644);
        sim.w().symlinks.insert(LIST.to_owned());
        let r = do_apply(&sim);
        assert_eq!(r.result, Finish::Failed);
        let e = r.steps[0].error.clone().unwrap();
        assert!(e.contains("symbolic link"), "{e}");
        assert_eq!(sim.text(LIST).as_deref(), Some("somewhere else\n"));
        assert!(!sim.log().iter().any(|l| l == &format!("write {LIST} 0644")));
    }

    #[test]
    fn a_hand_edit_is_copied_before_a_later_apply_repairs_it_and_the_copy_survives_a_remove() {
        let sim = lived_in();
        assert_eq!(do_apply(&sim).result, Finish::Applied);
        sim.put(CADDYFILE, "edited by hand\n", 0o644);
        assert_eq!(do_apply(&sim).result, Finish::Applied);
        let st = state_json(&sim);
        let rec = st["steps"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|s| s["files"].as_array().unwrap().iter())
            .find(|f| f["path"] == CADDYFILE)
            .unwrap()
            .clone();
        let edits = rec["edits"].as_array().unwrap();
        assert_eq!(edits.len(), 1);
        let edit = edits[0].as_str().unwrap().to_owned();
        assert_eq!(sim.text(&edit).as_deref(), Some("edited by hand\n"));
        // the first backup (what the user had before the first apply) was not touched
        assert_eq!(
            sim.text(&backup_of(&sim, CADDYFILE)).as_deref(),
            Some("my own caddyfile\n")
        );
        let r = do_remove(&sim);
        assert_eq!(r.result, Finish::Removed, "{:?}", r.steps);
        assert_eq!(sim.text(CADDYFILE).as_deref(), Some("my own caddyfile\n"));
        assert_eq!(
            sim.text(&edit).as_deref(),
            Some("edited by hand\n"),
            "the edit stays"
        );
        assert_eq!(r.kept, vec![edit.clone()]);
        let j = report_json(1, &r);
        assert_eq!(j["kept_backups"], json!([edit]));
        assert!(report_text(&r, Lang::En).contains(&edit));
    }

    #[test]
    fn a_file_left_in_place_keeps_the_backup_of_the_original() {
        let sim = lived_in();
        assert_eq!(do_apply(&sim).result, Finish::Applied);
        let backup = backup_of(&sim, CADDYFILE);
        sim.put(CADDYFILE, "changed after the apply\n", 0o644);
        let r = do_remove(&sim);
        assert_eq!(r.result, Finish::Removed, "{:?}", r.steps);
        let step = r.steps.iter().find(|s| s.id == "caddyfile").unwrap();
        assert_eq!(step.outcome, Outcome::LeftInPlace);
        assert_eq!(
            sim.text(CADDYFILE).as_deref(),
            Some("changed after the apply\n")
        );
        assert_eq!(
            sim.text(&backup).as_deref(),
            Some("my own caddyfile\n"),
            "the original is not deleted"
        );
        assert!(r.kept.contains(&backup));
        // the backups of the files that were put back are gone
        assert!(sim.text(&backup_of_before(&sim)).is_none());
    }

    /// The (now deleted) backup of the keyring: its name is the same for the same path.
    fn backup_of_before(_: &Sim) -> String {
        format!(
            "{}/apt-repo-{}.1",
            backup_dir("web"),
            &sha(KEYRING.as_bytes())[..12]
        )
    }

    #[test]
    fn backups_have_names_of_their_own_and_one_that_exists_is_never_overwritten() {
        let sim = lived_in();
        // somebody (an earlier cut-off run) left a backup under the first name
        let first = backup_of_before(&sim);
        sim.put(&first, "an earlier backup", 0o600);
        assert_eq!(do_apply(&sim).result, Finish::Applied);
        let key = backup_of(&sim, KEYRING);
        let list = backup_of(&sim, LIST);
        assert_ne!(key, list, "two files of one step have two backups");
        assert_ne!(key, first, "the name that was taken is not used");
        assert_eq!(sim.text(&first).as_deref(), Some("an earlier backup"));
        assert_eq!(sim.text(&key).as_deref(), Some("old key"));
        assert_eq!(sim.text(&list).as_deref(), Some("old list\n"));
        assert_eq!(do_remove(&sim).result, Finish::Removed);
        assert_eq!(sim.text(KEYRING).as_deref(), Some("old key"));
        assert_eq!(sim.text(LIST).as_deref(), Some("old list\n"));
    }

    #[test]
    fn an_intent_without_the_deed_is_not_undone_blindly() {
        // the state says a package was installed and a unit enabled, but the machine says otherwise (the apply was cut off in between)
        let sim = Sim::new();
        assert_eq!(do_apply(&sim).result, Finish::Applied);
        {
            let mut w = sim.w();
            w.pkgs.clear();
            w.enabled.clear();
            w.active.clear();
        }
        sim.clear_log();
        let r = do_remove(&sim);
        assert_eq!(r.result, Finish::Removed, "{:?}", r.steps);
        let log = sim.log();
        assert!(
            !log.iter().any(|l| l.starts_with("apt-get remove")),
            "{log:?}"
        );
        assert!(
            !log.iter()
                .any(|l| l.starts_with("systemctl disable") || l.starts_with("systemctl stop")),
            "{log:?}"
        );
        // and with ufw, a rule that is not there is not deleted
        let sim = Sim::new().with(|w| w.ufw = Some((true, vec![])));
        sim.put(UFW, "", 0o755);
        assert_eq!(do_apply(&sim).result, Finish::Applied);
        sim.w().ufw.as_mut().unwrap().1.clear();
        sim.clear_log();
        assert_eq!(do_remove(&sim).result, Finish::Removed);
        assert!(
            !sim.log()
                .iter()
                .any(|l| l.starts_with("ufw --force delete"))
        );
    }

    #[test]
    fn the_intent_is_on_disk_before_the_command_that_does_the_deed() {
        // a failing install: the state held the intent when the command ran, and holds nothing afterwards
        let sim = Sim::new().with(|w| w.install_fails = true);
        let r = do_apply(&sim);
        assert_eq!(r.result, Finish::Failed);
        let log = sim.log();
        let install = log
            .iter()
            .position(|l| l.starts_with("apt-get install"))
            .unwrap();
        let wrote = log[..install]
            .iter()
            .rposition(|l| l.starts_with("write /var/lib/stonewave-modules/web.json"))
            .unwrap();
        assert!(
            wrote > 0 && wrote < install,
            "a state write comes right before the install: {log:?}"
        );
        let st = state_json(&sim);
        assert!(
            st["steps"]
                .as_array()
                .unwrap()
                .iter()
                .all(|s| s["package_installed"] == false)
        );
    }

    #[test]
    fn every_apt_get_waits_for_the_lock_and_keeps_the_admins_configuration_files() {
        let sim = Sim::new();
        assert_eq!(do_apply(&sim).result, Finish::Applied);
        assert_eq!(do_remove(&sim).result, Finish::Removed);
        let apt: Vec<String> = sim
            .log()
            .into_iter()
            .filter(|l| l.starts_with("apt-get"))
            .collect();
        assert_eq!(apt.len(), 3, "{apt:?}");
        for l in apt {
            assert!(l.contains("DPkg::Lock::Timeout=120"), "{l}");
            assert!(l.contains("Dpkg::Options::=--force-confold"), "{l}");
            assert!(l.contains("Dpkg::Options::=--force-confdef"), "{l}");
        }
    }

    #[test]
    fn rules_that_ufw_prints_with_a_comment_are_understood_and_never_make_an_apply_fail() {
        let sim = Sim::new().with(|w| {
            w.ufw = Some((true, vec![]));
            w.ufw_comments = true;
        });
        sim.put(UFW, "", 0o755);
        let r = do_apply(&sim);
        assert_eq!(r.result, Finish::Applied, "{:?}", r.steps);
        assert!(statuses(&sim).iter().all(|(_, s)| *s == Status::Ok));
        let r = do_apply(&sim);
        assert_eq!(r.result, Finish::Unchanged, "{:?}", r.steps);
        // rules that were there before, with a comment: nothing is added, nothing is recorded, the check is ok
        let sim = Sim::new().with(|w| {
            w.ufw = Some((true, vec!["80/tcp".into(), "443/tcp".into()]));
            w.ufw_comments = true;
        });
        sim.put(UFW, "", 0o755);
        let r = do_apply(&sim);
        assert_eq!(r.result, Finish::Applied, "{:?}", r.steps);
        assert!(
            !sim.log().iter().any(|l| l.starts_with("ufw allow")),
            "{:?}",
            sim.log()
        );
        assert_eq!(do_remove(&sim).result, Finish::Removed);
        assert_eq!(
            sim.w().ufw.as_ref().unwrap().1,
            vec!["80/tcp".to_owned(), "443/tcp".to_owned()],
            "the rules that were there stay"
        );
    }

    #[test]
    fn a_key_check_asks_for_the_key_through_the_probe_so_the_real_one_uses_a_throwaway_home() {
        // the made-up server answers `run_checked("gpg", ..)`; the default of `Probe::key_colons` is exactly that call
        let sim = Sim::new();
        sim.put("/k", &key_text(&[(FP, '-')]), 0o644);
        let r = sim.key_colons("/k").unwrap();
        assert_eq!(key_verdict(&r.stdout, FP), KeyVerdict::Pinned);
    }

    // ---- the real machine, where the test can run without root

    #[cfg(unix)]
    mod real_machine {
        use super::super::real::{lock_file, owner_ids, secure_dir_as};
        use super::super::*;
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};

        /// A new folder of this test under the system's temp folder.
        fn scratch(tag: &str) -> std::path::PathBuf {
            let mut b = [0u8; 6];
            getrandom::getrandom(&mut b).unwrap();
            let name: String = b.iter().map(|x| format!("{x:02x}")).collect();
            let p = std::env::temp_dir().join(format!("swtest-{tag}-{name}"));
            std::fs::DirBuilder::new().mode(0o755).create(&p).unwrap();
            p
        }

        fn me() -> (u32, u32) {
            // SAFETY: both calls have no arguments and cannot fail.
            unsafe { (libc::geteuid(), libc::getegid()) }
        }

        fn me_str() -> String {
            let (u, g) = me();
            format!("{u}:{g}")
        }

        #[test]
        fn write_atomic_sets_the_mode_and_owner_on_the_file_replaces_it_and_leaves_no_temp_file() {
            let dir = scratch("write");
            let file = dir.join("f.conf");
            let path = file.to_string_lossy().into_owned();
            RealHost
                .write_atomic(&path, b"one\n", 0o640, &me_str())
                .unwrap();
            let m = std::fs::metadata(&file).unwrap();
            assert_eq!(m.permissions().mode() & 0o7777, 0o640);
            assert_eq!((m.uid(), m.gid()), me());
            RealHost
                .write_atomic(&path, b"two\n", 0o600, &me_str())
                .unwrap();
            assert_eq!(std::fs::read(&file).unwrap(), b"two\n");
            assert_eq!(
                std::fs::metadata(&file).unwrap().permissions().mode() & 0o7777,
                0o600
            );
            let names: Vec<_> = std::fs::read_dir(&dir)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            assert_eq!(names, ["f.conf"], "no temp file is left");
            // an owner that does not exist: the step fails and nothing is left either
            let e = RealHost
                .write_atomic(&path, b"three\n", 0o600, "nosuchuser-x:nosuchgroup-x")
                .unwrap_err();
            assert!(e.contains("does not exist"), "{e}");
            assert_eq!(std::fs::read(&file).unwrap(), b"two\n");
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
            std::fs::remove_dir_all(&dir).unwrap();
        }

        #[test]
        fn write_atomic_does_not_follow_a_link_at_the_target_and_set_mode_owner_does_not_either() {
            let dir = scratch("link");
            let victim = dir.join("victim");
            std::fs::write(&victim, b"precious").unwrap();
            std::fs::set_permissions(&victim, std::fs::Permissions::from_mode(0o600)).unwrap();
            let link = dir.join("link");
            std::os::unix::fs::symlink(&victim, &link).unwrap();
            let l = link.to_string_lossy().into_owned();
            assert!(RealHost.is_symlink(&l));
            let e = RealHost
                .write_atomic(&l, b"overwritten", 0o644, &me_str())
                .unwrap_err();
            assert!(e.contains("symbolic link"), "{e}");
            assert!(RealHost.set_mode_owner(&l, 0o666, &me_str()).is_err());
            assert_eq!(std::fs::read(&victim).unwrap(), b"precious");
            assert_eq!(
                std::fs::metadata(&victim).unwrap().permissions().mode() & 0o7777,
                0o600
            );
            assert!(
                std::fs::symlink_metadata(&link)
                    .unwrap()
                    .file_type()
                    .is_symlink(),
                "the admin's link is still a link"
            );
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2, "no temp file");
            // a plain file: the mode follows
            let plain = victim.to_string_lossy().into_owned();
            RealHost.set_mode_owner(&plain, 0o640, &me_str()).unwrap();
            assert_eq!(
                std::fs::metadata(&victim).unwrap().permissions().mode() & 0o7777,
                0o640
            );
            std::fs::remove_dir_all(&dir).unwrap();
        }

        #[test]
        fn the_throwaway_folder_is_private_and_only_such_folders_are_removed() {
            let tmp = RealHost.make_private_dir().unwrap();
            let m = std::fs::metadata(&tmp).unwrap();
            assert_eq!(m.permissions().mode() & 0o777, 0o700);
            assert!(tmp.starts_with("/tmp/stonewave-"));
            std::fs::write(format!("{tmp}/inside"), b"x").unwrap();
            RealHost.remove_private_dir(&tmp);
            assert!(!std::path::Path::new(&tmp).exists());
            // another folder is never removed, whatever it holds
            let other = scratch("keep");
            std::fs::write(other.join("data"), b"x").unwrap();
            RealHost.remove_private_dir(&other.to_string_lossy());
            RealHost.remove_private_dir("/tmp/stonewave-x/../../etc");
            RealHost.remove_private_dir("/tmp/stonewave-a/b");
            assert!(other.join("data").exists());
            std::fs::remove_dir_all(&other).unwrap();
        }

        #[test]
        fn the_state_folder_has_to_be_a_plain_folder_of_root_with_mode_0700_in_a_folder_only_root_writes_to()
         {
            let parent = scratch("secure");
            let dir = parent.join("state");
            let d = dir.to_string_lossy().into_owned();
            let uid = me().0;
            assert_eq!(secure_dir_as(&d, false, uid), Ok(false));
            assert_eq!(secure_dir_as(&d, true, uid), Ok(true));
            assert_eq!(
                std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
                0o700
            );
            assert_eq!(secure_dir_as(&d, false, uid), Ok(true));
            // not owned by "root" (here: by somebody who is not the uid asked for)
            assert!(secure_dir_as(&d, false, uid + 1).is_err());
            // a mode that lets the group in
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o750)).unwrap();
            assert!(secure_dir_as(&d, false, uid).is_err());
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
            // a link to a good folder is not a folder
            let link = parent.join("link");
            std::os::unix::fs::symlink(&dir, &link).unwrap();
            assert!(secure_dir_as(&link.to_string_lossy(), false, uid).is_err());
            // a folder above that others can write to
            std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o775)).unwrap();
            assert!(secure_dir_as(&d, false, uid).is_err());
            std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(secure_dir_as(&d, false, uid), Ok(true));
            std::fs::remove_dir_all(&parent).unwrap();
        }

        #[test]
        fn the_lock_is_exclusive_and_goes_with_the_holder() {
            let dir = scratch("lock");
            let f = dir.join("lock").to_string_lossy().into_owned();
            let first = lock_file(&f).unwrap();
            assert!(first.is_some());
            assert!(
                lock_file(&f).unwrap().is_none(),
                "a second holder is refused"
            );
            drop(first);
            assert!(
                lock_file(&f).unwrap().is_some(),
                "free again once the holder is gone"
            );
            std::fs::remove_dir_all(&dir).unwrap();
        }

        #[test]
        fn owners_are_looked_up_by_name_or_taken_as_numbers() {
            assert_eq!(owner_ids("root:0").unwrap(), (0, 0));
            assert_eq!(owner_ids("5:6").unwrap(), (5, 6));
            assert!(owner_ids("nosuchuser-x:0").is_err());
            assert!(owner_ids("root").is_err());
        }
    }
}
