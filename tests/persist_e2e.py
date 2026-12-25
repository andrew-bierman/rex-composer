#!/usr/bin/env python3
"""Persistence end to end: the real rex-composer binary on a real pty, writing
and reading real history files.

    cargo build --locked
    mkdir -p "$HOME/.cache/rex-composer/tmp"
    TMPDIR="$HOME/.cache/rex-composer/tmp" python3 tests/persist_e2e.py [scenario ...]

Only the `rex` CLI is a stand-in (a shell script found through REX_BIN_DIR that
logs each call and answers `process` and `modes` like a bash pane with
bracketed paste on), so no Rex server, real configuration or real shell
history is touched: HOME and every XDG directory point into a temporary
directory under TMPDIR. REX_COMPOSER_BIN names another binary to test.

What is covered: a send is recorded once, privately, under a path with spaces,
quotes and non-ASCII; Up recalls the newest entry across the composer's own
file, a ledger directory and a bash history file, past torn, non-UTF-8,
truncated and newer-schema records; a history file linked to /dev/null; FIFOs
where history files are expected; several composers appending to one history
file at the same moment; a history directory that cannot be written; a launch
with SIGCHLD ignored.
"""
import fcntl
import json
import os
import pty
import select
import shutil
import signal
import stat
import struct
import sys
import tempfile
import termios
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BIN = Path(os.environ.get("REX_COMPOSER_BIN") or ROOT / "target" / "debug" / "rex-composer")

FAKE_REX = r"""#!/bin/sh
# Stand-in for the rex CLI in tests/persist_e2e.py (NOT Rex). Logs every call
# as "<method>\t<json body>" and answers like a bash pane.
if [ "$1" = api ]; then
  body=$(cat)
  printf '%s\t%s\n' "$5" "$body" >>"$FAKE_REX_LOG"
  case $body in
    *'"method":"process"'*) cat "$FAKE_REX_DIR/process.json" ;;
    *'"method":"modes"'*) cat "$FAKE_REX_DIR/modes.json" ;;
    *) printf '{}\n' ;;
  esac
else
  printf 'cli\t"%s"\n' "$*" >>"$FAKE_REX_LOG"
fi
"""

TARGET_CWD = "/home/u/Code/demo"
UP = b"\x1b[A"
ENTER = b"\r"
ESC = b"\x1b"


def bracketed(text):
    return b"\x1b[200~" + text.encode() + b"\x1b[201~"


class Sandbox:
    """One isolated home plus a fake rex; nothing outside `root` is written."""

    def __init__(self, base, name):
        self.root = Path(tempfile.mkdtemp(prefix=f"{name}-", dir=base))
        self.home = self.root / "home"
        self.fake = self.root / "fake-rex"
        self.fake.mkdir()
        self.home.mkdir()
        rex = self.fake / "rex"
        rex.write_text(FAKE_REX)
        rex.chmod(0o755)
        shutil.copy(ROOT / "tests" / "fixtures" / "process_bash.json", self.fake / "process.json")
        shutil.copy(ROOT / "tests" / "fixtures" / "modes_bracketed_on.json", self.fake / "modes.json")
        self.count = 0

    def env(self, log):
        return {
            "HOME": str(self.home),
            "XDG_DATA_HOME": str(self.home / "xdg-data"),
            "XDG_CACHE_HOME": str(self.home / "xdg-cache"),
            "XDG_CONFIG_HOME": str(self.home / "xdg-config"),
            "XDG_STATE_HOME": str(self.home / "xdg-state"),
            "PATH": "/usr/bin:/bin",
            "TERM": "xterm-256color",
            "LANG": "C.UTF-8",
            "REX_BIN_DIR": str(self.fake),
            "FAKE_REX_DIR": str(self.fake),
            "FAKE_REX_LOG": str(log),
        }

    def composer(self, *args, prepare=None):
        self.count += 1
        log = self.root / f"rex-{self.count}.log"
        env = self.env(log)
        env["REX_BLOCK"] = f"block:composer-{self.count}"
        argv = [str(BIN), "--target", "block:target", "--session", "session:s", "--confirm", "never", "--no-mouse"]
        argv += ["--editor", "builtin", "--enter-delay-ms", "0", *map(str, args)]
        return Composer(argv, env, log, prepare)


class Composer:
    def __init__(self, argv, env, log, prepare=None):
        self.log = log
        self.out = b""
        self.answered = 0
        self.status = None
        self.pid, self.fd = pty.fork()
        if self.pid == 0:
            try:
                fcntl.ioctl(0, termios.TIOCSWINSZ, struct.pack("HHHH", 30, 110, 0, 0))
                if prepare:
                    prepare()
                os.execve(argv[0], argv, env)
            finally:
                os._exit(127)

    def pump(self, seconds):
        """Read what the composer draws for `seconds`, answering terminal queries."""
        end = time.monotonic() + seconds
        while True:
            left = end - time.monotonic()
            ready, _, _ = select.select([self.fd], [], [], max(left, 0))
            if ready:
                try:
                    data = os.read(self.fd, 65536)
                except OSError:
                    data = b""
                if not data:
                    return False
                self.out += data
                # crossterm asks for the kitty keyboard flags and then for the
                # device attributes; answering the second ends its wait at once.
                asked = self.out.count(b"\x1b[c")
                if asked > self.answered:
                    self.answered = asked
                    os.write(self.fd, b"\x1b[?1;2c")
            if left <= 0:
                return True

    def wait_ready(self, limit=40):
        end = time.monotonic() + limit
        while time.monotonic() < end:
            self.pump(0.2)
            if b"\x1b[?1049h" in self.out and self.answered:
                self.pump(0.5)
                return
            if self.exited():
                break
        self.kill()
        raise AssertionError(f"composer never drew its screen within {limit}s; output so far: {self.out[-300:]!r}")

    def send(self, data):
        for i in range(0, len(data), 512):
            os.write(self.fd, data[i : i + 512])
            self.pump(0.02)
        self.pump(0.15)

    def exited(self):
        if self.status is None:
            pid, status = os.waitpid(self.pid, os.WNOHANG)
            if pid:
                self.status = status
        return self.status is not None

    def wait_exit(self, limit=40):
        end = time.monotonic() + limit
        while time.monotonic() < end:
            self.pump(0.1)
            if self.exited():
                return os.waitstatus_to_exitcode(self.status)
        self.kill()
        raise AssertionError(f"composer still running after {limit}s; calls: {self.calls()}")

    def kill(self):
        if not self.exited():
            os.kill(self.pid, signal.SIGKILL)
            os.waitpid(self.pid, 0)
            self.status = -9
        try:
            os.close(self.fd)
        except OSError:
            pass

    def calls(self):
        if not self.log.exists():
            return []
        out = []
        for line in self.log.read_text().splitlines():
            method, _, body = line.partition("\t")
            out.append((method, json.loads(body)))
        return out

    def pastes(self):
        return [b["event"]["payload"]["text"] for m, b in self.calls() if m == "block.event"]

    def wait_for_paste(self, limit=30):
        end = time.monotonic() + limit
        while time.monotonic() < end:
            self.pump(0.1)
            if self.pastes():
                return
        self.kill()
        raise AssertionError("nothing was pasted")

    def words(self):
        """The words on screen. ratatui skips unchanged cells, so drawn text
        arrives as words separated by cursor moves, not as whole sentences."""
        text, i, out = self.out.decode("utf-8", "replace"), 0, []
        while i < len(text):
            if text[i] == "\x1b":
                i += 1
                if i < len(text) and text[i] == "[":
                    i += 1
                    while i < len(text) and not ("@" <= text[i] <= "~"):
                        i += 1
                i += 1
                out.append(" ")
            else:
                out.append(text[i])
                i += 1
        return "".join(out).split()


def records(path):
    """(parsed records, number of unreadable non-empty lines) of a history file."""
    good, bad = [], 0
    for line in Path(path).read_bytes().split(b"\n"):
        if not line:
            continue
        try:
            good.append(json.loads(line))
        except ValueError:
            bad += 1
    return good, bad


def mode(path):
    return stat.S_IMODE(os.stat(path).st_mode)


def sent_ok(c, text):
    code = c.wait_exit()
    assert code == 0, f"exit code {code}"
    assert c.pastes() == [text], c.pastes()
    assert ("cli", "send-key -s session:s -b block:target enter") in c.calls(), c.calls()


# ---- scenarios ---------------------------------------------------------------


def send_is_recorded_once_and_privately(base):
    box = Sandbox(base, "record")
    hist = box.root / "data dir 'q' \"dq\" é $x" / "nested" / "history.jsonl"
    c = box.composer("--history-file", hist, "--no-shell-history", "--ledger-dir", box.root / "no-ledger")
    c.wait_ready()
    text = "echo 'persist one' \"é — 🎉\" \\\n  second line\ttab"
    c.send(bracketed(text))
    c.send(ENTER)
    sent_ok(c, text)
    good, bad = records(hist)
    assert bad == 0 and len(good) == 1, (good, bad)
    rec = good[0]
    assert rec["text"] == text and rec["cwd"] == TARGET_CWD and rec["v"] == 1, rec
    assert abs(rec["ts"] - time.time()) < 120, rec
    assert mode(hist) == 0o600, oct(mode(hist))
    assert mode(hist.parent) == 0o700, oct(mode(hist.parent))
    assert hist.read_bytes().endswith(b"\n")
    assert not list((hist.parent / "active").iterdir()), "the active marker is removed on exit"

    # A second composer reads it back: Up, Enter sends the same text again.
    c = box.composer("--history-file", hist, "--no-shell-history", "--ledger-dir", box.root / "no-ledger")
    c.wait_ready()
    c.send(UP)
    c.send(ENTER)
    sent_ok(c, text)
    good, bad = records(hist)
    assert bad == 0 and [r["text"] for r in good] == [text, text], good


def recall_merges_every_source_newest_first(base):
    box = Sandbox(base, "recall")
    now = time.time()
    hist = box.root / "own" / "history.jsonl"
    hist.parent.mkdir()
    hist.write_bytes(
        json.dumps({"v": 1, "ts": 1000.0, "text": "own-old", "cwd": None}).encode()
        + b"\n\xff\xfe not utf-8 \x80\n"
        + json.dumps({"v": 1, "ts": now - 50, "text": "own-recent", "cwd": "/x"}).encode()
        + b'\n{"v":1,"ts":99999999999,"text":"torn-own'
    )
    ledger = box.root / "ledger dir"
    (ledger / "commands").mkdir(parents=True)
    ms = lambda secs: int(secs * 1000)
    (ledger / "commands" / "2026-12-24.jsonl").write_bytes(
        b"\n".join(
            [
                json.dumps({"v": 1, "kind": "command", "ts": ms(now - 10), "cmd": "ledger-newest", "trunc": False}).encode(),
                b'{"v":1,"kind":"command","ts":%d,"cmd":"bad \xff bytes"}' % ms(now - 1),
                json.dumps({"v": 1, "kind": "command", "ts": ms(now - 2), "cmd": "rm -rf /tmp/half", "trunc": True}).encode(),
                json.dumps({"v": 2, "kind": "command", "ts": ms(now - 3), "cmd": "from-the-future"}).encode(),
                json.dumps({"v": 1, "kind": "snippet", "ts": ms(now - 4), "cmd": "not-a-command"}).encode(),
                b'{"v":1,"kind":"command","ts":%d,"cmd":"torn-led' % ms(now - 5),
            ]
        )
    )
    (ledger / "snippets").mkdir()
    (ledger / "snippets" / "2026-12-24.jsonl").write_text(json.dumps({"v": 1, "ts": ms(now), "cmd": "from-snippets"}) + "\n")
    bash = box.root / ".bash_history"
    # `#inf` is a comment someone typed, not a timestamp.
    bash.write_text(f"#{int(now - 30)}\nbash-mid\n#inf\nbash-after-comment\n")
    expected = ["ledger-newest", "bash-mid", "own-recent", "own-old", "bash-after-comment", "#inf"]
    before = hist.read_bytes()
    for ups, want in enumerate(expected, start=1):
        c = box.composer("--history-file", hist, "--ledger-dir", ledger, "--shell-history", bash, "--no-history")
        c.wait_ready()
        for _ in range(ups):
            c.send(UP)
        c.send(ENTER)
        code = c.wait_exit()
        assert code == 0 and c.pastes() == [want], f"Up x{ups}: wanted {want!r}, pasted {c.pastes()!r}"
    assert hist.read_bytes() == before, "--no-history leaves the file alone"


def history_linked_to_dev_null_is_quietly_discarded(base):
    box = Sandbox(base, "devnull")
    link = box.root / "data" / "history.jsonl"
    link.parent.mkdir()
    link.symlink_to("/dev/null")
    dev_mode = mode("/dev/null")
    for target in (link, Path("/dev/null")):
        c = box.composer("--history-file", target, "--no-shell-history", "--ledger-dir", box.root / "none", "--after", "stay")
        c.wait_ready()
        c.send(b"echo to-dev-null")
        c.send(ENTER)
        c.wait_for_paste()
        c.pump(1.0)
        words = c.words()
        c.kill()
        assert "Sent" in words, words[-40:]
        assert "saved:" not in words, f"history write to {target} failed: {words[-40:]}"
    assert link.is_symlink() and mode("/dev/null") == dev_mode


def unwritable_history_reports_but_still_sends(base):
    if os.geteuid() == 0:
        return "skipped: root can write anywhere"
    box = Sandbox(base, "readonly")
    locked = box.root / "locked"
    locked.mkdir()
    hist = locked / "history.jsonl"
    locked.chmod(0o500)
    try:
        c = box.composer("--history-file", hist, "--no-shell-history", "--ledger-dir", box.root / "none", "--after", "stay")
        c.wait_ready()
        c.send(b"echo still-sent")
        c.send(ENTER)
        c.wait_for_paste()
        c.pump(1.0)
        words = c.words()
        c.kill()
        assert c.pastes() == ["echo still-sent"]
        assert "saved:" in words, f"the failed history write is reported: {words[-40:]}"
        assert not hist.exists()
        # With the default --after close the send completes and the pane closes.
        c = box.composer("--history-file", hist, "--no-shell-history", "--ledger-dir", box.root / "none")
        c.wait_ready()
        c.send(b"echo closes")
        c.send(ENTER)
        sent_ok(c, "echo closes")
    finally:
        locked.chmod(0o700)


def fifos_in_history_locations_do_not_hang_startup(base):
    if not shutil.which("mkfifo"):
        return "skipped: no mkfifo"
    box = Sandbox(base, "fifo")
    ledger = box.root / "ledger"
    (ledger / "commands").mkdir(parents=True)
    (ledger / "commands" / "2026-12-24.jsonl").write_text(json.dumps({"cmd": "from-ledger", "ts": 5}) + "\n")
    fifos = [ledger / "commands" / "2026-12-25.jsonl", ledger / "flat.jsonl", box.root / ".bash_history"]
    for f in fifos:
        os.mkfifo(f)
    hist = box.root / "data" / "history.jsonl"
    c = box.composer("--history-file", hist, "--ledger-dir", ledger, "--shell-history", fifos[2])
    try:
        c.wait_ready(limit=20)
    except AssertionError:
        raise AssertionError("startup blocked on a FIFO in a history location") from None
    c.send(UP)
    c.send(ENTER)
    sent_ok(c, "from-ledger")
    assert [r["text"] for r in records(hist)[0]] == ["from-ledger"]


def composers_sending_at_once_share_one_history_file(base):
    box = Sandbox(base, "concurrent")
    hist = box.root / "data" / "history.jsonl"
    hist.parent.mkdir()
    # An older record and a write that a crash cut short.
    hist.write_bytes(json.dumps({"v": 1, "ts": 1.0, "text": "older", "cwd": None}).encode() + b'\n{"v":1,"ts":2.0,"text":"cut sho')
    n = 5
    texts = [f"echo composer-{i} " + "\n".join(f"line {i}.{j} é" + "x" * (40 + 7 * i) for j in range(60)) for i in range(n)]
    cs = [box.composer("--history-file", hist, "--no-shell-history", "--ledger-dir", box.root / "none") for _ in range(n)]
    try:
        for c in cs:
            c.wait_ready()
        for c, text in zip(cs, texts):
            c.send(bracketed(text))
        for c in cs:
            os.write(c.fd, ENTER)
        for c, text in zip(cs, texts):
            sent_ok(c, text)
    finally:
        for c in cs:
            c.kill()
    good, bad = records(hist)
    assert bad == 1, f"only the old torn line is unreadable, got {bad}"
    assert good[0]["text"] == "older"
    assert sorted(r["text"] for r in good[1:]) == sorted(texts), [r["text"][:20] for r in good]
    assert mode(hist) == 0o600

    # And the next composer reads every one of them back.
    c = box.composer("--history-file", hist, "--no-shell-history", "--ledger-dir", box.root / "none", "--no-history")
    c.wait_ready()
    c.send(UP)
    c.send(ENTER)
    code = c.wait_exit()
    assert code == 0 and len(c.pastes()) == 1 and c.pastes()[0] in texts, c.pastes()


def launched_with_sigchld_ignored(base):
    """A launcher that ignores SIGCHLD passes that on. Every `rex` call then
    used to be reported as failed after it had run, so nothing was recorded and
    the composer stayed open over text that was already in the target."""
    box = Sandbox(base, "sigchld")
    hist = box.root / "data" / "history.jsonl"
    c = box.composer(
        "--history-file", hist, "--no-shell-history", "--ledger-dir", box.root / "none",
        prepare=lambda: signal.signal(signal.SIGCHLD, signal.SIG_IGN),
    )
    c.wait_ready()
    c.send(b"echo sigchld")
    c.send(ENTER)
    sent_ok(c, "echo sigchld")
    assert [r["text"] for r in records(hist)[0]] == ["echo sigchld"]


DEFAULT = [
    send_is_recorded_once_and_privately,
    recall_merges_every_source_newest_first,
    history_linked_to_dev_null_is_quietly_discarded,
    unwritable_history_reports_but_still_sends,
    fifos_in_history_locations_do_not_hang_startup,
    composers_sending_at_once_share_one_history_file,
    launched_with_sigchld_ignored,
]


def main():
    if not BIN.is_file():
        sys.exit(f"{BIN} not found: run `cargo build --locked` or set REX_COMPOSER_BIN")
    by_name = {f.__name__: f for f in DEFAULT}
    unknown = [a for a in sys.argv[1:] if a not in by_name]
    if unknown:
        sys.exit(f"unknown scenario(s) {unknown}; known: {', '.join(by_name)}")
    chosen = [by_name[a] for a in sys.argv[1:]] or DEFAULT
    # tempfile honours TMPDIR; the sandbox must not sit on a RAM-backed /tmp by choice of this script.
    base = Path(tempfile.mkdtemp(prefix="rex-composer-persist-e2e-"))
    failed = []
    try:
        for scenario in chosen:
            try:
                note = scenario(base)
                print(f"PASS {scenario.__name__}" + (f" ({note})" if note else ""), flush=True)
            except AssertionError as e:
                failed.append(scenario.__name__)
                print(f"FAIL {scenario.__name__}: {e}", flush=True)
    finally:
        for dirpath, dirnames, _ in os.walk(base):
            for d in dirnames:
                os.chmod(os.path.join(dirpath, d), 0o700)
        shutil.rmtree(base, ignore_errors=True)
    if failed:
        sys.exit(f"{len(failed)} of {len(chosen)} scenario(s) failed: {', '.join(failed)}")
    print(f"all {len(chosen)} persistence scenario(s) passed")


if __name__ == "__main__":
    main()
