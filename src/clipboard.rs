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
            copy_with_helper(&text);
            let _ = done.send(());
        });
        // Usually done in milliseconds. Waiting keeps a quick exit from cutting the copy short.
        let _ = finished.recv_timeout(WRITE_WAIT);
    }

    fn read(&self) -> Option<String> {
        READERS.iter().find_map(|argv| {
            let mut cmd = Command::new(argv[0]);
            cmd.args(&argv[1..]);
            // The tool waits on whichever program owns the selection, which may be hung.
            let out = proc::run(cmd, None, READ_LIMIT).ok().filter(|o| o.status.success())?;
            String::from_utf8(out.stdout).ok()
        })
    }
}

fn copy_with_helper(text: &str) {
    for argv in WRITERS {
        let spawned = Command::new(argv[0])
            .args(&argv[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        // A missing helper fails to spawn; try the next one. Stop at the first that works.
        let Ok(mut child) = spawned else { continue };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(text.as_bytes());
        }
        if child.wait().is_ok_and(|s| s.success()) {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn osc52_is_base64_with_st_terminator() {
        // "hi" -> aGk= per RFC 4648.
        assert_eq!(osc52("hi"), "\x1b]52;c;aGk=\x1b\\");
    }
}
