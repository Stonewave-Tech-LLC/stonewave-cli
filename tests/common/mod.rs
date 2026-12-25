//! The one way a test starts the real `stonewave` program.
//!
//! A test must never reach a live Stonewave host: a command that signs in or enrols (for example `connect`, now that it runs on a Windows
//! PC) would talk to the real account. So every program started here has each address it can use pointed at `http://127.0.0.1:9`
//! (nothing listens there; "discard" port, refused at once):
//!
//! | what | how it is redirected |
//! |---|---|
//! | account (`connect`, `login`, `agent connect`) | `STONEWAVE_ACCOUNT_URL` |
//! | relay (`connect`) | `STONEWAVE_RELAY_URL` |
//! | Wave (`agent`, `fleet`, the menu) | `STONEWAVE_WAVE_URL` |
//! | updates (`stonewave update`, the only other host in the program) | `STONEWAVE_UPDATE_TEST_DIR` = a folder that does not exist |
//!
//! A test that talks to a made-up server of its own on this machine passes its address through [`loopback`], which refuses anything else
//! (`stonewave_with`). `tests/no_live_hosts.rs` fails when a test file starts the program any other way.
//!
//! `doctor` also looks at the computer it runs on (agent programs on the PATH, connected agents, the keychain). A test that runs it gives
//! it a computer of its own with [`alone`], so that no program or sign-in of whoever runs the tests is touched.
#![allow(dead_code)]

use std::process::Command;

/// Where every address points when a test does not bring a server of its own.
pub const UNREACHABLE: &str = "http://127.0.0.1:9";

/// A folder that does not exist: `stonewave update` reads its "public folder" from there instead of the web, and finds nothing.
fn no_update_dir() -> std::path::PathBuf {
    std::env::temp_dir().join("stonewave-tests-no-such-update-folder")
}

/// The real program, with no way to reach a live host.
pub fn stonewave() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_stonewave"));
    offline(&mut c);
    c
}

/// Points every address of the program at nothing. For a command that is not started by [`stonewave`] (a copy of the program).
pub fn offline(c: &mut Command) -> &mut Command {
    c.env("STONEWAVE_ACCOUNT_URL", UNREACHABLE)
        .env("STONEWAVE_RELAY_URL", UNREACHABLE)
        .env("STONEWAVE_WAVE_URL", UNREACHABLE)
        .env("STONEWAVE_UPDATE_TEST_DIR", no_update_dir())
}

/// `url` when it points at this machine (`127.0.0.1`, `localhost` or `[::1]`, with or without scheme and port); panics otherwise.
pub fn loopback(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
    let name = if let Some(v6) = host.strip_prefix('[') {
        v6.split(']').next().unwrap_or("")
    } else {
        host.split(':').next().unwrap_or("")
    };
    assert!(
        matches!(name, "127.0.0.1" | "localhost" | "::1"),
        "a test may only talk to this machine, not to {url:?}; use tests/common (stonewave_with)"
    );
    url.to_owned()
}

/// The real program talking to a made-up server on this machine for the account and Wave.
pub fn stonewave_with(account: &str, wave: &str) -> Command {
    let mut c = stonewave();
    c.env("STONEWAVE_ACCOUNT_URL", loopback(account))
        .env("STONEWAVE_WAVE_URL", loopback(wave));
    c
}

/// Says nothing about Wave's address (an empty variable counts as not said), for a test whose made-up computer has a connection
/// record: that record then says where Wave is, and there is no built-in address a command could fall back to.
pub fn wave_not_said(c: &mut Command) -> &mut Command {
    c.env("STONEWAVE_WAVE_URL", "")
}

/// The folders of a made-up computer, removed again when dropped.
pub struct Alone(std::path::PathBuf);

impl Drop for Alone {
    fn drop(&mut self) {
        // only the folder `alone` made
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Runs `c` as on a computer of its own: empty home and application folders, no keychain, and only the system's own folders on the PATH.
/// Keep the returned value until the command has run.
pub fn alone(c: &mut Command) -> Alone {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let root =
        std::env::temp_dir().join(format!("stonewave-tests-alone-{}-{n}", std::process::id()));
    for (name, dir) in [
        ("HOME", "home"),
        ("USERPROFILE", "home"),
        ("LOCALAPPDATA", "local"),
        ("APPDATA", "roaming"),
        ("XDG_CONFIG_HOME", "config"),
        ("XDG_STATE_HOME", "state"),
    ] {
        std::fs::create_dir_all(root.join(dir)).expect("a folder for the test");
        c.env(name, root.join(dir));
    }
    let path = if cfg!(windows) {
        let windows = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
        format!("{windows}\\System32")
    } else {
        "/usr/sbin:/usr/bin:/sbin:/bin".to_owned()
    };
    c.env("PATH", path)
        .env("STONEWAVE_KEYCHAIN", "off")
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("CODEX_HOME");
    Alone(root)
}

/// The path of the program, for a test that copies it (the update tests run copies of it). A copy is started with its own environment, so
/// such a test must name every address itself; `tests/update.rs` points the update at a local folder.
pub fn binary_path() -> &'static str {
    env!("CARGO_BIN_EXE_stonewave")
}
