//! Runs `tests/tui_pty_e2e.py` against the sidecar Cargo has just built: the
//! real binary on a real pseudo-terminal, with a fake `rex` on PATH. The script
//! holds the cases; this only makes `cargo test` run them.
//!
//! Linux only: the script's terminal handling was verified there and nowhere else.
#![cfg(target_os = "linux")]

use std::process::Command;

#[test]
fn the_tui_and_cli_behave_on_a_real_terminal() {
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/tui_pty_e2e.py");
    if Command::new("python3").arg("--version").output().is_err() {
        eprintln!("skipped: python3 is not on PATH");
        return;
    }
    let out = Command::new("python3")
        .args(["-I", script])
        .env("REX_COMPOSER_BIN", env!("CARGO_BIN_EXE_rex-composer"))
        // Never a real pane: the script gives the sidecar its own block when a case needs one.
        .env_remove("REX_BLOCK")
        .env_remove("REX_SESSION")
        .output()
        .expect("running python3");
    assert!(out.status.success(), "{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
}
