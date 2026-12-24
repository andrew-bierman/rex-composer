//! Run a helper program with a deadline. Calls to `rex` and the clipboard tools
//! happen on the UI thread, so one that never answers would freeze the composer
//! with the terminal in raw mode and the draft unreachable.

use anyhow::{Context, Result, bail};
use std::io::{Read, Write};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

pub struct Output {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// How often to check whether the child has exited.
const TICK: Duration = Duration::from_millis(3);
/// How long after exit to wait for output still in the pipes.
const DRAIN: Duration = Duration::from_millis(500);

fn drain(mut pipe: impl Read + Send + 'static) -> Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = pipe.read_to_end(&mut buf);
        let _ = tx.send(buf);
    });
    rx
}

/// Run `cmd` with `input` on stdin, killing and reaping it at `limit`.
pub fn run(mut cmd: Command, input: Option<&[u8]>, limit: Duration) -> Result<Output> {
    let start = Instant::now();
    let mut child = cmd
        .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("could not start")?;
    // Pipes are served from threads so that a full one cannot deadlock the child.
    // A write error means the child stopped reading; its exit status says why.
    if let (Some(mut stdin), Some(data)) = (child.stdin.take(), input) {
        let data = data.to_owned();
        std::thread::spawn(move || stdin.write_all(&data));
    }
    let stdout = drain(child.stdout.take().context("child stdout")?);
    let stderr = drain(child.stderr.take().context("child stderr")?);
    let status = loop {
        if let Some(status) = child.try_wait().context("waiting for child")? {
            break status;
        }
        if start.elapsed() >= limit {
            let _ = child.kill();
            let _ = child.wait();
            bail!("no answer within {limit:?}; it may still have taken effect");
        }
        std::thread::sleep(TICK);
    };
    // A background grandchild can hold a pipe open after the child is gone, so
    // this wait is bounded too.
    let stdout = stdout.recv_timeout(DRAIN).context("child left its output open")?;
    let stderr = stderr.recv_timeout(DRAIN).unwrap_or_default();
    Ok(Output { status, stdout, stderr })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn sh(script: &str) -> Command {
        let mut c = Command::new("/bin/sh");
        c.args(["-c", script]);
        c
    }

    #[test]
    fn hung_child_is_killed_at_the_deadline() {
        let start = Instant::now();
        let err = run(sh("exec sleep 30"), None, Duration::from_millis(100)).err().expect("times out");
        assert!(format!("{err:#}").contains("no answer within"), "{err:#}");
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn large_input_and_output_do_not_deadlock() {
        let data = vec![b'x'; 1 << 20];
        let out = run(sh("cat"), Some(&data), Duration::from_secs(20)).unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, data);
    }

    #[test]
    fn child_that_ignores_stdin_still_reports_its_own_error() {
        let data = vec![b'x'; 1 << 20];
        let out = run(sh("echo nope >&2; exit 3"), Some(&data), Duration::from_secs(20)).unwrap();
        assert_eq!(out.status.code(), Some(3));
        assert_eq!(out.stderr, b"nope\n");
    }
}
