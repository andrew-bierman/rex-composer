//! Thin wrapper over the `rex` CLI.
//!
//! The Rex wire protocol for blocks is not something we build on; the CLI's
//! `rex api call` is the documented way to reach the control API from a
//! program (Rex docs: "Command-line interface", `rex api call`). One process
//! spawn per call is fine here: calls happen on submit and on a 2 s refresh.
//! The two reads a submit starts with run side by side (`Rex::probe`).
//!
//! Always pass an explicit `--session session:<uuid>`. The docs say
//! `-s "$REX_BLOCK"` selects a block's session, but prototyping showed that
//! fails with "is a block ID, not a session" on this server.

use crate::proc;
use crate::target::{Modes, ProcessReply};
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;

/// Far above a normal call (milliseconds), so only a hung server reaches it.
const CALL_LIMIT: Duration = Duration::from_secs(10);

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

/// A regular file the current user may execute. A `rex` that cannot run (a
/// stray data file, a download without its execute bit) must not win the
/// lookup: `execvp` would skip it for the next directory, and so do we.
fn is_runnable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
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
        if is_runnable(&candidate) {
            return candidate.to_string_lossy().into_owned();
        }
    }
    if let Some(paths) = path_env {
        for dir in std::env::split_paths(paths) {
            let candidate = dir.join(bin);
            if is_runnable(&candidate) {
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
        if is_runnable(&candidate) {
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
    /// `process` and `modes` together: what a send needs to know about its target.
    fn probe(&self) -> Result<(ProcessReply, Modes)> {
        Ok((self.process()?, self.modes()?))
    }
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

#[derive(Clone)]
pub struct RexCli {
    pub session: String,
    pub target: String,
    bin: OnceLock<String>,
}

impl RexCli {
    pub fn new(session: String, target: String) -> Self {
        Self { session, target, bin: OnceLock::new() }
    }

    fn bin(&self) -> &str {
        self.bin.get_or_init(|| resolve_rex_bin("rex"))
    }

    /// Run `rex`, with `input` on its stdin so that it never shows in argv. An
    /// error means `rex` failed; its output is `None` when it could not be read
    /// to the end, which only matters to a caller that needs the reply.
    fn run(&self, args: &[&str], input: Option<&str>) -> Result<Option<String>> {
        let mut cmd = Command::new(self.bin());
        cmd.args(args);
        let what = || format!("rex {}", args.first().unwrap_or(&""));
        let out = proc::run(cmd, input.map(str::as_bytes), CALL_LIMIT).with_context(what)?;
        if !out.status.success() {
            let said = String::from_utf8_lossy(&out.stderr);
            // A rex that dies without a word (killed, or a wrapper's bare `exit`)
            // still has a status worth showing.
            match said.trim() {
                "" => bail!("{}: {}", what(), out.status),
                said => bail!("{}: {said}", what()),
            }
        }
        Ok(out.stdout.map(|bytes| String::from_utf8_lossy(&bytes).into_owned()))
    }

    /// The JSON body goes on stdin (`-`), not argv: argv is world-readable via
    /// `ps` and /proc, and a single argument is capped at 128 KiB.
    fn call(&self, method: &str, mut args: Value) -> Result<Option<String>> {
        args["session_id"] = json!(self.session);
        let body = args.to_string();
        self.run(&["api", "call", "--session", &self.session, method, "-"], Some(&body))
    }

    /// `call`, for a method whose reply is read.
    fn api(&self, method: &str, args: Value) -> Result<Value> {
        let text = self.call(method, args)?.with_context(|| format!("{method}: rex left its output open"))?;
        if text.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&text).map_err(|e| anyhow!("bad JSON from {method}: {e}"))
    }

    /// Docs: "Block methods" (`block.method`).
    fn block_method(&self, method: &str) -> Result<Value> {
        let reply = unwrap_result(self.api("block.method", json!({ "block_id": self.target, "method": method }))?);
        // Both methods answer with an object. serde would also read a struct out
        // of an array, by position, and call an empty one "no modes set".
        if !reply.is_object() {
            bail!("unexpected reply from {method}: {}", brief(&reply));
        }
        Ok(reply)
    }
}

impl Rex for RexCli {
    fn process(&self) -> Result<ProcessReply> {
        Ok(serde_json::from_value(self.block_method("process")?)?)
    }

    fn modes(&self) -> Result<Modes> {
        Ok(serde_json::from_value(self.block_method("modes")?)?)
    }

    /// Both calls only read, and the user is waiting for the send, so they run at
    /// the same time. That also narrows the window in which the target can change
    /// between the two answers. The error of `process` wins, as it did in sequence.
    fn probe(&self) -> Result<(ProcessReply, Modes)> {
        let (process, modes) = std::thread::scope(|s| {
            let modes = s.spawn(|| self.modes());
            (self.process(), modes.join())
        });
        Ok((process?, modes.unwrap_or_else(|_| Err(anyhow!("reading the target's modes panicked")))?))
    }

    fn paste(&self, text: &str) -> Result<()> {
        // Docs: `block.event`, "Send an input event, such as a key press or a paste".
        // The exit status is the answer. The reply is not read: output we cannot
        // parse, or that never ends, must not turn a paste Rex accepted into a
        // "failed" one, which the user would send again.
        self.call(
            "block.event",
            json!({ "block_id": self.target, "event": { "type": "paste", "payload": { "text": text } } }),
        )
        .map(drop)
    }

    fn press_enter(&self) -> Result<()> {
        // Docs: `rex send-key`.
        self.run(&["send-key", "-s", &self.session, "-b", &self.target, "enter"], None).map(drop)
    }

    fn focus_origin(&self) -> Result<()> {
        // Docs: `session.focus_block`.
        self.call("session.focus_block", json!({ "block_id": self.target })).map(drop)
    }
}

/// `block.method` may wrap the method's own reply in `result`; accept both.
fn unwrap_result(v: Value) -> Value {
    match v {
        Value::Object(mut m) if m.len() == 1 && m.contains_key("result") => m.remove("result").unwrap(),
        other => other,
    }
}

/// A reply cut short enough for a status line.
fn brief(v: &Value) -> String {
    let text = v.to_string();
    match text.char_indices().nth(60) {
        Some((cut, _)) => format!("{}...", &text[..cut]),
        None => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stand-in `rex` that the lookup may pick: executable, like the real one.
    fn fake_rex(path: &Path) {
        std::fs::write(path, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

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
        let installed = local_bin.join("rex");
        fake_rex(&installed);

        let resolved =
            resolve_rex_bin_with("rex", None, Some(OsStr::new("/usr/bin:/bin")), Some(dir.path().as_os_str()));
        assert_eq!(resolved, installed.to_string_lossy());
    }

    #[test]
    fn prefers_rex_bin_dir_when_present() {
        let dir = tempfile::tempdir_in(std::env::var("TMPDIR").unwrap_or_else(|_| ".".into())).unwrap();
        let rex_bin_dir = dir.path().join("bundle");
        let local_bin = dir.path().join(".local/bin");
        std::fs::create_dir_all(&rex_bin_dir).unwrap();
        std::fs::create_dir_all(&local_bin).unwrap();
        let bundled = rex_bin_dir.join("rex");
        fake_rex(&bundled);
        fake_rex(&local_bin.join("rex"));

        let resolved = resolve_rex_bin_with(
            "rex",
            Some(rex_bin_dir.as_os_str()),
            Some(OsStr::new("/usr/bin:/bin")),
            Some(dir.path().as_os_str()),
        );
        assert_eq!(resolved, bundled.to_string_lossy());
    }

    #[cfg(unix)]
    #[test]
    fn skips_a_rex_that_is_not_executable_or_not_a_file() {
        let dir = tempfile::tempdir_in(std::env::var("TMPDIR").unwrap_or_else(|_| ".".into())).unwrap();
        let (stale, folder, good) = (dir.path().join("stale"), dir.path().join("folder"), dir.path().join("good"));
        std::fs::create_dir_all(folder.join("rex")).unwrap();
        std::fs::create_dir_all(&stale).unwrap();
        std::fs::create_dir_all(&good).unwrap();
        std::fs::write(stale.join("rex"), "data, mode 0644").unwrap();
        fake_rex(&good.join("rex"));

        let path = std::env::join_paths([&stale, &folder, &good]).unwrap();
        let resolved = resolve_rex_bin_with("rex", Some(stale.as_os_str()), Some(&path), None);
        assert_eq!(resolved, good.join("rex").to_string_lossy());
    }

    #[test]
    fn brief_cuts_long_replies_on_a_character_boundary() {
        assert_eq!(brief(&json!([])), "[]");
        let long = brief(&json!("\u{e9}".repeat(200)));
        assert!(long.ends_with("...") && long.chars().count() == 63, "{long}");
    }
}
