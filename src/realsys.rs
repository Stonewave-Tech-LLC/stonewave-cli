//! The real machine behind [`crate::setup::Sys`]. Linux only in effect: files are written with
//! exact modes, commands run with a time limit, and nothing is ever run through a shell.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use crate::setup::{Run, Stat, Sys};

/// `systemctl enable --now` and `useradd` can take a moment on a busy server.
const COMMAND_LIMIT: Duration = Duration::from_secs(60);

pub struct RealSys;

impl Sys for RealSys {
    fn read(&self, path: &str) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }

    fn exists(&self, path: &str) -> bool {
        std::path::Path::new(path).exists()
    }

    fn stat(&self, path: &str) -> Option<Stat> {
        let r = self.run("stat", &["-c", "%a:%U:%G", path]);
        if !r.ok {
            return None;
        }
        let mut it = r.out.trim().split(':');
        Some(Stat {
            mode: u32::from_str_radix(it.next()?, 8).ok()?,
            user: it.next()?.to_owned(),
            group: it.next()?.to_owned(),
        })
    }

    fn write(&self, path: &str, content: &str, mode: u32) -> Result<(), String> {
        let target = std::path::Path::new(path);
        let dir = target.parent().ok_or("no folder")?;
        let name = target.file_name().ok_or("no file name")?.to_string_lossy();
        // Same folder, so the rename is atomic; the rights are set when the file is created, so the
        // content is never readable with looser rights than asked for.
        let tmp = dir.join(format!(".{name}.tmp{}", std::process::id()));
        let _ = std::fs::remove_file(&tmp);
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(mode);
        }
        #[cfg(not(unix))]
        let _ = mode;
        let mut f = opts
            .open(&tmp)
            .map_err(|e| format!("{}: {e}", tmp.display()))?;
        let result = f
            .write_all(content.as_bytes())
            .and_then(|()| f.sync_all())
            .map_err(|e| format!("{}: {e}", tmp.display()));
        drop(f);
        if let Err(e) = result {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        std::fs::rename(&tmp, target).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("{path}: {e}")
        })
    }

    fn mkdir(&self, path: &str, mode: u32) -> Result<(), String> {
        std::fs::create_dir_all(path).map_err(|e| format!("{path}: {e}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
                .map_err(|e| format!("{path}: {e}"))?;
        }
        #[cfg(not(unix))]
        let _ = mode;
        Ok(())
    }

    fn chmod_file(&self, path: &str, mode: u32) -> Result<(), String> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, PermissionsExt};
            let err = |e: std::io::Error| format!("{path}: {e}");
            // Open first (this follows a link), then check that what is open is a regular file and the very file the path
            // names now: a link planted before the open leads to another file (different identity), one planted after
            // shows as a link. Only then change the mode, on the open file.
            // No-follow and non-blocking: a link in the last place is refused at once instead of followed, and a FIFO planted there
            // cannot hold root in `open` until somebody writes to it.
            use std::os::unix::fs::OpenOptionsExt;
            let file = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(path)
                .map_err(err)?;
            let opened = file.metadata().map_err(err)?;
            let named = std::fs::symlink_metadata(path).map_err(err)?;
            if !opened.is_file()
                || !named.is_file()
                || (opened.dev(), opened.ino()) != (named.dev(), named.ino())
            {
                return Err(format!(
                    "{path} is not the plain file it was a moment ago: refused"
                ));
            }
            file.set_permissions(std::fs::Permissions::from_mode(mode))
                .map_err(err)
        }
        #[cfg(not(unix))]
        {
            let _ = (path, mode);
            Err("unsupported".into())
        }
    }

    fn remove(&self, path: &str) {
        let _ = std::fs::remove_file(path);
    }

    fn run(&self, cmd: &str, args: &[&str]) -> Run {
        let spawned = Command::new(cmd)
            .args(args)
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();
        let mut child = match spawned {
            Ok(c) => c,
            Err(e) => {
                return Run {
                    ok: false,
                    out: format!("{cmd}: {e}"),
                };
            }
        };
        let mut stdout = child.stdout.take();
        let mut stderr = child.stderr.take();
        let (tx, rx) = mpsc::channel();
        // Collect output on a side thread: a full pipe must not stall the command, and a hanging
        // command must not stall setup.
        let reader = std::thread::spawn(move || {
            let mut out = String::new();
            if let Some(s) = stdout.as_mut() {
                let _ = s.read_to_string(&mut out);
            }
            let mut err = String::new();
            if let Some(s) = stderr.as_mut() {
                let _ = s.read_to_string(&mut err);
            }
            let _ = tx.send((out, err));
        });
        let started = std::time::Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(s)) => break Some(s),
                Ok(None) if started.elapsed() < COMMAND_LIMIT => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
            }
        };
        let (out, err) = rx.recv_timeout(Duration::from_secs(2)).unwrap_or_default();
        let _ = reader.join();
        match status {
            Some(s) => Run {
                ok: s.success(),
                out: if out.trim().is_empty() { err } else { out },
            },
            None => Run {
                ok: false,
                out: format!("{cmd}: timed out"),
            },
        }
    }

    fn listening(&self, port: u16) -> bool {
        let addr: SocketAddr = ([127, 0, 0, 1], port).into();
        TcpStream::connect_timeout(&addr, Duration::from_millis(800)).is_ok()
    }

    fn pause(&self, ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }

    fn is_symlink(&self, path: &str) -> bool {
        std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
    }

    fn euid(&self) -> u32 {
        std::fs::read_to_string("/proc/self/status")
            .ok()
            .as_deref()
            .and_then(crate::doctor::parse_euid)
            .unwrap_or(u32::MAX)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("sw-realsys-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn mode(p: &std::path::Path) -> u32 {
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn chmod_changes_a_plain_file() {
        let d = dir("plain");
        let f = d.join("key");
        std::fs::write(&f, "x").unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o644)).unwrap();
        RealSys.chmod_file(f.to_str().unwrap(), 0o600).unwrap();
        assert_eq!(mode(&f), 0o600);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn chmod_on_a_fifo_returns_at_once_instead_of_waiting_for_a_writer() {
        let d = dir("fifo");
        let fifo = d.join("key");
        let c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o644) }, 0);
        let path = fifo.to_str().unwrap().to_owned();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(RealSys.chmod_file(&path, 0o600));
        });
        let answer = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("chmod_file blocked on the FIFO");
        assert!(answer.is_err(), "a FIFO is not a plain file");
        assert_eq!(mode(&fifo), 0o644, "untouched");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn chmod_never_changes_what_a_link_points_to() {
        let d = dir("link");
        let target = d.join("target");
        std::fs::write(&target, "x").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).unwrap();
        let link = d.join("key");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(RealSys.chmod_file(link.to_str().unwrap(), 0o600).is_err());
        assert_eq!(
            mode(&target),
            0o644,
            "the file behind the link is untouched"
        );
        let _ = std::fs::remove_dir_all(&d);
    }
}
