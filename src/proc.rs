//! Run a helper program with a deadline. Calls to `rex` and the clipboard tools
//! happen on the UI thread, so one that never answers would freeze the composer
//! with the terminal in raw mode and the draft unreachable.

use anyhow::{Context, Result, bail};
use std::io::{Read, Write};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

pub struct Output {
    pub status: ExitStatus,
    /// `None` when another process still held the pipe after the child exited, so
    /// the output may be incomplete. The status stands either way.
    pub stdout: Option<Vec<u8>>,
    pub stderr: Vec<u8>,
}

/// Initial and maximum intervals when polling whether the child has exited.
/// Starting tight lowers latency on fast `rex` calls; exponential backoff cuts
/// idle wakeups while waiting on slower or hung helpers.
const INITIAL_TICK: Duration = Duration::from_micros(500);
const MAX_TICK: Duration = Duration::from_millis(12);
/// First interval once the child has closed its output: it is about to exit.
const EXIT_TICK: Duration = Duration::from_micros(50);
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

/// A launcher that ignores SIGCHLD hands that on to this process, and the kernel
/// then throws every child's exit status away: `try_wait` fails with ECHILD for
/// a call that ran. A handler of any kind, here one that only sets a flag,
/// brings the statuses back.
#[cfg(unix)]
fn keep_exit_statuses() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let _ = signal_hook::flag::register(signal_hook::consts::SIGCHLD, flag);
    });
}

fn spawn_stdin_writer(child: &mut Child, input: Option<&[u8]>) {
    // Pipes are served from threads so that a full one cannot deadlock the child.
    // A write error means the child stopped reading; its exit status says why.
    if let (Some(mut stdin), Some(data)) = (child.stdin.take(), input) {
        let data = data.to_owned();
        std::thread::spawn(move || stdin.write_all(&data));
    }
}

/// Poll until the child exits. `pause` waits for up to the given time between
/// polls, and returns true when it was cut short by a sign that the exit is near.
fn wait_with_deadline(
    child: &mut Child,
    start: Instant,
    limit: Duration,
    mut pause: impl FnMut(Duration) -> bool,
) -> Result<ExitStatus> {
    let mut tick = INITIAL_TICK;
    loop {
        if let Some(status) = child.try_wait().context("waiting for child")? {
            return Ok(status);
        }
        let elapsed = start.elapsed();
        if elapsed >= limit {
            let _ = child.kill();
            let _ = child.wait();
            bail!("no answer within {limit:?}; it may still have taken effect");
        }
        let remaining = limit - elapsed;
        tick = if pause(tick.min(remaining)) { EXIT_TICK } else { (tick * 2).min(MAX_TICK) };
    }
}

/// Run `cmd` with `input` on stdin, discarding stdout/stderr, and kill+reap at `limit`.
pub fn run_quiet(mut cmd: Command, input: Option<&[u8]>, limit: Duration) -> Result<ExitStatus> {
    #[cfg(unix)]
    keep_exit_statuses();
    let start = Instant::now();
    let mut child = cmd
        .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("could not start")?;
    spawn_stdin_writer(&mut child, input);
    wait_with_deadline(&mut child, start, limit, |tick| {
        std::thread::sleep(tick);
        false
    })
}

/// Run `cmd` with `input` on stdin, killing and reaping it at `limit`.
pub fn run(mut cmd: Command, input: Option<&[u8]>, limit: Duration) -> Result<Output> {
    #[cfg(unix)]
    keep_exit_statuses();
    let start = Instant::now();
    let mut child = cmd
        .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("could not start")?;
    spawn_stdin_writer(&mut child, input);
    let stdout_end = drain(child.stdout.take().context("child stdout")?);
    let stderr = drain(child.stderr.take().context("child stderr")?);
    // The end of stdout nearly always comes with the exit, so wait on that rather
    // than sleep: a plain sleep notices the exit up to MAX_TICK late, on every
    // call. Only a hint: a child may close stdout and live on, or leave it open.
    let mut stdout = None;
    let status = wait_with_deadline(&mut child, start, limit, |tick| {
        if stdout.is_none() {
            match stdout_end.recv_timeout(tick) {
                Ok(bytes) => {
                    stdout = Some(bytes);
                    return true;
                }
                Err(RecvTimeoutError::Timeout) => return false,
                Err(RecvTimeoutError::Disconnected) => {}
            }
        }
        std::thread::sleep(tick);
        false
    })?;
    // A background grandchild can hold a pipe open after the child is gone, so
    // this wait is bounded too.
    let stdout = stdout.or_else(|| stdout_end.recv_timeout(DRAIN).ok());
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
        assert_eq!(out.stdout.unwrap(), data);
    }

    #[test]
    fn a_child_that_closes_its_output_and_lives_on_is_still_waited_for() {
        let out = run(sh("echo out; exec >&-; sleep 0.3; exit 3"), None, Duration::from_secs(20)).unwrap();
        assert_eq!(out.status.code(), Some(3), "the end of stdout is not the exit");
        assert_eq!(out.stdout.unwrap(), b"out\n");
        // And the deadline still holds after the output has ended.
        let start = Instant::now();
        let err = run(sh("exec >&-; exec sleep 30"), None, Duration::from_millis(200)).err().expect("times out");
        assert!(format!("{err:#}").contains("no answer within"), "{err:#}");
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    fn tmp() -> tempfile::TempDir {
        tempfile::tempdir_in(std::env::var("TMPDIR").unwrap_or_else(|_| ".".into())).unwrap()
    }

    fn alive(pid: &str) -> bool {
        Command::new("/bin/kill").args(["-0", pid]).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
    }

    /// Not a test of its own: `exit_status_survives_a_launcher_that_ignores_sigchld`
    /// re-runs this test binary, with SIGCHLD ignored, to run it.
    #[test]
    #[ignore = "helper process for exit_status_survives_a_launcher_that_ignores_sigchld"]
    fn sigchld_ignored_worker() {
        if std::env::var_os("PERSIST_SIGCHLD_WORKER").is_none() {
            return;
        }
        #[cfg(target_os = "linux")]
        {
            // Bit 16 is signal 17, SIGCHLD: prove the launcher really ignored it.
            let status = std::fs::read_to_string("/proc/self/status").unwrap();
            let ign = status.lines().find_map(|l| l.strip_prefix("SigIgn:")).unwrap().trim();
            assert_ne!(u64::from_str_radix(ign, 16).unwrap() & (1 << 16), 0, "SIGCHLD was not ignored: {ign}");
        }
        for i in 0..5 {
            let out = run(sh("cat; exit 3"), Some(format!("call {i}").as_bytes()), Duration::from_secs(20)).unwrap();
            assert_eq!(out.status.code(), Some(3), "the real exit status, not a lost one");
            assert_eq!(out.stdout.unwrap(), format!("call {i}").as_bytes());
        }
    }

    #[test]
    fn exit_status_survives_a_launcher_that_ignores_sigchld() {
        let exe = std::env::current_exe().unwrap();
        let out = Command::new("python3")
            .args([
                "-c",
                "import os, signal, sys; signal.signal(signal.SIGCHLD, signal.SIG_IGN); os.execv(sys.argv[1], sys.argv[1:])",
            ])
            .arg(&exe)
            .args(["--exact", "proc::tests::sigchld_ignored_worker", "--ignored", "--test-threads=1"])
            .env("PERSIST_SIGCHLD_WORKER", "1")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success() && text.contains("1 passed"), "{text}\n{}", String::from_utf8_lossy(&out.stderr));
    }

    #[test]
    fn timed_out_child_is_dead_and_reaped_even_with_input_it_never_reads() {
        let dir = tmp();
        let pidfile = dir.path().join("pid with 'quote' & space");
        let mut c = sh("echo $$ > \"$PIDFILE\"; exec sleep 30");
        c.env("PIDFILE", &pidfile);
        // More than a pipe holds, so the writer thread is stuck when the deadline hits.
        let data = vec![b'x'; 4 << 20];
        let start = Instant::now();
        let err = run(c, Some(&data), Duration::from_secs(2)).err().expect("times out");
        assert!(format!("{err:#}").contains("no answer within"), "{err:#}");
        assert!(start.elapsed() < Duration::from_secs(10));
        let pid = std::fs::read_to_string(&pidfile).unwrap().trim().to_string();
        assert!(!alive(&pid), "the child is gone, not a zombie and not still sleeping");
    }

    #[test]
    fn missing_program_and_signalled_child_are_reported_not_mistaken_for_success() {
        let dir = tmp();
        let err = run(Command::new(dir.path().join("no such program")), None, Duration::from_secs(5)).err().unwrap();
        assert!(format!("{err:#}").contains("could not start"), "{err:#}");
        let out = run(sh("echo partial; kill -9 $$"), None, Duration::from_secs(20)).unwrap();
        assert!(!out.status.success());
        assert_eq!(out.status.code(), None, "killed by a signal");
        assert_eq!(out.stdout.unwrap(), b"partial\n");
    }

    #[test]
    fn child_that_closes_stdin_early_does_not_kill_or_hang_the_caller() {
        // The write fails with EPIPE; it must not arrive as SIGPIPE.
        let data = vec![b'x'; 8 << 20];
        let out = run(sh("exec 0<&-; sleep 0.2; echo fine"), Some(&data), Duration::from_secs(20)).unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout.unwrap(), b"fine\n");
    }

    #[test]
    fn background_grandchild_holding_the_pipe_cannot_stall_the_caller() {
        let start = Instant::now();
        let out = run(sh("sleep 5 >&1 & echo started; exit 3"), None, Duration::from_secs(20)).unwrap();
        assert!(start.elapsed() < Duration::from_secs(8), "bounded by DRAIN, not by the grandchild");
        assert_eq!(out.stdout, None, "the output never ended");
        assert_eq!(out.status.code(), Some(3), "but how the child ended is known");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn repeated_calls_leave_no_descriptors_or_zombies_behind() {
        let fds = || std::fs::read_dir("/proc/self/fd").unwrap().count();
        let zombies = || {
            let me = std::process::id().to_string();
            std::fs::read_dir("/proc")
                .unwrap()
                .flatten()
                .filter_map(|e| std::fs::read_to_string(e.path().join("stat")).ok())
                .filter(|stat| {
                    // "pid (comm) state ppid ..."; comm may hold spaces and parentheses.
                    let rest: Vec<_> = stat.rsplit(") ").next().unwrap_or("").split(' ').collect();
                    rest.first() == Some(&"Z") && rest.get(1) == Some(&me.as_str())
                })
                .count()
        };
        // Other tests in this binary spawn children too, so compare against a
        // margin rather than an exact count.
        let before = fds();
        for i in 0..60 {
            let out =
                run(sh("cat; echo err >&2"), Some(format!("call {i}").as_bytes()), Duration::from_secs(20)).unwrap();
            assert_eq!(out.stdout.unwrap(), format!("call {i}").as_bytes());
            assert_eq!(out.stderr, b"err\n");
        }
        std::thread::sleep(Duration::from_millis(100));
        assert!(fds() < before + 30, "descriptors leaked: {before} -> {}", fds());
        assert!(zombies() < 10, "unreaped children: {}", zombies());
    }

    #[test]
    fn child_that_ignores_stdin_still_reports_its_own_error() {
        let data = vec![b'x'; 1 << 20];
        let out = run(sh("echo nope >&2; exit 3"), Some(&data), Duration::from_secs(20)).unwrap();
        assert_eq!(out.status.code(), Some(3));
        assert_eq!(out.stderr, b"nope\n");
    }

    #[test]
    fn run_quiet_passes_stdin_and_kills_hung_children_at_deadline() {
        let dir = tmp();
        let out_file = dir.path().join("quiet.txt");
        let mut ok_cmd = sh("cat > \"$OUT\"");
        ok_cmd.env("OUT", &out_file);
        let status = run_quiet(ok_cmd, Some(b"hello quiet"), Duration::from_secs(5)).unwrap();
        assert!(status.success());
        assert_eq!(std::fs::read_to_string(&out_file).unwrap(), "hello quiet");

        let err = run_quiet(sh("exec sleep 30"), None, Duration::from_millis(80)).unwrap_err();
        assert!(format!("{err:#}").contains("no answer within"), "{err:#}");
    }
}
