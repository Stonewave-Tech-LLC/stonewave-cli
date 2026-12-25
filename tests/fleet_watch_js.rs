//! The wake script has its tests in JavaScript (`tests/js`): run them with the rest, where Node is installed.

use std::io::Write;
use std::process::Command;

/// The major version of the node on this machine; the script needs 18.
fn node_major() -> Option<u32> {
    let out = Command::new("node").arg("--version").output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    text.trim()
        .strip_prefix('v')?
        .split('.')
        .next()?
        .parse()
        .ok()
}

#[test]
fn the_wake_script_passes_its_javascript_tests() {
    // Node is what the wake service needs anyway; a machine without it cannot run these and says so
    if node_major().is_none_or(|major| major < 18) {
        // written directly: what a passing test prints with eprintln! is not shown
        let _ = writeln!(
            std::io::stderr(),
            "skipped: the JavaScript tests need node 18 or newer"
        );
        return;
    }
    let mut node = Command::new("node");
    // a key or a key file of whoever runs the tests must not get in
    for (name, _) in std::env::vars_os() {
        let upper = name.to_string_lossy().to_ascii_uppercase();
        if upper.starts_with("WAVE_") || upper.starts_with("FLEET_") {
            node.env_remove(&name);
        }
    }
    let out = node
        .args([
            "--test",
            "tests/js/fleet-watch.test.mjs",
            "tests/js/fleet-watch-more.test.mjs",
            "tests/js/fleet-watch-address.test.mjs",
        ])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
