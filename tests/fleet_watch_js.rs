//! The wake script has its tests in JavaScript (`tests/js`): run them with the rest, where Node is installed.

use std::process::Command;

#[test]
fn the_wake_script_passes_its_javascript_tests() {
    // Node is what the wake service needs anyway; a machine without it cannot run these and says so
    if !Command::new("node")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        eprintln!("skipped: no node on this machine");
        return;
    }
    let out = Command::new("node")
        .args([
            "--test",
            "tests/js/fleet-watch.test.mjs",
            "tests/js/fleet-watch-more.test.mjs",
        ])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .env_remove("WAVE_AGENT_KEY")
        .env_remove("WAVE_MCP_URL")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
