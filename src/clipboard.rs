//! System clipboard access. Copy goes out two ways at once: an OSC 52 escape
//! (reaches the user's machine through SSH and Rex if the client honours it)
//! and a local helper (`pbcopy`, `wl-copy`, `xclip`, `xsel`) when one is on PATH.

use crate::proc;
use base64::Engine;
use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

pub trait Clipboard {
    fn write(&self, text: &str);
    /// The system clipboard's text, or `None` when no helper can read it.
    fn read(&self) -> Option<String>;
}

/// Does nothing. The default, so tests never touch the real clipboard.
pub struct NullClipboard;

impl Clipboard for NullClipboard {
    fn write(&self, _: &str) {}
    fn read(&self) -> Option<String> {
        None
    }
}

pub struct SystemClipboard;

const WRITERS: &[&[&str]] = &[&["pbcopy"], &["wl-copy"], &["xclip", "-selection", "clipboard"], &["xsel", "-ib"]];
const READERS: &[&[&str]] =
    &[&["pbpaste"], &["wl-paste", "-n"], &["xclip", "-selection", "clipboard", "-o"], &["xsel", "-ob"]];

/// How long a copy may hold up the UI. A helper that needs longer keeps running.
const WRITE_WAIT: Duration = Duration::from_millis(500);
const READ_LIMIT: Duration = Duration::from_secs(2);

/// The OSC 52 sequence that sets the clipboard, with an ST terminator.
pub fn osc52(text: &str) -> String {
    format!("\x1b]52;c;{}\x1b\\", base64::engine::general_purpose::STANDARD.encode(text))
}

impl Clipboard for SystemClipboard {
    fn write(&self, text: &str) {
        let mut out = std::io::stdout();
        let _ = out.write_all(osc52(text).as_bytes());
        let _ = out.flush();
        let text = text.to_owned();
        let (done, finished) = mpsc::channel();
        std::thread::spawn(move || {
            copy_with_helper(WRITERS, &text);
            let _ = done.send(());
        });
        // Usually done in milliseconds. Waiting keeps a quick exit from cutting the copy short.
        let _ = finished.recv_timeout(WRITE_WAIT);
    }

    fn read(&self) -> Option<String> {
        read_with_helper(READERS, READ_LIMIT)
    }
}

/// The output of the first of `readers` that runs, succeeds and prints text.
fn read_with_helper(readers: &[&[&str]], limit: Duration) -> Option<String> {
    readers.iter().find_map(|argv| {
        let mut cmd = Command::new(argv[0]);
        cmd.args(&argv[1..]);
        // The tool waits on whichever program owns the selection, which may be hung.
        let out = proc::run(cmd, None, limit).ok().filter(|o| o.status.success())?;
        String::from_utf8(out.stdout?).ok()
    })
}

/// How long one writer helper may take before it is killed and the next is tried.
const HELPER_LIMIT: Duration = Duration::from_secs(5);

fn copy_with_helper(writers: &[&[&str]], text: &str) {
    copy_with_helper_within(writers, text, HELPER_LIMIT);
}

fn copy_with_helper_within(writers: &[&[&str]], text: &str, limit: Duration) {
    for argv in writers {
        let spawned = Command::new(argv[0])
            .args(&argv[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        // A missing helper fails to spawn; try the next one. Stop at the first that works.
        let Ok(mut child) = spawned else { continue };
        if let Some(mut stdin) = child.stdin.take() {
            // On its own thread: a helper that never reads would block the write
            // forever. Killing it below closes the pipe and ends the thread.
            let data = text.to_owned();
            std::thread::spawn(move || stdin.write_all(data.as_bytes()));
        }
        let start = std::time::Instant::now();
        let ok = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status.success(),
                Ok(None) if start.elapsed() < limit => std::thread::sleep(Duration::from_millis(3)),
                // Hung (a selection owner stuck on a dead display) or unwaitable.
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break false;
                }
            }
        };
        if ok {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fake clipboard tools in a scratch directory, so no test touches the real
    /// clipboard. Each takes the path of a file to copy into or print from.
    #[cfg(unix)]
    struct Tools(tempfile::TempDir);

    #[cfg(unix)]
    impl Tools {
        fn new() -> Self {
            Self(tempfile::tempdir_in(std::env::var("TMPDIR").unwrap_or_else(|_| ".".into())).unwrap())
        }

        fn path(&self, name: &str) -> String {
            self.0.path().join(name).to_str().unwrap().to_owned()
        }

        fn tool(&self, name: &str, body: &str) -> String {
            use std::os::unix::fs::PermissionsExt;
            let path = self.path(name);
            std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            path
        }
    }

    #[cfg(unix)]
    #[test]
    fn copy_skips_missing_and_failing_helpers_and_stops_at_the_first_that_works() {
        let tools = Tools::new();
        let (missing, clip, late) = (tools.path("absent"), tools.path("clip"), tools.path("late"));
        // Fails the way wl-copy does without a compositor: after taking its input.
        let failing = tools.tool("failing", "cat > /dev/null; exit 1");
        let rejecting = tools.tool("rejecting", "exit 1");
        let working = tools.tool("working", "cat > \"$1\"");
        let text = format!("-n --help \u{e9}\n{}", "long line\n".repeat(100_000));
        copy_with_helper(&[&[&missing], &[&failing], &[&rejecting], &[&working, &clip], &[&working, &late]], &text);
        assert_eq!(std::fs::read_to_string(&clip).unwrap(), text, "bytes on stdin, exact, nothing in argv");
        assert!(!std::path::Path::new(&late).exists(), "one helper is enough");
        // No helper at all is not an error: OSC 52 is still on its way.
        copy_with_helper(&[&[&missing], &[&rejecting]], "x");
    }

    #[cfg(unix)]
    #[test]
    fn a_hung_copy_helper_is_killed_and_the_next_one_still_gets_the_text() {
        let tools = Tools::new();
        let (clip, pidfile) = (tools.path("clip"), tools.path("pid"));
        // Never reads stdin and never exits, like a selection owner on a dead display.
        let hung = tools.tool("hung", "echo $$ > \"$1\"; exec sleep 30");
        let working = tools.tool("working", "cat > \"$1\"");
        let text = "x".repeat(4 << 20); // more than a pipe holds, so the write is stuck too
        let start = std::time::Instant::now();
        copy_with_helper_within(&[&[&hung, &pidfile], &[&working, &clip]], &text, Duration::from_millis(300));
        assert!(start.elapsed() < Duration::from_secs(10), "bounded by the limit, not by the helper");
        assert_eq!(std::fs::read_to_string(&clip).unwrap(), text);
        let pid = std::fs::read_to_string(&pidfile).unwrap().trim().to_string();
        let alive = std::process::Command::new("/bin/kill").args(["-0", &pid]).stderr(Stdio::null()).status();
        assert!(alive.is_ok_and(|s| !s.success()), "the hung helper was killed and reaped");
    }

    #[cfg(unix)]
    #[test]
    fn read_falls_through_helpers_that_are_missing_failing_hung_or_not_text() {
        let tools = Tools::new();
        let missing = tools.path("absent");
        let failing = tools.tool("failing", "echo stale; echo 'Nothing is copied' >&2; exit 1");
        let hung = tools.tool("hung", "exec sleep 30");
        let binary = tools.tool("binary", "printf '\\211PNG\\377'");
        let working = tools.tool("working", "printf 'caf\\303\\251\\nline two'");
        let limit = Duration::from_millis(300);
        let start = std::time::Instant::now();
        let got = read_with_helper(&[&[&missing], &[&failing], &[&hung], &[&binary], &[&working]], limit);
        assert_eq!(got.as_deref(), Some("caf\u{e9}\nline two"));
        assert!(start.elapsed() < Duration::from_secs(10), "a hung helper is cut off at the limit");
        assert_eq!(read_with_helper(&[&[&missing], &[&failing], &[&binary]], limit), None);
    }

    #[test]
    fn osc52_is_base64_with_st_terminator() {
        // "hi" -> aGk= per RFC 4648.
        assert_eq!(osc52("hi"), "\x1b]52;c;aGk=\x1b\\");
    }
}
