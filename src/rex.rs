//! Thin wrapper over the `rex` CLI.
//!
//! The Rex wire protocol for blocks is not something we build on; the CLI's
//! `rex api call` is the documented way to reach the control API from a
//! program (Rex docs: "Command-line interface", `rex api call`). One process
//! spawn per call is fine here: calls happen on submit and on a 2 s refresh.
//!
//! Always pass an explicit `--session session:<uuid>`. The docs say
//! `-s "$REX_BLOCK"` selects a block's session, but prototyping showed that
//! fails with "is a block ID, not a session" on this server.

use crate::target::{Modes, ProcessReply};
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Resolve a bare executable name (e.g. `rex`) under minimal launchd/systemd
/// `PATH=/usr/bin:/bin`. Checks `REX_BIN_DIR`, then `PATH`, then standard user
/// and Homebrew/system install directories.
pub fn resolve_rex_bin(bin: &str) -> String {
    resolve_rex_bin_with(
        bin,
        std::env::var_os("REX_BIN_DIR").as_deref(),
        std::env::var_os("PATH").as_deref(),
        std::env::var_os("HOME").as_deref(),
    )
}

fn resolve_rex_bin_with(
    bin: &str,
    rex_bin_dir: Option<&OsStr>,
    path_env: Option<&OsStr>,
    home: Option<&OsStr>,
) -> String {
    if bin.is_empty() || bin.contains('/') || bin.contains(std::path::MAIN_SEPARATOR) {
        return bin.to_owned();
    }
    if let Some(dir) = rex_bin_dir.filter(|d| !d.is_empty()) {
        let candidate = Path::new(dir).join(bin);
        if candidate.is_file() {
            return candidate.to_string_lossy().into_owned();
        }
    }
    if let Some(paths) = path_env {
        for dir in std::env::split_paths(paths) {
            let candidate = dir.join(bin);
            if candidate.is_file() {
                return candidate.to_string_lossy().into_owned();
            }
        }
    }
    let mut fallbacks: Vec<PathBuf> = Vec::new();
    if let Some(h) = home.filter(|h| !h.is_empty()) {
        let h = Path::new(h);
        fallbacks.push(h.join(".local/bin").join(bin));
        #[cfg(target_os = "macos")]
        fallbacks.push(
            h.join("Library/Application Support/com.superlogical.rex/RexServer/Versions/Current/Rex Server.app/Contents/MacOS")
                .join(bin),
        );
    }
    fallbacks.push(Path::new("/opt/homebrew/bin").join(bin));
    fallbacks.push(Path::new("/usr/local/bin").join(bin));
    for candidate in fallbacks {
        if candidate.is_file() {
            return candidate.to_string_lossy().into_owned();
        }
    }
    bin.to_owned()
}

/// What the app needs from Rex. A trait so tests can run without a server.
pub trait Rex {
    /// Terminal block method `process`.
    fn process(&self) -> Result<ProcessReply>;
    /// Terminal block method `modes`.
    fn modes(&self) -> Result<Modes>;
    /// `block.event` with a `paste` event. OBSERVED on Rex 0.1.0-preview.22,
    /// not documented (the docs only give the payload `{"text"}`): the server
    /// picks bracketed or raw encoding from the target's own mode. Only the
    /// bracketed case was verified end to end.
    fn paste(&self, text: &str) -> Result<()>;
    /// `rex send-key enter` on the target.
    fn press_enter(&self) -> Result<()>;
    /// `session.focus_block` on the origin pane.
    fn focus_origin(&self) -> Result<()>;
}

pub struct RexCli {
    pub session: String,
    pub target: String,
}

impl RexCli {
    fn run(&self, args: &[&str]) -> Result<String> {
        let bin = resolve_rex_bin("rex");
        let out = Command::new(&bin).args(args).output().context("spawning `rex`")?;
        if !out.status.success() {
            bail!("rex {}: {}", args.first().unwrap_or(&""), String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// Like `run`, with `input` on the child's stdin so it never shows in argv.
    fn run_stdin(&self, args: &[&str], input: &str) -> Result<String> {
        use std::io::Write;
        use std::process::Stdio;
        let bin = resolve_rex_bin("rex");
        let mut child = Command::new(&bin)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("spawning `rex`")?;
        // Write from a thread so a full pipe cannot deadlock against output.
        let mut stdin = child.stdin.take().context("rex stdin")?;
        let data = input.to_owned();
        let writer = std::thread::spawn(move || stdin.write_all(data.as_bytes()));
        let out = child.wait_with_output().context("waiting for `rex`")?;
        let _ = writer.join();
        if !out.status.success() {
            bail!("rex {}: {}", args.first().unwrap_or(&""), String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// The JSON body goes on stdin (`-`), not argv: argv is world-readable via
    /// `ps` and /proc, and a single argument is capped at 128 KiB.
    fn api(&self, method: &str, mut args: Value) -> Result<Value> {
        args["session_id"] = json!(self.session);
        let body = args.to_string();
        let text = self.run_stdin(&["api", "call", "--session", &self.session, method, "-"], &body)?;
        if text.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&text).map_err(|e| anyhow!("bad JSON from {method}: {e}"))
    }

    /// Docs: "Block methods" (`block.method`).
    fn block_method(&self, method: &str) -> Result<Value> {
        self.api("block.method", json!({ "block_id": self.target, "method": method }))
    }
}

impl Rex for RexCli {
    fn process(&self) -> Result<ProcessReply> {
        Ok(serde_json::from_value(unwrap_result(self.block_method("process")?))?)
    }

    fn modes(&self) -> Result<Modes> {
        Ok(serde_json::from_value(unwrap_result(self.block_method("modes")?))?)
    }

    fn paste(&self, text: &str) -> Result<()> {
        // Docs: `block.event`, "Send an input event, such as a key press or a paste".
        self.api(
            "block.event",
            json!({ "block_id": self.target, "event": { "type": "paste", "payload": { "text": text } } }),
        )
        .map(drop)
    }

    fn press_enter(&self) -> Result<()> {
        // Docs: `rex send-key`.
        self.run(&["send-key", "-s", &self.session, "-b", &self.target, "enter"]).map(drop)
    }

    fn focus_origin(&self) -> Result<()> {
        // Docs: `session.focus_block`.
        self.api("session.focus_block", json!({ "block_id": self.target })).map(drop)
    }
}

/// `block.method` may wrap the method's own reply in `result`; accept both.
fn unwrap_result(v: Value) -> Value {
    match v {
        Value::Object(mut m) if m.len() == 1 && m.contains_key("result") => m.remove("result").unwrap(),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unwraps_result_envelope_only_when_alone() {
        assert_eq!(unwrap_result(json!({"result": {"a": 1}})), json!({"a": 1}));
        assert_eq!(unwrap_result(json!({"a": 1})), json!({"a": 1}));
    }

    #[test]
    fn resolves_bare_rex_under_minimal_path() {
        let dir = tempfile::tempdir_in(std::env::var("TMPDIR").unwrap_or_else(|_| ".".into())).unwrap();
        let local_bin = dir.path().join(".local/bin");
        std::fs::create_dir_all(&local_bin).unwrap();
        let fake_rex = local_bin.join("rex");
        std::fs::write(&fake_rex, "#!/bin/sh\n").unwrap();

        let resolved =
            resolve_rex_bin_with("rex", None, Some(OsStr::new("/usr/bin:/bin")), Some(dir.path().as_os_str()));
        assert_eq!(resolved, fake_rex.to_string_lossy());
    }

    #[test]
    fn prefers_rex_bin_dir_when_present() {
        let dir = tempfile::tempdir_in(std::env::var("TMPDIR").unwrap_or_else(|_| ".".into())).unwrap();
        let rex_bin_dir = dir.path().join("bundle");
        let local_bin = dir.path().join(".local/bin");
        std::fs::create_dir_all(&rex_bin_dir).unwrap();
        std::fs::create_dir_all(&local_bin).unwrap();
        let bundled = rex_bin_dir.join("rex");
        std::fs::write(&bundled, "#!/bin/sh\n").unwrap();
        std::fs::write(local_bin.join("rex"), "#!/bin/sh\n").unwrap();

        let resolved = resolve_rex_bin_with(
            "rex",
            Some(rex_bin_dir.as_os_str()),
            Some(OsStr::new("/usr/bin:/bin")),
            Some(dir.path().as_os_str()),
        );
        assert_eq!(resolved, bundled.to_string_lossy());
    }
}
