//! The two long-running or forced commands on a connected server: `stonewave daemon` (the service) and
//! `stonewave agent-shell` (the forced command of the agent sshd).
//!
//! Neither can run an arbitrary command. The daemon keeps the line to Wave (see `tunnel.rs`), reports
//! health and, on a Linux server, which services run there (see `services_frame.rs`); `agent-shell` (see `agent_shell.rs`) knows a fixed list of named operations (`health`, `logs`) and refuses
//! everything else.
//!
//! On a Windows PC the daemon runs in "PC mode" (`pc_service.rs`): the same line to Wave, but it only reports (the PC health report of
//! `pc_health.rs`) and refuses every `open` (`tunnel::Settings::pc`); it keeps its files and its log in the private folders of the user,
//! and it stays off for good once Wave has cut the PC off (the marker file `revoked`).

use std::cell::RefCell;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::connect::Account;
use crate::pc_service::{self, Layout, PcLog};
use crate::relay::{self, Identity, Paths, ServerKey};
use crate::tunnel::{self, CurlTransport, EXIT_REVOKED, End, Settings, Transport};
use crate::{doctor, health, setup, sshport};

/// Where the lines of the daemon go: the log file of a PC (see [`install_log`]), else standard error (the journal of a Linux server).
static LOG: Mutex<Option<PcLog>> = Mutex::new(None);

/// One line with the UTC time in front. The journal dates lines itself; the optional log file of `setup` does not, and the agent
/// reads that file by time. Never a key, a token or a signed header: callers pass states and names only.
fn emit(args: std::fmt::Arguments<'_>) {
    let line = format!("{} {args}", crate::agent::timefmt::now_iso());
    if let Ok(mut log) = LOG.lock()
        && let Some(file) = log.as_mut()
        && file.write_line(&line).is_ok()
    {
        return;
    }
    eprintln!("{line}");
}

/// A line on the log (PC) or on stderr (server).
macro_rules! say {
    ($($a:tt)*) => {
        emit(format_args!($($a)*))
    };
}

pub const HEALTH_FILE: &str = "/var/lib/stonewave/health.json";
pub const TUNNEL_FILE: &str = "/var/lib/stonewave/tunnel.json";

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

/// The health report as JSON text (the `v` of a health frame).
pub fn health_text() -> String {
    health::report(&doctor::SYSTEM, now_secs()).to_string()
}

/// What `stonewave status` reads: the state of the line, written whenever it changes.
fn write_tunnel_state_to(file: &Path, state: &str, detail: &str) {
    let v = serde_json::json!({ "state": state, "detail": detail, "ts": now_secs() });
    write_state_file(file, &(v.to_string() + "\n"));
}

/// Files whose last write failed and was said so: a file that cannot be written (a folder that is not there) is said once, not every
/// minute, and again only after a write worked in between.
static WRITE_FAILED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// Writes a state file; a failure is logged the first time only.
fn write_state_file(file: &Path, text: &str) {
    let mut said = WRITE_FAILED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match write_atomic(file, text) {
        Ok(()) => said.retain(|f| f != file),
        Err(e) => {
            if !said.iter().any(|f| f == file) {
                said.push(file.to_owned());
                say!("stonewaved: cannot write {}: {e}", file.display());
            }
        }
    }
}

/// What differs between the daemon of a Linux server and the daemon of a Windows PC.
struct Mode {
    paths: Paths,
    health_file: PathBuf,
    tunnel_file: PathBuf,
    settings: Settings,
    /// `Some` on a PC: where its files are, for the marker.
    pc: Option<Layout>,
    /// How long the loop that waits for a key sleeps between two looks.
    key_wait: Duration,
    /// What looks at the services of this machine for the report to Wave. `None` on a PC: `server services` is for Linux servers.
    services: Option<fn() -> crate::services::Report>,
}

impl Mode {
    fn server() -> Mode {
        Mode {
            paths: Paths::system(),
            health_file: PathBuf::from(HEALTH_FILE),
            tunnel_file: PathBuf::from(TUNNEL_FILE),
            settings: Settings {
                // setup takes another port where the usual one is taken, and writes it into the configuration of the agent sshd
                // none where the server was set up without SSH for agents: every `open` is then refused
                agent_addr: (!Path::new(setup::NO_AGENT_SSH).exists()).then(|| {
                    SocketAddr::from((
                        [127, 0, 0, 1],
                        sshport::in_config(
                            std::fs::read_to_string(setup::SSHD_CONFIG).ok().as_deref(),
                        ),
                    ))
                }),
                ..Settings::default()
            },
            pc: None,
            key_wait: Duration::from_secs(60),
            services: Some(services_look),
        }
    }

    fn pc(layout: Layout) -> Mode {
        Mode {
            paths: layout.paths(),
            health_file: layout.health(),
            tunnel_file: layout.tunnel(),
            settings: Settings::pc(),
            pc: Some(layout),
            key_wait: Duration::from_secs(60),
            services: None,
        }
    }
}

/// What `server services` finds with the rights the daemon has.
fn services_look() -> crate::services::Report {
    crate::services::collect(&doctor::SYSTEM)
}

/// The `v` of a services frame made of a look, fitted to what Wave accepts; nothing for a look that is held back.
fn services_value(
    look: fn() -> crate::services::Report,
    settled: &RefCell<crate::services_frame::Settled>,
) -> Option<serde_json::Value> {
    settled.borrow_mut().frame(now_secs(), look())
}

/// The text of the health report of this machine.
fn report_text(pc: bool) -> String {
    if pc {
        crate::pc_health::report_text(now_secs())
    } else {
        health_text()
    }
}

/// The daemon, to its end. Returns the exit code: [`EXIT_REVOKED`] when Wave cut this machine off, 0 on a PC that is stopped for good
/// (the marker was there at the start), 1 when the line ended some other way. `make` builds the transport (a test brings a made-up one).
fn serve<T: Transport>(
    m: &Mode,
    make: &dyn Fn(&Account, &Identity, ServerKey) -> Arc<T>,
    stop: &AtomicBool,
) -> u8 {
    let pc = m.pc.is_some();
    // A PC that Wave cut off stays off, whoever starts the program: one line, no connection, exit 0 (the wrapper reads the marker too).
    if let Some(layout) = &m.pc
        && pc_service::is_revoked(layout)
    {
        say!(
            "stonewaved: Wave cut this PC off earlier; staying off (run `stonewave connect` to connect it again)"
        );
        return 0;
    }
    // The report is also kept on disk for `status` and for the agent shell, whether or not Wave is reached.
    let health_file = m.health_file.clone();
    let report: Arc<dyn Fn() -> String + Send + Sync> = Arc::new(move || {
        let text = report_text(pc);
        let wrapped = format!(r#"{{"ts":{},"health":{text}}}"#, now_secs());
        write_state_file(&health_file, &(wrapped + "\n"));
        text
    });

    // Without a key the daemon only keeps the local report. It looks again every round, so a server that is connected while
    // it runs (`connect` after `setup`) goes online without anyone restarting the service.
    let mut told = false;
    let (key, identity) = loop {
        if let Some(found) = relay::load(&m.paths) {
            break found;
        }
        if stop.load(Ordering::Relaxed) {
            return 1;
        }
        if !told {
            say!(
                "stonewaved: this {} is not connected to Wave yet (no server key); keeping the local health report only",
                if pc { "PC" } else { "server" }
            );
            told = true;
        }
        write_tunnel_state_to(
            &m.tunnel_file,
            "local",
            if pc {
                "not connected: run `stonewave connect`"
            } else {
                "not connected: run `sudo stonewave connect`"
            },
        );
        report();
        std::thread::sleep(m.key_wait);
    };
    let relay_addr = match Account::parse(&identity.relay) {
        Ok(a) => a,
        Err(e) => {
            say!("stonewaved: the relay address in server.json is not usable: {e}");
            // Exit 78 makes the wrapper stop, but no marker is written (Wave did not cut this PC off): say why in the state file, so
            // that `doctor` can tell the user how to get going again.
            write_tunnel_state_to(
                &m.tunnel_file,
                pc_service::STATE_STOPPED,
                "the relay address in server.json is not usable",
            );
            return EXIT_REVOKED;
        }
    };
    let name = identity.name.clone();
    let company = identity.company.clone();
    let transport = make(&relay_addr, &identity, key);
    say!(
        "stonewaved: {name} for {company} via {}",
        relay_addr.host_text()
    );
    // On a PC, a company without server connections is refused by Wave again and again; that is said once, in a calm sentence.
    let refused_said = AtomicBool::new(false);
    let status = |state: &str, detail: &str| {
        write_tunnel_state_to(&m.tunnel_file, state, detail);
        if pc {
            if detail.contains(crate::flow::RELAY_NOT_ENABLED) {
                if !refused_said.swap(true, Ordering::Relaxed) {
                    say!(
                        "stonewaved: {}",
                        pc_service::relay_not_enabled_line(crate::lang::Lang::En)
                    );
                }
                return;
            }
            if state == "connecting" && refused_said.load(Ordering::Relaxed) {
                return;
            }
            refused_said.store(false, Ordering::Relaxed);
        }
        say!("stonewaved: {state} {detail}");
    };
    let services = m.services.map(|look| {
        let settled = RefCell::default();
        tunnel::Services {
            report: Box::new(move || services_value(look, &settled)),
            refused: Box::new(|| {
                say!("stonewaved: Wave does not take the services report; trying again once a day");
            }),
        }
    });
    match tunnel::run_forever(transport, &m.settings, report, services, &status, stop) {
        End::Revoked => {
            if let Some(layout) = &m.pc {
                // stay off after a restart of the program or of the PC, until `connect` is run anew
                if let Err(e) = pc_service::mark_revoked(layout, now_secs()) {
                    say!("stonewaved: cannot write the marker file: {e}");
                }
                say!(
                    "stonewaved: Wave cut this PC off; stopping for good (`stonewave connect` to start again)"
                );
            } else {
                say!(
                    "stonewaved: Wave cut this server off; stopping for good (`sudo stonewave setup` to start again)"
                );
            }
            EXIT_REVOKED
        }
        // Exit 1 on purpose, also for `relay_not_enabled` after a successful enrol: the user's goal (this PC online) was not reached,
        // so the wrapper starts the daemon again after 20 s and the PC goes online as soon as Wave switches the company on.
        End::Retry(_) => 1,
    }
}

fn real_transport(relay_addr: &Account, identity: &Identity, key: ServerKey) -> Arc<CurlTransport> {
    Arc::new(CurlTransport {
        base: relay_addr.base().to_owned(),
        server_ref: identity.server_ref.clone(),
        key,
    })
}

pub fn run_daemon() -> ExitCode {
    if crate::platform::has_pc_daemon(&crate::platform::Os::current()) {
        return run_pc_daemon();
    }
    ExitCode::from(serve(
        &Mode::server(),
        &real_transport,
        &AtomicBool::new(false),
    ))
}

/// The log of a PC: a file in the private log folder. When it cannot be made, lines go to stderr (which the hidden task does not keep).
fn install_log(layout: &Layout) {
    let user = crate::agent::dirs::Dirs::system()
        .map(|d| d.win_user)
        .unwrap_or_default();
    let exec = crate::agent::exec::System;
    let acl = crate::agent::key::Acl {
        exec: &exec,
        user: &user,
    };
    let opened = crate::agent::key::ensure_private_dir(&layout.logs, &acl)
        .and_then(|()| PcLog::open(&layout.log(), pc_service::LOG_MAX));
    match opened {
        Ok(log) => {
            if let Ok(mut slot) = LOG.lock() {
                *slot = Some(log);
            }
        }
        Err(e) => eprintln!("stonewaved: cannot open the log file: {e}"),
    }
}

/// `stonewave daemon` on a Windows PC.
fn run_pc_daemon() -> ExitCode {
    let Some(layout) = Layout::current() else {
        eprintln!("stonewaved: LOCALAPPDATA is not set");
        return ExitCode::FAILURE;
    };
    install_log(&layout);
    ExitCode::from(serve(
        &Mode::pc(layout),
        &real_transport,
        &AtomicBool::new(false),
    ))
}

/// The forced command of the agent sshd (see `agent_shell.rs`).
pub fn run_agent_shell() -> ExitCode {
    crate::agent_shell::run()
}

#[cfg(test)]
mod tests {
    use std::io::BufRead;

    use super::*;
    use crate::agent::key::testdir::TempDir;
    use crate::tunnel::TunnelError;

    const REF: &str = "11111111-1111-4111-8111-111111111111.22222222-2222-4222-8222-222222222222";

    /// A relay that always says the server was revoked, and counts the connections that were tried.
    struct Revoking {
        tries: std::sync::atomic::AtomicUsize,
    }
    impl Transport for Revoking {
        fn open_stream(&self) -> Result<Box<dyn BufRead + Send>, TunnelError> {
            self.tries.fetch_add(1, Ordering::SeqCst);
            Err(TunnelError::Refused("server_revoked".into()))
        }
        fn post(&self, _: &str, _: &str) -> Result<(), TunnelError> {
            Ok(())
        }
    }

    fn enrolled(dir: &TempDir) -> Layout {
        let layout = Layout::in_local(dir.path());
        std::fs::create_dir_all(&layout.server).unwrap();
        let key = ServerKey::from_seed([7; 32]);
        let id = Identity {
            server_ref: REF.into(),
            relay: "https://relay.example.test".into(),
            company: "Acme".into(),
            name: "office-pc".into(),
        };
        std::fs::write(layout.paths().seed(), key.seed_text() + "\n").unwrap();
        std::fs::write(layout.paths().identity(), id.to_json()).unwrap();
        layout
    }

    fn fast(mut m: Mode) -> Mode {
        m.settings.revoke_confirm = Duration::from_millis(30);
        m.key_wait = Duration::from_millis(10);
        m
    }

    #[test]
    fn a_pc_that_wave_cut_off_writes_the_marker_and_exits_78() {
        let dir = TempDir::new("daemon-pc-revoked");
        let layout = enrolled(&dir);
        let relay = Arc::new(Revoking { tries: 0.into() });
        let r2 = relay.clone();
        let code = serve(
            &fast(Mode::pc(layout.clone())),
            &move |_, _, _| r2.clone(),
            &AtomicBool::new(false),
        );
        assert_eq!(code, 78);
        // asked twice (the cut-off is believed on a second, new connection)
        assert_eq!(relay.tries.load(Ordering::SeqCst), 2);
        assert!(pc_service::is_revoked(&layout), "the marker is written");
        // the state on disk says so, for `doctor`
        let tunnel = std::fs::read_to_string(layout.tunnel()).unwrap();
        assert!(tunnel.contains(r#""state":"revoked""#), "{tunnel}");
    }

    #[test]
    fn with_the_marker_there_the_daemon_exits_0_and_connects_to_nothing() {
        let dir = TempDir::new("daemon-pc-marker");
        let layout = enrolled(&dir);
        pc_service::mark_revoked(&layout, 5).unwrap();
        let relay = Arc::new(Revoking { tries: 0.into() });
        let r2 = relay.clone();
        let code = serve(
            &fast(Mode::pc(layout.clone())),
            &move |_, _, _| r2.clone(),
            &AtomicBool::new(false),
        );
        assert_eq!(code, 0);
        assert_eq!(relay.tries.load(Ordering::SeqCst), 0, "no connection");
        assert!(!layout.tunnel().exists() && !layout.health().exists());
    }

    #[test]
    fn a_pc_without_a_key_only_keeps_a_local_state_and_does_not_connect() {
        let dir = TempDir::new("daemon-pc-nokey");
        let layout = Layout::in_local(dir.path());
        std::fs::create_dir_all(&layout.server).unwrap();
        let stop = AtomicBool::new(true);
        let code = serve(
            &fast(Mode::pc(layout.clone())),
            &|_, _, _| -> Arc<Revoking> { panic!("no key, no connection") },
            &stop,
        );
        assert_eq!(code, 1);
    }

    #[test]
    fn an_unusable_relay_address_stops_the_line_and_says_why_without_a_marker() {
        let dir = TempDir::new("daemon-pc-badrelay");
        let layout = enrolled(&dir);
        let id = Identity {
            server_ref: REF.into(),
            relay: "this is not an address".into(),
            company: "Acme".into(),
            name: "office-pc".into(),
        };
        std::fs::write(layout.paths().identity(), id.to_json()).unwrap();
        let code = serve(
            &fast(Mode::pc(layout.clone())),
            &|_, _, _| -> Arc<Revoking> { panic!("no usable address, no connection") },
            &AtomicBool::new(false),
        );
        assert_eq!(code, 78, "the wrapper stops");
        assert!(
            !pc_service::is_revoked(&layout),
            "but Wave did not cut this PC off: no marker"
        );
        let note =
            pc_service::TunnelNote::parse(&std::fs::read_to_string(layout.tunnel()).unwrap())
                .unwrap();
        assert!(note.is_stopped(), "{note:?}");
        assert!(note.detail.contains("not usable"), "{note:?}");
    }

    #[test]
    fn a_state_file_that_cannot_be_written_is_said_once_until_a_write_works() {
        let dir = TempDir::new("daemon-write-once");
        let file = dir.path().join("missing-folder").join("health.json");
        let said = |f: &Path| {
            WRITE_FAILED
                .lock()
                .unwrap()
                .iter()
                .filter(|x| x.as_path() == f)
                .count()
        };
        write_state_file(&file, "a");
        write_state_file(&file, "b");
        write_state_file(&file, "c");
        assert_eq!(said(&file), 1, "one entry, so one line in the log");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        write_state_file(&file, "d");
        assert_eq!(
            said(&file),
            0,
            "a write that works lets the next failure speak"
        );
    }

    #[test]
    fn the_modes_put_the_files_where_they_belong() {
        let dir = TempDir::new("daemon-modes");
        let layout = Layout::in_local(dir.path());
        let pc = Mode::pc(layout.clone());
        assert_eq!(pc.tunnel_file, layout.server.join("tunnel.json"));
        assert_eq!(pc.health_file, layout.server.join("health.json"));
        assert_eq!(pc.settings.agent_addr, None);
        assert_eq!(pc.settings.max_channels, 0);
        assert!(pc.services.is_none(), "a PC sends no services report");
        // Linux: the fixed files and the agent sshd, as before
        let server = Mode::server();
        assert_eq!(server.tunnel_file, Path::new(TUNNEL_FILE));
        assert_eq!(server.health_file, Path::new(HEALTH_FILE));
        assert!(server.settings.agent_addr.is_some());
        assert!(server.services.is_some());
        assert!(server.pc.is_none());
    }
}
