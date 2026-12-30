//! Delivery end to end with real processes: the built sidecar, a real external
//! editor script, and a fake `rex` executable that records the argv and stdin of
//! every call and answers from files. No Rex server is involved; see
//! `tests/delivery_real_rex.py` for the same path against a private server.
//!
//! The sidecar runs in external-editor mode, which needs no terminal: the
//! "editor" writes the draft, and a confirmation is answered on stdin.
#![cfg(unix)]

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const SESSION: &str = "session:00000000-0000-7000-8000-00000000000a";
const TARGET: &str = "block:00000000-0000-7000-8000-00000000000b";

/// Records each call as `call-N.{argv,stdin,kind}`, runs an optional hook
/// (`<kind>.sh`, sourced, so it can print and `exit`), then gives the default reply.
const FAKE_REX: &str = r#"#!/bin/sh
dir=$FAKE_REX_DIR
# Calls can overlap. `mkdir` fails when the number is taken, so each gets its own.
n=1
while ! mkdir "$dir/taken-$n" 2>/dev/null; do n=$((n + 1)); done
call=$dir/call-$n
for a in "$@"; do printf '%s\n' "$a"; done > "$call.argv"
kind=$1
if [ "$1" = api ]; then
  cat > "$call.stdin"
  case "$5" in
    block.method) if grep -q '"method":"process"' "$call.stdin"; then kind=process; else kind=modes; fi ;;
    block.event) kind=paste ;;
    session.focus_block) kind=focus ;;
  esac
fi
echo "$kind" > "$call.kind"
if [ -f "$dir/$kind.sh" ]; then . "$dir/$kind.sh"; fi
case "$kind" in
  process|modes) cat "$dir/$kind.json" ;;
  paste|focus) echo '{}' ;;
esac
"#;

const BASH_PROMPT: &str = r#"{"child":{"name":"bash","argv0":"/usr/bin/bash","cwd":"/work"},"foreground":{"name":"bash","argv0":"/usr/bin/bash","cwd":"/work"},"home":"/home/u"}"#;
const BRACKETED_ON: &str = r#"{"screen":"primary","modes":[{"name":"bracketed_paste","number":2004,"set":true}]}"#;
const BRACKETED_OFF: &str = r#"{"screen":"primary","modes":[{"name":"bracketed_paste","number":2004,"set":false}]}"#;

struct Call {
    kind: String,
    argv: Vec<String>,
    stdin: Vec<u8>,
}

struct Outcome {
    code: Option<i32>,
    stderr: String,
    elapsed: Duration,
}

struct Fixture {
    dir: tempfile::TempDir,
}

fn executable(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

impl Fixture {
    fn new() -> Self {
        let base = std::env::var_os("TMPDIR").map(PathBuf::from).unwrap_or_else(|| env!("CARGO_TARGET_TMPDIR").into());
        fs::create_dir_all(&base).unwrap();
        let dir = tempfile::Builder::new().prefix("dlv-").tempdir_in(base).unwrap();
        let fx = Self { dir };
        for sub in ["bin", "rex", "home"] {
            fs::create_dir(fx.path(sub)).unwrap();
        }
        executable(&fx.path("bin/rex"), FAKE_REX);
        // The editor copies the prepared draft over the file it is asked to edit.
        executable(&fx.path("bin/ed"), "#!/bin/sh\ncat \"$DRAFT_SOURCE\" > \"$1\"\n");
        fx.reply("process", BASH_PROMPT);
        fx.reply("modes", BRACKETED_ON);
        fx
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.dir.path().join(rel)
    }

    fn reply(&self, kind: &str, json: &str) {
        fs::write(self.path(&format!("rex/{kind}.json")), json).unwrap();
    }

    /// Shell run by the fake `rex` for calls of `kind`, before its default reply.
    fn hook(&self, kind: &str, script: &str) {
        fs::write(self.path(&format!("rex/{kind}.sh")), script).unwrap();
    }

    fn command(&self, draft: &[u8], args: &[&str]) -> Command {
        fs::write(self.path("draft-source"), draft).unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_rex-composer"));
        // Nothing of the caller's Rex (REX_BLOCK, REX_SESSION, REX_SERVER, a real
        // REX_BIN_DIR) may leak in: this test must never reach a real server.
        cmd.env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", self.path("home"))
            .env("REX_BIN_DIR", self.path("bin"))
            .env("FAKE_REX_DIR", self.path("rex"))
            .env("DRAFT_SOURCE", self.path("draft-source"))
            .args(["--target", TARGET, "--session", SESSION, "--enter-delay-ms", "0", "--no-shell-history"])
            .arg("--editor")
            .arg(self.path("bin/ed"))
            .arg("--history-file")
            .arg(self.path("home/history.jsonl"))
            .arg("--ledger-dir")
            .arg(self.path("home/ledger"))
            .args(args);
        cmd
    }

    fn run(&self, draft: &[u8], args: &[&str]) -> Outcome {
        self.run_with(self.command(draft, args), "")
    }

    fn run_with(&self, mut cmd: Command, stdin: &str) -> Outcome {
        let start = Instant::now();
        let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        Outcome {
            code: out.status.code(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            elapsed: start.elapsed(),
        }
    }

    /// Every call in order. `process` and `modes` overlap before a send and may
    /// arrive either way round, so each such pair is listed with `process` first.
    fn calls(&self) -> Vec<Call> {
        let mut calls: Vec<Call> = (1..)
            .take_while(|n| self.path(&format!("rex/taken-{n}")).exists())
            .map(|n| {
                let read = |ext: &str| fs::read(self.path(&format!("rex/call-{n}.{ext}"))).unwrap_or_default();
                Call {
                    kind: String::from_utf8(read("kind")).unwrap().trim().to_owned(),
                    argv: String::from_utf8(read("argv")).unwrap().lines().map(str::to_owned).collect(),
                    stdin: read("stdin"),
                }
            })
            .collect();
        // From the end: the start-up probe is a lone `process` before the pairs.
        let mut end = calls.len();
        while end >= 2 {
            match (calls[end - 2].kind.as_str(), calls[end - 1].kind.as_str()) {
                ("modes", "process") => calls.swap(end - 2, end - 1),
                ("process", "modes") => {}
                _ => {
                    end -= 1;
                    continue;
                }
            }
            end -= 2;
        }
        calls
    }

    fn kinds(&self) -> Vec<String> {
        self.calls().into_iter().map(|c| c.kind).collect()
    }

    /// The text of every paste the fake `rex` was asked to deliver.
    fn pasted(&self) -> Vec<String> {
        self.calls()
            .iter()
            .filter(|c| c.kind == "paste")
            .map(|c| {
                let body: serde_json::Value = serde_json::from_slice(&c.stdin).unwrap();
                body["event"]["payload"]["text"].as_str().unwrap().to_owned()
            })
            .collect()
    }

    /// Contents of the drafts kept on disk.
    fn drafts(&self) -> Vec<Vec<u8>> {
        let Ok(dir) = fs::read_dir(self.path("home/.cache/rex-composer/drafts")) else { return vec![] };
        dir.map(|f| fs::read(f.unwrap().path()).unwrap()).collect()
    }
}

#[test]
fn hostile_text_travels_on_stdin_and_never_in_argv() {
    let fx = Fixture::new();
    // Looks like flags, shell syntax and JSON; none of it may be interpreted.
    let text = "--help -s x\n-b '$(touch pwned)' `id` \"quoted\" \\ \u{e9}\u{1f600}\ttab\n{\"session_id\":\"x\"}";
    let out = fx.run(format!("{text}\n").as_bytes(), &[]);
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    // The first `process` is the start-up probe in main.
    assert_eq!(fx.kinds(), ["process", "process", "modes", "paste", "send-key", "focus"]);
    assert_eq!(fx.pasted(), [text]);

    let calls = fx.calls();
    for c in &calls {
        for arg in &c.argv {
            assert!(!arg.contains("help") && !arg.contains("pwned") && !arg.contains("quoted"), "{:?}", c.argv);
        }
    }
    let paste = &calls[3];
    assert_eq!(paste.argv, ["api", "call", "--session", SESSION, "block.event", "-"]);
    let body: serde_json::Value = serde_json::from_slice(&paste.stdin).unwrap();
    assert_eq!(body["session_id"], SESSION);
    assert_eq!(body["block_id"], TARGET);
    assert_eq!(body["event"]["type"], "paste");
    assert_eq!(calls[4].argv, ["send-key", "-s", SESSION, "-b", TARGET, "enter"]);
    assert_eq!(calls[5].argv, ["api", "call", "--session", SESSION, "session.focus_block", "-"]);
    assert!(!fx.path("pwned").exists() && !fx.path("home/pwned").exists());
    assert!(fx.drafts().is_empty(), "a delivered draft is not kept");
}

#[test]
fn a_large_draft_reaches_rex_whole() {
    let fx = Fixture::new();
    // Far past the 128 KiB cap on one argv entry.
    let text: String = (0..40_000).map(|i| format!("line {i} of a long prompt\n")).collect();
    assert!(text.len() > 900_000);
    let out = fx.run(text.as_bytes(), &["--no-enter"]);
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(fx.pasted(), [text.trim_end()]);
    assert_eq!(fx.kinds(), ["process", "process", "modes", "paste", "focus"], "--no-enter presses nothing");
}

#[test]
fn control_bytes_in_a_draft_are_stripped_and_the_user_is_asked() {
    let fx = Fixture::new();
    let draft = b"ls\x1b[201~\x00\x07\nrm -rf x\x7f\r\n";
    let cmd = fx.command(draft, &[]);
    let declined = fx.run_with(cmd, "n\n");
    assert!(declined.stderr.contains("control character"), "{}", declined.stderr);
    assert!(fx.pasted().is_empty(), "declined: nothing sent");
    assert_eq!(fx.drafts(), [draft.to_vec()], "the declined draft is kept as written");

    let fx = Fixture::new();
    let cmd = fx.command(draft, &[]);
    let accepted = fx.run_with(cmd, "y\n");
    assert_eq!(accepted.code, Some(0), "{}", accepted.stderr);
    assert_eq!(fx.pasted(), ["ls[201~\nrm -rf x"]);
    // Asked, so the target is probed again before the paste.
    assert_eq!(fx.kinds(), ["process", "process", "modes", "process", "modes", "paste", "send-key", "focus"]);
}

#[test]
fn a_closed_confirmation_prompt_sends_nothing() {
    let fx = Fixture::new();
    fx.reply("process", r#"{"foreground":{"name":"vim","argv0":"vim"}}"#);
    // stdin at EOF: no answer is not a yes.
    let out = fx.run(b"dd\n", &[]);
    assert!(out.stderr.contains("`vim` is not a shell or a known agent"), "{}", out.stderr);
    assert!(fx.pasted().is_empty());
    assert_eq!(fx.drafts(), [b"dd\n".to_vec()]);
}

#[test]
fn multiline_to_a_target_without_bracketed_paste_asks_first() {
    let fx = Fixture::new();
    fx.reply("modes", BRACKETED_OFF);
    let out = fx.run(b"one\ntwo\n", &[]);
    assert!(out.stderr.contains("every newline will run as Enter"), "{}", out.stderr);
    assert!(fx.pasted().is_empty());

    let fx = Fixture::new();
    fx.reply("modes", BRACKETED_OFF);
    let out = fx.run(b"one\ntwo\n", &["--confirm", "never"]);
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(fx.pasted(), ["one\ntwo"]);
}

#[test]
fn one_line_to_a_script_waiting_on_read_asks_first() {
    // Regression. What Rex 1.0.1 reports while `sh ask.sh` sits in `read`: a
    // plain `bash` with no `script`, which passed for a prompt, so a one-line
    // draft and its Enter went straight into the script's question.
    let reading = r#"{"child":{"pid":7,"name":"bash","argv0":"/usr/bin/bash"},"foreground":{"pid":9,"name":"bash","path":"/usr/bin/bash","invoked_path":"/usr/bin/sh","argv0":"sh"},"ancestors":[{"pid":7,"name":"bash"}]}"#;
    let fx = Fixture::new();
    fx.reply("process", reading);
    fx.reply("modes", BRACKETED_OFF);
    let out = fx.run_with(fx.command(b"y\n", &[]), "n\n");
    assert!(out.stderr.contains("a script may be waiting for input"), "{}", out.stderr);
    assert!(fx.pasted().is_empty());
    assert_eq!(fx.drafts(), [b"y\n".to_vec()]);

    // The same pane back at its prompt, and a shell the user started by hand
    // (bracketed paste on at its prompt), are sent to without a question.
    for (process, modes) in [(BASH_PROMPT, BRACKETED_OFF), (reading, BRACKETED_ON)] {
        let fx = Fixture::new();
        fx.reply("process", process);
        fx.reply("modes", modes);
        let out = fx.run(b"ls\n", &[]);
        assert_eq!(out.code, Some(0), "{}", out.stderr);
        assert_eq!(fx.pasted(), ["ls"]);
    }
}

#[test]
fn a_stale_target_fails_before_anything_is_written() {
    let fx = Fixture::new();
    // What Rex 1.0.1 prints for a block that has closed, with its exit status.
    fx.hook(
        "process",
        "echo 'Error: stream response \"control-3\" failed: block not found: block:x (status=404 code=not_found)' >&2; exit 3",
    );
    let out = fx.run(b"echo hi\n", &[]);
    assert_eq!(out.code, Some(1));
    assert!(out.stderr.contains("block not found") && out.stderr.contains("draft saved to"), "{}", out.stderr);
    assert!(fx.pasted().is_empty());
    assert!(!fx.kinds().iter().any(|k| k == "send-key"), "no Enter into whatever has focus");
    assert_eq!(fx.drafts(), [b"echo hi\n".to_vec()]);
}

#[test]
fn a_failed_paste_keeps_the_draft_and_presses_nothing() {
    let fx = Fixture::new();
    fx.hook("paste", "echo 'Error: the request is too large to send' >&2; exit 1");
    let out = fx.run(b"echo hi\n", &[]);
    assert_eq!(out.code, Some(1));
    assert!(out.stderr.contains("too large") && out.stderr.contains("draft saved to"), "{}", out.stderr);
    assert_eq!(fx.kinds(), ["process", "process", "modes", "paste"]);
    assert_eq!(fx.drafts(), [b"echo hi\n".to_vec()]);
}

#[test]
fn a_failed_enter_after_the_paste_does_not_offer_the_draft_again() {
    let fx = Fixture::new();
    fx.hook("send-key", "echo 'Error: block target not found' >&2; exit 3");
    let out = fx.run(b"echo hi\n", &[]);
    assert_eq!(out.code, Some(1));
    assert!(out.stderr.contains("pasted draft, but pressing Enter"), "{}", out.stderr);
    assert_eq!(fx.pasted(), ["echo hi"]);
    assert!(fx.drafts().is_empty(), "the text landed; a saved copy would invite a second paste");
}

#[test]
fn a_paste_rex_accepted_counts_as_sent_whatever_it_printed() {
    // Regression: the reply to a paste is never used, yet output that was not
    // JSON turned an accepted paste into "not sent; draft saved", and sending
    // the saved draft again pasted it twice.
    for noise in ["echo 'notice: a new Rex is available'", "printf '\\377\\376 not utf-8'", "printf '{\"truncated\":'"]
    {
        let fx = Fixture::new();
        fx.hook("paste", &format!("{noise}; exit 0"));
        fx.hook("focus", &format!("{noise}; exit 0"));
        let out = fx.run(b"echo hi\n", &[]);
        assert_eq!(out.code, Some(0), "{noise}: {}", out.stderr);
        assert_eq!(fx.kinds(), ["process", "process", "modes", "paste", "send-key", "focus"], "{noise}");
        assert!(fx.drafts().is_empty(), "{noise}");
    }
}

#[test]
fn replies_that_are_not_what_rex_documents_stop_the_send() {
    let cases = [
        ("", BRACKETED_ON),
        ("not json", BRACKETED_ON),
        (r#"{"foreground":{"name":"bash""#, BRACKETED_ON),
        (r#"{"foreground":"bash"}"#, BRACKETED_ON),
        ("null", BRACKETED_ON),
        (BASH_PROMPT, ""),
        // serde reads a struct out of an array by position; neither reply is one.
        (r#"[{"name":"bash"}]"#, BRACKETED_ON),
        (BASH_PROMPT, "[]"),
        (BASH_PROMPT, r#"{"modes":{"bracketed_paste":true}}"#),
    ];
    // Side by side: each refusal keeps its message up for several seconds.
    std::thread::scope(|scope| {
        for (process, modes) in cases {
            scope.spawn(move || {
                let fx = Fixture::new();
                // The start-up probe may fail; the one at send time is the one under test.
                fx.reply("process", process);
                fx.reply("modes", modes);
                let out = fx.run(b"echo hi\n", &[]);
                assert_eq!(out.code, Some(1), "{process:?} {modes:?}: {}", out.stderr);
                assert!(out.stderr.contains("draft saved to"), "{process:?} {modes:?}: {}", out.stderr);
                assert!(fx.pasted().is_empty(), "{process:?} {modes:?}");
                assert_eq!(fx.drafts(), [b"echo hi\n".to_vec()], "{process:?} {modes:?}");
            });
        }
    });
}

#[test]
fn unknown_fields_and_an_envelope_in_replies_are_accepted() {
    let fx = Fixture::new();
    // Rex 1.0.1 adds pid, user, path, invoked_path, ancestors, last_exit.
    fx.reply(
        "process",
        r#"{"result":{"last_exit":null,"child":{"pid":1,"name":"zsh"},"foreground":{"pid":1,"user_id":1000,"name":"zsh","path":"/usr/bin/zsh","argv0":"-zsh","cwd":null},"ancestors":[],"home":null}}"#,
    );
    fx.reply(
        "modes",
        r#"{"result":{"screen":"primary","modes":[{"name":"insert","number":4,"ansi":true,"set":false},{"name":"bracketed_paste","number":2004,"set":true,"default":false}]}}"#,
    );
    let out = fx.run(b"one\ntwo\n", &[]);
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(fx.pasted(), ["one\ntwo"], "a shell with bracketed paste on needs no confirmation");
}

#[test]
fn a_script_path_ending_in_node_modules_does_not_crash_the_probe() {
    // Regression: the agent-package check sliced past the end of the path.
    let fx = Fixture::new();
    fx.reply("process", r#"{"foreground":{"name":"node","argv0":"node","script":"/srv/app/node_modules"}}"#);
    let out = fx.run(b"1 + 1\n", &["--confirm", "never"]);
    assert!(!out.stderr.contains("panicked"), "{}", out.stderr);
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(fx.pasted(), ["1 + 1"]);
}

#[test]
fn the_probes_before_a_send_overlap_and_the_writes_do_not() {
    let fx = Fixture::new();
    // Each probe waits until the other has started. In sequence the first one
    // would give up and fail, and nothing would be sent. The lone start-up
    // `process` leaves a file behind and is let through.
    let meet = |me: &str, other: &str| {
        format!(
            "touch \"$dir/{me}.here\"; i=0; \
             while [ ! -e \"$dir/{other}.here\" ]; do i=$((i + 1)); [ $i -gt 80 ] && exit 9; sleep 0.1; done"
        )
    };
    let process = meet("process", "modes");
    fx.hook("process", &format!("if [ -e \"$dir/started\" ]; then {process}; else touch \"$dir/started\"; fi"));
    fx.hook("modes", &meet("modes", "process"));
    // Each write fails if another one is still running.
    for kind in ["paste", "send-key", "focus"] {
        fx.hook(kind, "mkdir \"$dir/writing\" || exit 9; sleep 0.1; rmdir \"$dir/writing\"");
    }
    let out = fx.run(b"echo hi\n", &[]);
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(fx.kinds(), ["process", "process", "modes", "paste", "send-key", "focus"]);
}

#[test]
fn a_failure_without_a_message_still_says_what_happened() {
    // Regression: the error was just "rex api: " when rex wrote nothing to stderr.
    let fx = Fixture::new();
    fx.hook("modes", "exit 4");
    let out = fx.run(b"echo hi\n", &[]);
    assert_eq!(out.code, Some(1));
    assert!(out.stderr.contains("exit status: 4"), "{}", out.stderr);

    let fx = Fixture::new();
    fx.hook("modes", "kill -9 $$");
    let out = fx.run(b"echo hi\n", &[]);
    assert!(out.stderr.contains("signal: 9"), "{}", out.stderr);
    assert!(fx.pasted().is_empty());
}

#[test]
fn odd_bytes_on_stderr_are_reported_not_fatal() {
    let fx = Fixture::new();
    fx.hook("process", "printf 'Error: \\377\\376 caf\\351\\n\\n' >&2; exit 1");
    let out = fx.run(b"echo hi\n", &[]);
    assert_eq!(out.code, Some(1));
    assert!(out.stderr.contains("rex api: Error: ") && out.stderr.contains("draft saved to"), "{}", out.stderr);
}

#[test]
fn a_rex_that_never_answers_is_killed_and_the_draft_survives() {
    let fx = Fixture::new();
    fx.hook("paste", "echo $$ > \"$dir/hung.pid\"; exec sleep 600");
    let out = fx.run(b"echo hi\n", &[]);
    assert_eq!(out.code, Some(1));
    assert!(out.stderr.contains("no answer within") && out.stderr.contains("draft saved to"), "{}", out.stderr);
    // 10 s call limit plus the 6 s the message stays up; far below the sleep.
    assert!(out.elapsed < Duration::from_secs(60), "{:?}", out.elapsed);
    assert_eq!(fx.drafts(), [b"echo hi\n".to_vec()]);
    assert!(!fx.kinds().iter().any(|k| k == "send-key"), "no Enter after a paste that may not have landed");
    let pid = fs::read_to_string(fx.path("rex/hung.pid")).unwrap();
    let alive = Command::new("/bin/kill").args(["-0", pid.trim()]).stderr(Stdio::null()).status().unwrap().success();
    assert!(!alive, "the hung rex (pid {}) was left running", pid.trim());
}

#[test]
fn a_rex_that_cannot_run_is_skipped_for_the_next_one_on_path() {
    // Regression: a file named `rex` without the execute bit won the lookup and
    // every call failed with "Permission denied", though a working rex came next.
    let fx = Fixture::new();
    fs::create_dir(fx.path("stale")).unwrap();
    fs::write(fx.path("stale/rex"), "not a program\n").unwrap();
    let mut cmd = fx.command(b"echo hi\n", &[]);
    cmd.env("REX_BIN_DIR", fx.path("stale"));
    cmd.env("PATH", format!("{}:{}:/usr/bin:/bin", fx.path("stale").display(), fx.path("bin").display()));
    let out = fx.run_with(cmd, "");
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(fx.pasted(), ["echo hi"]);
}

#[test]
fn a_missing_rex_is_an_error_that_keeps_the_draft() {
    // The lookup falls back to these; with a real rex there this test would call it.
    let system_wide = ["/usr/bin/rex", "/bin/rex", "/opt/homebrew/bin/rex", "/usr/local/bin/rex"];
    if system_wide.iter().any(|p| Path::new(p).exists()) {
        eprintln!("skipped: a system-wide rex is installed");
        return;
    }
    let fx = Fixture::new();
    let mut cmd = fx.command(b"echo hi\n", &[]);
    cmd.env_remove("REX_BIN_DIR");
    let out = fx.run_with(cmd, "");
    assert_eq!(out.code, Some(1));
    assert!(out.stderr.contains("could not start") && out.stderr.contains("draft saved to"), "{}", out.stderr);
    assert_eq!(fx.drafts(), [b"echo hi\n".to_vec()]);
    assert!(fx.calls().is_empty());
}

#[test]
fn the_composers_own_pane_is_never_a_target() {
    let fx = Fixture::new();
    let mut cmd = fx.command(b"echo hi\n", &[]);
    cmd.env("REX_BLOCK", TARGET);
    let out = fx.run_with(cmd, "");
    assert_eq!(out.code, Some(1));
    assert!(out.stderr.contains("own pane"), "{}", out.stderr);
    assert!(fx.calls().is_empty(), "refused before any rex call");
}

#[test]
fn a_paste_rex_accepted_counts_as_sent_when_something_holds_its_output_open() {
    // Regression: a process that `rex` left behind with its stdout made a paste
    // that landed read as failed, and the kept draft invited a second one.
    let fx = Fixture::new();
    fx.hook("paste", "sleep 5 &");
    fx.hook("send-key", "sleep 5 &");
    let out = fx.run(b"echo once\n", &[]);
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(fx.pasted(), ["echo once"]);
    assert!(fx.kinds().contains(&"send-key".to_owned()), "Enter still follows the paste");
    assert!(fx.drafts().is_empty(), "the text is in the target");

    // A reply that is needed and never ends is still an error, before anything is written.
    let fx = Fixture::new();
    fx.hook("modes", "sleep 5 &");
    let out = fx.run(b"echo once\n", &[]);
    assert_eq!(out.code, Some(1), "{}", out.stderr);
    assert!(out.stderr.contains("left its output open"), "{}", out.stderr);
    assert!(fx.pasted().is_empty());
    assert_eq!(fx.drafts(), [b"echo once\n".to_vec()]);
}

// ---- --stdin ---------------------------------------------------------------

impl Fixture {
    /// `rex-composer --stdin` with `input` piped in. No editor is configured.
    fn pipe(&self, input: &[u8], args: &[&str]) -> Outcome {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_rex-composer"));
        cmd.env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", self.path("home"))
            .env("REX_BIN_DIR", self.path("bin"))
            .env("FAKE_REX_DIR", self.path("rex"))
            .args(["--stdin", "--target", TARGET, "--session", SESSION, "--enter-delay-ms", "0"])
            .arg("--history-file")
            .arg(self.path("home/history.jsonl"))
            .args(args);
        fs::write(self.path("input"), input).unwrap();
        let start = Instant::now();
        let out = cmd.stdin(fs::File::open(self.path("input")).unwrap()).output().unwrap();
        Outcome {
            code: out.status.code(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            elapsed: start.elapsed(),
        }
    }

    fn history(&self) -> String {
        fs::read_to_string(self.path("home/history.jsonl")).unwrap_or_default()
    }
}

#[test]
fn piped_text_is_sent_as_one_paste_without_moving_the_focus() {
    let fx = Fixture::new();
    let out = fx.pipe(b"fix this:\r\n\tfn main() {}\n\n", &[]);
    assert_eq!((out.code, out.stderr.as_str()), (Some(0), ""));
    assert_eq!(fx.kinds(), ["process", "modes", "paste", "send-key"]);
    assert_eq!(fx.pasted(), ["fix this:\n\tfn main() {}"]);
    assert!(fx.history().contains("fix this:"));

    let fx = Fixture::new();
    assert_eq!(fx.pipe(b"ls\n", &["--no-enter", "--no-history"]).code, Some(0));
    assert_eq!(fx.kinds(), ["process", "modes", "paste"]);
    assert_eq!(fx.history(), "");
}

#[test]
fn a_piped_send_that_needs_a_confirmation_is_refused_at_once() {
    let vim = r#"{"foreground":{"name":"vim","argv0":"vim"}}"#;
    for (process, modes, input, reason) in [
        (vim, BRACKETED_ON, &b"dd\n"[..], "`vim` is not a shell"),
        (BASH_PROMPT, BRACKETED_OFF, b"one\ntwo\n", "every newline will run as Enter"),
        (BASH_PROMPT, BRACKETED_ON, b"ls\x1b[201~\n", "control character"),
    ] {
        let fx = Fixture::new();
        fx.reply("process", process);
        fx.reply("modes", modes);
        let out = fx.pipe(input, &[]);
        assert_eq!(out.code, Some(3), "{}", out.stderr);
        assert!(out.stderr.contains(reason), "{}", out.stderr);
        assert_eq!(fx.kinds(), ["process", "modes"], "nothing sent");
        assert!(out.elapsed < Duration::from_secs(5), "a script does not wait for a closing notice");
        assert_eq!(fx.pipe(input, &["--confirm", "never"]).code, Some(0));
        assert_eq!(fx.pasted().len(), 1);
    }
}

#[test]
fn piped_input_that_cannot_be_sent_never_reaches_rex() {
    for (input, reason) in [(&b""[..], "stdin is empty"), (b" \n\n", "stdin is empty"), (b"a\xff\xfe", "not UTF-8")] {
        let fx = Fixture::new();
        let out = fx.pipe(input, &[]);
        assert_eq!(out.code, Some(1));
        assert!(out.stderr.contains(reason), "{}", out.stderr);
        assert!(fx.kinds().is_empty());
    }
}

#[test]
fn piped_failures_say_whether_the_text_landed() {
    let failing = "echo 'Error: block not found' >&2; exit 3";
    for (call, code, pasted) in [("process", 1, false), ("modes", 1, false), ("paste", 1, true), ("send-key", 4, true)]
    {
        let fx = Fixture::new();
        fx.hook(call, failing);
        let out = fx.pipe(b"echo hi\n", &[]);
        assert_eq!(out.code, Some(code), "{call}: {}", out.stderr);
        assert!(out.stderr.contains("block not found"), "{call}: {}", out.stderr);
        assert_eq!(!fx.pasted().is_empty(), pasted, "{call}: the paste was attempted");
        // Only text that landed is history.
        assert_eq!(fx.history().contains("echo hi"), code == 4, "{call}");
    }
}

#[test]
fn piped_text_never_goes_into_another_composer() {
    let fx = Fixture::new();
    fx.reply("process", r#"{"foreground":{"name":"rex-composer","argv0":"rex-composer"}}"#);
    let out = fx.pipe(b"hi\n", &["--confirm", "never"]);
    assert_eq!(out.code, Some(1));
    assert!(out.stderr.contains("another rex-composer"), "{}", out.stderr);

    // Under macOS `login` the process name is hidden; the composer's marker is not.
    let fx = Fixture::new();
    fs::create_dir_all(fx.path("home/active")).unwrap();
    let marker = fx.path("home/active").join(TARGET.replace(':', "_"));
    fs::write(&marker, std::process::id().to_string()).unwrap();
    assert_eq!(fx.pipe(b"hi\n", &[]).code, Some(1));
    assert!(fx.pasted().is_empty());
    assert!(marker.exists(), "the open composer keeps its marker");
}

#[test]
fn stdin_mode_rejects_editor_options() {
    let fx = Fixture::new();
    for flag in [&["--after", "stay"][..], &["--editor", "builtin"], &["--no-mouse"]] {
        assert_eq!(fx.pipe(b"ls\n", flag).code, Some(2), "{flag:?}");
    }
    assert!(fx.kinds().is_empty());
}
