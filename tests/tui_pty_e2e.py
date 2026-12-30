#!/usr/bin/env python3
"""Real-binary E2E for the sidecar's TUI and CLI.

Runs the compiled `rex-composer` under a real pseudo-terminal, feeds it real key
bytes, resizes the pty, and checks what it drew, what it told `rex` to do, its
exit status, and that it put the terminal back. Also runs every CLI flag
without a terminal.

Nothing here talks to a Rex server: a fake `rex` on PATH records each call. HOME
and the XDG directories point into a scratch directory under TMPDIR.

    REX_COMPOSER_BIN=target/debug/rex-composer python3 -I tests/tui_pty_e2e.py [name-filter]
"""

import base64
import fcntl
import json
import os
from pathlib import Path
import pty
import re
import select
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import time
import traceback
import unicodedata

REPO = Path(__file__).resolve().parent.parent
FIXTURES = REPO / "tests/fixtures"
# The machine may be busy: waits are long, but each ends as soon as its condition holds.
WAIT = float(os.environ.get("TUI_E2E_WAIT", "30"))

FAKE_REX = r"""#!/bin/sh
# Stands in for the rex CLI: records each call and whether it was let through,
# and answers from files in $FAKE_REX_DIR.
dir="$FAKE_REX_DIR"
body=""
case "$*" in *" -") body=$(cat) ;; esac
done_with() {
  printf '%s\t%s\t%s\n' "$1" "$args" "$body" >> "$dir/calls.log"
  if [ "$1" = fail ]; then echo "$2" >&2; exit 1; fi
}
args="$*"
case "$1" in
  send-key)
    if [ -e "$dir/fail-enter" ]; then done_with fail "enter refused"; fi
    done_with ok; exit 0 ;;
esac
case "$body" in
  *'"method":"process"'*)
    if [ -e "$dir/fail-process" ]; then done_with fail "no such block"; fi
    done_with ok; cat "$dir/process.json"; exit 0 ;;
  *'"method":"modes"'*) done_with ok; cat "$dir/modes.json"; exit 0 ;;
  *'"type":"paste"'*)
    if [ -e "$dir/fail-paste" ]; then done_with fail "paste refused"; fi ;;
esac
done_with ok
exit 0
"""

FAKE_CLIP_WRITE = '#!/bin/sh\ncat > "$FAKE_REX_DIR/clipboard"\n'
FAKE_CLIP_READ = '#!/bin/sh\ncat "$FAKE_REX_DIR/clipboard" 2>/dev/null\n'


def find_sidecar() -> Path:
    env_bin = os.environ.get("REX_COMPOSER_BIN")
    if env_bin:
        return Path(env_bin).resolve()
    target = Path(os.environ.get("CARGO_TARGET_DIR") or REPO / "target")
    for rel in ("debug/rex-composer", "release/rex-composer"):
        if (target / rel).is_file():
            return (target / rel).resolve()
    raise SystemExit("rex-composer binary not built (cargo build first, or set REX_COMPOSER_BIN)")


class Box:
    """One isolated world: fake rex, home, history file, call log."""

    def __init__(self, root: Path, sidecar: Path):
        self.root = root
        self.sidecar = sidecar
        self.bin = root / "bin"
        self.bin.mkdir(parents=True)
        self.rexdir = root / "rex"
        self.rexdir.mkdir()
        for name, text in (
            ("rex", FAKE_REX),
            ("wl-copy", FAKE_CLIP_WRITE),
            ("pbcopy", FAKE_CLIP_WRITE),
            ("wl-paste", FAKE_CLIP_READ),
            ("pbpaste", FAKE_CLIP_READ),
        ):
            p = self.bin / name
            p.write_text(text)
            p.chmod(0o755)
        self.target("process_bash.json")
        (self.rexdir / "modes.json").write_bytes((FIXTURES / "modes_bracketed_on.json").read_bytes())
        self.history = root / "data" / "history.jsonl"
        self.cache = root / "cache"
        self.env = {
            "PATH": f"{self.bin}:/usr/bin:/bin",
            "HOME": str(root / "home"),
            "XDG_DATA_HOME": str(root / "xdg-data"),
            "XDG_CACHE_HOME": str(self.cache),
            "XDG_CONFIG_HOME": str(root / "xdg-config"),
            "XDG_STATE_HOME": str(root / "xdg-state"),
            "REX_BIN_DIR": str(self.bin),
            "FAKE_REX_DIR": str(self.rexdir),
            "TMPDIR": str(root),
            "TERM": "xterm-256color",
            "LANG": "C.UTF-8",
        }
        (root / "home").mkdir()

    def target(self, fixture: str):
        (self.rexdir / "process.json").write_bytes((FIXTURES / fixture).read_bytes())

    def flag(self, name: str, on: bool = True):
        p = self.rexdir / name
        if on:
            p.write_text("")
        elif p.exists():
            p.unlink()

    def argv(self, *extra, editor="builtin"):
        return [
            str(self.sidecar),
            "--target", "block:target",
            "--session", "session:s",
            "--editor", editor,
            "--history-file", str(self.history),
            "--ledger-dir", str(self.root / "ledger"),
            "--no-shell-history",
            "--enter-delay-ms", "0",
            *extra,
        ]

    def calls(self, outcome="ok"):
        """Fake-rex calls so far that ended in `outcome`, as (argv string, parsed stdin body or None)."""
        log = self.rexdir / "calls.log"
        out = []
        if not log.exists():
            return out
        for line in log.read_text().splitlines():
            how, args, body = line.split("\t", 2)
            if how == outcome:
                out.append((args, json.loads(body) if body else None))
        return out

    def writes(self, outcome="ok"):
        """The calls that change the target, in order: paste:<text>, enter, focus."""
        out = []
        for args, body in self.calls(outcome):
            if args.startswith("send-key"):
                out.append("enter")
            elif body and body.get("event", {}).get("type") == "paste":
                out.append("paste:" + body["event"]["payload"]["text"])
            elif "session.focus_block" in args:
                out.append("focus")
        return out

    def history_texts(self):
        if not self.history.exists():
            return []
        return [json.loads(line)["text"] for line in self.history.read_text().splitlines() if line.strip()]

    def drafts(self):
        d = self.cache / "rex-composer" / "drafts"
        return sorted(p.read_text() for p in d.iterdir()) if d.is_dir() else []


class Screen:
    """Just enough of a terminal to read what ratatui drew and which modes are on."""

    def __init__(self, rows, cols):
        self.rows, self.cols = rows, cols
        self.cells = {}
        self.r = self.c = 0
        self.modes = set()
        self.kitty = 0
        self.kitty_pushes = 0
        self.osc = []
        self.raw = b""
        self.pending = b""

    def text(self):
        maxr = max([self.rows - 1] + [r for r, _ in self.cells])
        lines = []
        for r in range(maxr + 1):
            cols = [c for rr, c in self.cells if rr == r]
            line = "".join(self.cells.get((r, c), " ") for c in range(max(cols) + 1)) if cols else ""
            lines.append(line.rstrip())
        return "\n".join(lines)

    def put(self, ch):
        if unicodedata.combining(ch) or ch in "\u200d\ufe0f":
            prev = (self.r, self.c - 1)
            if prev in self.cells:
                self.cells[prev] += ch
            return
        wide = unicodedata.east_asian_width(ch) in "WF"
        self.cells[(self.r, self.c)] = ch
        if wide:
            self.cells[(self.r, self.c + 1)] = ""
        self.c += 2 if wide else 1

    def feed(self, data: bytes, reply):
        self.raw += data
        buf = self.pending + data
        i = 0
        while i < len(buf):
            b = buf[i]
            if b == 0x1B:
                if i + 1 >= len(buf):
                    break
                nxt = buf[i + 1]
                if nxt == ord("["):
                    m = re.compile(rb"\x1b\[([<>=?]?)([0-9;:]*)([ -/]*)([@-~])").match(buf, i)
                    if not m:
                        if len(buf) - i > 64:
                            i += 2
                            continue
                        break
                    self.csi(m.group(1).decode(), m.group(2).decode(), m.group(4).decode(), reply)
                    i = m.end()
                elif nxt == ord("]"):
                    end = re.compile(rb"\x07|\x1b\\").search(buf, i)
                    if not end:
                        break
                    self.osc.append(buf[i + 2 : end.start()].decode("utf-8", "replace"))
                    i = end.end()
                else:
                    i += 2
            elif b == 0x0D:
                self.c = 0
                i += 1
            elif b == 0x0A:
                self.r += 1
                i += 1
            elif b == 0x08:
                self.c = max(0, self.c - 1)
                i += 1
            elif b < 0x20:
                i += 1
            else:
                n = 1 if b < 0x80 else 2 if b < 0xE0 else 3 if b < 0xF0 else 4
                if i + n > len(buf):
                    break
                self.put(buf[i : i + n].decode("utf-8", "replace"))
                i += n
        self.pending = buf[i:]

    def csi(self, prefix, params, final, reply):
        nums = [int(p) if p else 0 for p in re.split("[;:]", params)] if params else []
        first = nums[0] if nums else 0
        if final in "Hf" and not prefix:
            self.r = max(first, 1) - 1
            self.c = max(nums[1] if len(nums) > 1 else 1, 1) - 1
        elif final == "J" and not prefix:
            if first in (2, 3):
                self.cells.clear()
            elif first == 0:
                self.cells = {k: v for k, v in self.cells.items() if k < (self.r, self.c)}
        elif final == "K" and not prefix:
            self.cells = {k: v for k, v in self.cells.items() if not (k[0] == self.r and k[1] >= self.c)}
        elif final == "A":
            self.r = max(0, self.r - max(first, 1))
        elif final == "B":
            self.r += max(first, 1)
        elif final == "C":
            self.c += max(first, 1)
        elif final == "D":
            self.c = max(0, self.c - max(first, 1))
        elif final == "G":
            self.c = max(first, 1) - 1
        elif final in "hl" and prefix == "?":
            for n in nums:
                (self.modes.add if final == "h" else self.modes.discard)(n)
                if n == 1049:
                    self.cells.clear()
        elif final == "u" and prefix == ">":
            self.kitty += 1
            self.kitty_pushes += 1
        elif final == "u" and prefix == "<":
            self.kitty -= max(first, 1)
        elif final == "u" and prefix == "?":
            reply("kitty")
        elif final == "c" and not prefix:
            reply("da1")


ALT_SCREEN, BRACKETED, MOUSE = 1049, 2004, 1000


class Term:
    """The sidecar running on a pty it owns as its controlling terminal."""

    def __init__(self, box: Box, argv, rows=24, cols=80, kitty=False, env=None, stdout=None, answers=True, stdin=None):
        self.box = box
        self.kitty = kitty
        self.answers = answers
        self.master, self.slave = pty.openpty()
        self.screen = Screen(rows, cols)
        self.resize(rows, cols, signal_child=False)
        self.cooked = termios.tcgetattr(self.slave)
        slave = self.slave

        def own_the_terminal():
            os.setsid()
            if stdin is None:
                fcntl.ioctl(slave, termios.TIOCSCTTY, 0)

        self.proc = subprocess.Popen(
            argv,
            stdin=slave if stdin is None else stdin,
            stdout=slave if stdout is None else stdout,
            stderr=slave,
            env={**box.env, **(env or {})},
            preexec_fn=own_the_terminal,
            cwd=box.root,
        )

    def resize(self, rows, cols, signal_child=True):
        fcntl.ioctl(self.master, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))
        self.screen.rows, self.screen.cols = rows, cols

    def _reply(self, what):
        if not self.answers:
            return
        if what == "da1":
            os.write(self.master, b"\x1b[?62;c")
        elif what == "kitty" and self.kitty:
            os.write(self.master, b"\x1b[?0u")

    def pump(self, timeout=0.05):
        if self.master is None:
            return
        while True:
            ready, _, _ = select.select([self.master], [], [], timeout)
            if not ready:
                return
            try:
                data = os.read(self.master, 65536)
            except OSError:
                return
            if not data:
                return
            self.screen.feed(data, self._reply)
            timeout = 0

    def wait(self, what, pred, timeout=WAIT):
        end = time.monotonic() + timeout
        while True:
            self.pump()
            if pred():
                return
            if time.monotonic() > end:
                raise AssertionError(
                    f"timed out waiting for {what}; exit={self.proc.poll()}\n--- screen ---\n{self.screen.text()}\n"
                    f"--- writes ---\n{self.box.writes()}"
                )

    def see(self, needle, timeout=WAIT):
        self.wait(f"{needle!r} on screen", lambda: needle in self.screen.text(), timeout)

    def gone(self, needle, timeout=WAIT):
        self.wait(f"{needle!r} to leave the screen", lambda: needle not in self.screen.text(), timeout)

    def ready(self):
        self.see("compose")
        self.wait("bracketed paste on", lambda: BRACKETED in self.screen.modes)

    def send(self, data):
        os.write(self.master, data.encode() if isinstance(data, str) else data)

    def type(self, text, settle=None):
        self.send(text)
        if settle:
            self.see(settle)

    def exit(self, timeout=WAIT):
        end = time.monotonic() + timeout
        while self.proc.poll() is None:
            self.pump()
            if time.monotonic() > end:
                raise AssertionError(f"still running after {timeout}s\n--- screen ---\n{self.screen.text()}")
        self.pump(0.2)
        return self.proc.returncode

    def alive(self, seconds=0.4):
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            self.pump()
        assert self.proc.poll() is None, f"exited with {self.proc.returncode}\n{self.screen.text()}"

    def restored(self):
        """The terminal is as the sidecar found it."""
        s = self.screen
        assert ALT_SCREEN not in s.modes, "left on the alternate screen"
        assert BRACKETED not in s.modes, "bracketed paste left on"
        mouse_left_on = s.modes & {1000, 1002, 1003, 1006, 1015}
        assert not mouse_left_on, f"mouse reporting left on: {mouse_left_on}"
        assert s.kitty == 0, f"kitty keyboard flags pushed and not popped ({s.kitty})"
        now = termios.tcgetattr(self.slave)
        assert now[3] & termios.ICANON and now[3] & termios.ECHO, "terminal left in raw mode"
        assert now[:4] == self.cooked[:4], "termios flags differ from before the run"

    def close(self):
        # The sidecar leads its own process group; an editor it started is in it too.
        try:
            os.killpg(self.proc.pid, signal.SIGKILL)
        except (ProcessLookupError, PermissionError):
            pass
        self.proc.wait()
        for fd in (self.master, self.slave):
            if fd is not None:
                try:
                    os.close(fd)
                except OSError:
                    pass
        self.master = self.slave = None


def paste_bytes(text):
    return b"\x1b[200~" + text.encode() + b"\x1b[201~"


CTRL_G = "\x07"
ESC, ENTER, CTRL_C, CTRL_J, CTRL_O, CTRL_R, CTRL_Z = "\x1b", "\r", "\x03", "\n", "\x0f", "\x12", "\x1a"
UP, DOWN, LEFT, RIGHT, HOME, END, BACKSPACE, DELETE = "\x1b[A", "\x1b[B", "\x1b[D", "\x1b[C", "\x1b[H", "\x1b[F", "\x7f", "\x1b[3~"

TESTS = []


def test(fn):
    TESTS.append(fn)
    return fn


def run_plain(box, argv, env=None, stdin=subprocess.DEVNULL, timeout=60):
    """No terminal at all: own session, so /dev/tty is not there either."""
    return subprocess.run(
        argv,
        env={**box.env, **(env or {})},
        stdin=stdin,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        start_new_session=True,
        timeout=timeout,
        cwd=box.root,
        text=True,
    )


# ---- CLI without a terminal ----------------------------------------------------


@test
def cli_help_and_version(box):
    for flag in ("--help", "-h"):
        r = run_plain(box, [str(box.sidecar), flag])
        assert r.returncode == 0, r
        for word in ("--target", "--session", "--after", "--confirm", "--no-enter", "--editor", "--no-mouse", "--no-wrap"):
            assert word in r.stdout, f"{flag}: {word} missing from help"
        assert r.stderr == ""
    cargo = re.search(r'^version = "([^"]+)"', (REPO / "Cargo.toml").read_text(), re.M).group(1)
    for flag in ("--version", "-V"):
        r = run_plain(box, [str(box.sidecar), flag])
        assert (r.returncode, r.stdout.strip(), r.stderr) == (0, f"rex-composer {cargo}", ""), r
    assert box.calls() == [], "help and version never call rex"


@test
def cli_usage_errors_exit_2_and_touch_nothing(box):
    base = ["--target", "block:t", "--session", "session:s"]
    cases = {
        "no arguments": [],
        "missing --session": ["--target", "block:t"],
        "missing --target": ["--session", "session:s"],
        "unknown flag": base + ["--bogus"],
        "stray positional": base + ["extra"],
        "bad --after": base + ["--after", "sometimes"],
        "bad --confirm": base + ["--confirm", "maybe"],
        "bad --enter-delay-ms": base + ["--enter-delay-ms", "soon"],
        "negative --enter-delay-ms": base + ["--enter-delay-ms", "-1"],
        "--target without a value": ["--session", "session:s", "--target"],
    }
    for name, args in cases.items():
        r = run_plain(box, [str(box.sidecar), *args])
        assert r.returncode == 2, f"{name}: exit {r.returncode}\n{r.stderr}"
        assert r.stdout == "" and r.stderr.startswith("error: ") and "--help" in r.stderr, f"{name}: {r.stderr}"
        assert "\x1b" not in r.stderr, f"{name}: escape codes in a piped error"
    assert box.calls() == [], "usage errors never call rex"
    assert not box.history.parent.exists(), "usage errors create no data directory"


@test
def cli_refuses_its_own_pane_a_composer_target_and_a_missing_editor(box):
    # Each refusal holds its message on screen for a few seconds, so run them together.
    (box.rexdir / "composer.json").write_text(
        json.dumps({"foreground": {"pid": 5, "name": "rex-composer", "cwd": "/"}, "home": "/home/u"})
    )
    other = Box(box.root / "composer-target", box.sidecar)
    (other.rexdir / "process.json").write_bytes((box.rexdir / "composer.json").read_bytes())
    runs = {
        "own pane": (box, box.argv(), {"REX_BLOCK": "block:target"}, "own pane"),
        "missing editor": (box, box.argv(editor="no-such-editor-xyz"), {"REX_BLOCK": "block:me"}, "not found"),
        "composer target": (other, other.argv(), {"REX_BLOCK": "block:me2"}, "another rex-composer"),
    }
    procs = {
        name: subprocess.Popen(
            argv,
            env={**b.env, **env},
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            start_new_session=True,
            text=True,
        )
        for name, (b, argv, env, _) in runs.items()
    }
    results = {name: (p, *p.communicate(timeout=90)) for name, p in procs.items()}
    for name, (p, out, err) in results.items():
        b, _, _, want = runs[name]
        assert p.returncode == 1, f"{name}: exit {p.returncode}\n{err}"
        assert want in err and err.startswith("rex-composer: "), f"{name}: {err!r}"
        assert out == "" and "panicked" not in err, f"{name}: {out!r} {err!r}"
        assert b.writes() == [], f"{name}: reached the target: {b.writes()}"
        active = b.history.parent / "active"
        left = sorted(p.name for p in active.iterdir()) if active.is_dir() else []
        assert left == [], f"{name}: left a stale active-composer marker behind: {left}"


@test
def cli_without_a_terminal_fails_cleanly(box):
    r = run_plain(box, box.argv())
    assert r.returncode == 1, f"exit {r.returncode}\nstdout={r.stdout!r}\nstderr={r.stderr!r}"
    assert "panicked" not in r.stderr and "RUST_BACKTRACE" not in r.stderr, r.stderr
    assert "terminal" in r.stderr.lower(), r.stderr
    assert "\x1b" not in r.stdout, f"wrote terminal control codes into a pipe: {r.stdout!r}"
    assert box.writes() == []
    assert box.drafts() == []


@test
def cli_external_editor_delivers_without_a_terminal(box):
    ed = box.bin / "fake-editor"
    ed.write_text("#!/bin/sh\nprintf 'echo one\\r\\necho two\\n\\n' > \"$1\"\n")
    ed.chmod(0o755)
    r = run_plain(box, box.argv(editor=str(ed)))
    assert r.returncode == 0, r
    assert box.writes() == ["paste:echo one\necho two", "enter", "focus"], box.writes()
    assert box.history_texts() == ["echo one\necho two"]
    assert box.drafts() == [], "a delivered draft is removed"

    quit_ed = box.bin / "quit-editor"
    quit_ed.write_text("#!/bin/sh\nexit 3\n")
    quit_ed.chmod(0o755)
    r = run_plain(box, box.argv(editor=str(quit_ed)))
    assert r.returncode == 0, r
    assert box.writes() == ["paste:echo one\necho two", "enter", "focus", "focus"], "a cancelled edit only refocuses"


# ---- the TUI on a real pty -----------------------------------------------------


@test
def send_closes_restores_the_terminal_and_records_history(box):
    t = Term(box, box.argv())
    try:
        t.ready()
        t.see("bash [shell]")
        t.see("~/Code/demo")
        assert MOUSE in t.screen.modes, "mouse capture is on by default"
        assert ALT_SCREEN in t.screen.modes
        t.type("echo hi", settle="echo hi")
        t.send(ENTER)
        assert t.exit() == 0
        assert box.writes() == ["paste:echo hi", "enter", "focus"], box.writes()
        t.restored()
        assert box.history_texts() == ["echo hi"]
        assert box.drafts() == [], "a sent draft is not rescued"
    finally:
        t.close()


@test
def empty_enter_sends_nothing_and_esc_quits(box):
    t = Term(box, box.argv())
    try:
        t.ready()
        t.send(ENTER)
        t.see("Nothing to send")
        t.type("   ")
        t.send(ENTER)
        t.see("Nothing to send")
        t.send(CTRL_O)
        t.alive()
        assert box.writes() == []
        # Whitespace is not a draft worth asking about.
        t.send(ESC)
        assert t.exit() == 0
        assert box.writes() == ["focus"]
        t.restored()
        assert box.drafts() == []
    finally:
        t.close()


@test
def draft_needs_two_escapes_and_ctrl_c_behaves_the_same(box):
    for key in (ESC, CTRL_C):
        t = Term(box, box.argv())
        try:
            t.ready()
            t.type("keep me", settle="keep me")
            t.send(key)
            t.see("press Esc again")
            t.alive()
            t.type("x", settle="keep mex")
            t.gone("press Esc again")
            t.send(key)
            t.see("press Esc again")
            t.send(key)
            assert t.exit() == 0, key
            t.restored()
            assert "paste:keep mex" not in box.writes()
            assert box.drafts() == [], "a discarded draft is not rescued"
        finally:
            t.close()


@test
def unicode_editing_reaches_the_target_intact(box):
    t = Term(box, box.argv())
    try:
        t.ready()
        # Wide, combining and joined characters, typed as a terminal would send them.
        t.type("日本語", settle="日本語")
        t.send(BACKSPACE)
        t.gone("日本語")
        t.type("é👍", settle="👍")
        t.send(LEFT + LEFT + DELETE)
        t.gone("é")
        t.send(HOME)
        t.type("x", settle="x日本")
        t.send(END)
        t.type("z", settle="👍z")
        t.send(ENTER)
        assert t.exit() == 0
        assert box.writes()[0] == "paste:x日本👍z", box.writes()
        t.restored()
    finally:
        t.close()


@test
def bracketed_paste_keeps_tabs_and_normalizes_crlf(box):
    t = Term(box, box.argv("--after", "stay"))
    try:
        t.ready()
        t.send(paste_bytes("if true; then\r\n\techo a\rfi\r\n"))
        t.see("echo a")
        t.see("fi")
        t.send(ENTER)
        t.see("Sent 3 line(s)")
        assert box.writes() == ["paste:if true; then\n\techo a\nfi", "enter"], box.writes()
        # Control bytes in a paste never reach a shell silently.
        t.send(paste_bytes("ls\x07 -la"))
        t.see("ls")
        t.send(ENTER)
        t.see("confirm")
        t.see("control character")
        t.send("y")
        t.see("Sent 1 line(s)")
        assert box.writes()[2:] == ["paste:ls -la", "enter"], box.writes()
        t.send(ESC)
        assert t.exit() == 0
        t.restored()
    finally:
        t.close()


@test
def newline_keys_and_send_without_enter(box):
    t = Term(box, box.argv("--after", "stay"))
    try:
        t.ready()
        t.type("a", settle="a")
        t.send(CTRL_J)
        t.type("b", settle="b")
        t.send(ESC + ENTER)  # Alt+Enter
        t.type("c", settle="c")
        t.send(CTRL_O)
        t.see("Sent 3 line(s)")
        assert box.writes() == ["paste:a\nb\nc"], box.writes()
        t.send(ESC)
        assert t.exit() == 0
        t.restored()
    finally:
        t.close()


@test
def stay_mode_sends_repeatedly_and_up_recalls(box):
    t = Term(box, box.argv("--after", "stay"))
    try:
        t.ready()
        t.type("first", settle="first")
        t.send(ENTER)
        t.see("Sent 1 line(s)")
        t.type("second", settle="second")
        t.send(ENTER)
        t.wait("two sends", lambda: box.writes().count("enter") == 2)
        assert box.writes() == ["paste:first", "enter", "paste:second", "enter"], box.writes()
        # A dirty draft survives a trip through history.
        t.type("draft", settle="draft")
        t.send(UP)
        t.see("second")
        t.send(UP)
        t.see("first")
        t.send(DOWN)
        t.see("second")
        t.send(DOWN)
        t.see("draft")
        t.send(ENTER)
        t.wait("third send", lambda: box.writes().count("enter") == 3)
        assert box.writes()[-2:] == ["paste:draft", "enter"], box.writes()
        t.send(ESC)
        assert t.exit() == 0
        t.restored()
        assert box.history_texts() == ["first", "second", "draft"]
    finally:
        t.close()


@test
def history_search_loads_but_never_sends(box):
    box.history.parent.mkdir(parents=True)
    box.history.write_text(
        "".join(json.dumps({"v": 1, "ts": 1790000000.0 + i, "text": x}) + "\n" for i, x in enumerate(["cargo build", "git status"]))
    )
    t = Term(box, box.argv())
    try:
        t.ready()
        t.send(CTRL_R)
        t.see("history: 2 of 2")
        t.type("carg")
        t.see("history: 1 of 2")
        t.send(ENTER)
        t.see("compose")
        t.see("cargo build")
        assert box.writes() == [], "loading from history never sends"
        t.send(CTRL_R)
        t.see("history:")
        t.send(ESC)
        t.see("compose")
        t.send(ENTER)
        assert t.exit() == 0
        assert box.writes() == ["paste:cargo build", "enter", "focus"], box.writes()
        t.restored()
    finally:
        t.close()


@test
def risky_target_asks_and_enter_does_not_confirm(box):
    box.target("process_sleep.json")
    t = Term(box, box.argv())
    try:
        t.ready()
        t.see("[running]")
        t.type("rm -rf x", settle="rm -rf x")
        t.send(ENTER)
        t.see("confirm")
        t.send(ENTER + ENTER)
        t.alive()
        assert box.writes() == [], "Enter must not approve a risky send"
        t.send("n")
        t.gone("y: send")
        t.send(ENTER)
        t.see("y: send")
        t.send("y")
        assert t.exit() == 0
        assert box.writes() == ["paste:rm -rf x", "enter", "focus"], box.writes()
        t.restored()
        assert box.history_texts() == [], "sends to an unknown program are not recorded"
    finally:
        t.close()


@test
def failed_paste_keeps_the_draft_and_a_retry_sends_once(box):
    box.flag("fail-paste")
    t = Term(box, box.argv())
    try:
        t.ready()
        t.type("important", settle="important")
        t.send(ENTER)
        t.see("Send failed, draft kept")
        t.see("important")
        t.alive()
        assert box.writes() == [] and box.writes("fail") == ["paste:important"], box.calls("fail")
        box.flag("fail-paste", False)
        t.send(ENTER)
        assert t.exit() == 0
        assert box.writes() == ["paste:important", "enter", "focus"], box.writes()
        t.restored()
    finally:
        t.close()


@test
def failed_enter_offers_enter_only(box):
    box.flag("fail-enter")
    t = Term(box, box.argv())
    try:
        t.ready()
        t.type("once", settle="once")
        t.send(ENTER)
        t.see("Enter failed")
        t.send(ENTER)
        t.see("Enter failed again")
        box.flag("fail-enter", False)
        t.send(ENTER)
        assert t.exit() == 0
        assert box.writes() == ["paste:once", "enter", "focus"], f"pasted more than once: {box.writes()}"
        assert box.writes("fail") == ["enter", "enter"], box.writes("fail")
        t.restored()
        assert box.drafts() == [], "text already in the target is not rescued"
    finally:
        t.close()


@test
def unreachable_target_at_start_still_opens_and_asks(box):
    box.flag("fail-process")
    t = Term(box, box.argv())
    try:
        t.ready()
        t.see("[unknown]")
        t.type("hello", settle="hello")
        t.send(ENTER)
        t.see("Target unreachable, draft kept")
        assert box.writes() == []
        t.send(ESC)
        t.see("press Esc again")
        t.send(ESC)
        assert t.exit() == 0
        t.restored()
    finally:
        t.close()


@test
def resizing_to_tiny_and_back_keeps_running(box):
    t = Term(box, box.argv(), rows=24, cols=80)
    try:
        t.ready()
        t.send(paste_bytes("line one\nline two 日本語\n\tthree"))
        t.see("three")
        for rows, cols in [(1, 1), (2, 2), (3, 5), (1, 200), (60, 1), (4, 16), (5, 20), (7, 30), (300, 300), (24, 80)]:
            t.resize(rows, cols)
            t.alive(0.3)
        # Modes change the layout too. Wait for search mode to render before
        # resizing so the resize exercises search layout (matching confirm
        # below) and SIGWINCH does not race CTRL_R in crossterm's mio poll.
        t.send(CTRL_R)
        t.see("history:")
        for rows, cols in [(1, 1), (3, 3), (2, 40), (24, 80)]:
            t.resize(rows, cols)
            t.alive(0.3)
        t.see("history:")
        t.send(ESC)
        t.see("compose")
        box.target("process_sleep.json")
        t.send(ENTER)
        t.see("confirm")
        for rows, cols in [(1, 1), (2, 9), (5, 12), (24, 80)]:
            t.resize(rows, cols)
            t.alive(0.3)
        t.send("y")
        assert t.exit() == 0
        assert box.writes() == ["paste:line one\nline two 日本語\n\tthree", "enter", "focus"], box.writes()
        t.restored()
    finally:
        t.close()


@test
def starts_in_a_tiny_pane(box):
    for rows, cols in [(1, 1), (2, 3), (3, 10)]:
        t = Term(box, box.argv(), rows=rows, cols=cols)
        try:
            t.wait("bracketed paste on", lambda: BRACKETED in t.screen.modes)
            t.type("ok")
            t.alive()
            t.send(ENTER)
            assert t.exit() == 0, (rows, cols)
            t.restored()
        finally:
            t.close()
    assert box.writes() == ["paste:ok", "enter", "focus"] * 3, box.writes()


@test
def zero_size_pane_does_not_kill_the_composer(box):
    t = Term(box, box.argv())
    try:
        t.ready()
        t.type("survive", settle="survive")
        t.resize(0, 0)
        t.alive(1.0)
        t.resize(24, 80)
        t.alive(0.5)
        t.send(ENTER)
        assert t.exit() == 0
        assert box.writes() == ["paste:survive", "enter", "focus"], box.writes()
        t.restored()
    finally:
        t.close()


@test
def mouse_click_drag_and_copy(box):
    def sgr(button, col, row, press=True):
        return f"\x1b[<{button};{col};{row}{'M' if press else 'm'}"

    t = Term(box, box.argv("--after", "stay"))
    try:
        t.ready()
        t.type("hello world", settle="hello world")
        # Text starts at row 3, column 2 (1-based): header, border, then text.
        t.send(sgr(0, 2, 3) + sgr(32, 7, 3) + sgr(0, 7, 3, press=False))
        t.send(CTRL_C)
        t.see("Copied 5 characters")
        clip = box.rexdir / "clipboard"
        t.wait("clipboard helper ran", lambda: clip.exists() and clip.read_text() == "hello")
        assert any(o == "52;c;" + base64.b64encode(b"hello").decode() for o in t.screen.osc), t.screen.osc
        # Clicks far outside the pane, and on the border, change nothing.
        t.send(sgr(0, 500, 500) + sgr(0, 500, 500, press=False) + sgr(0, 1, 2) + sgr(0, 1, 2, press=False))
        t.send(END)
        t.type("!", settle="hello world!")
        t.send(ESC)
        t.see("press Esc again")
        t.send(ESC)
        assert t.exit() == 0
        t.restored()
    finally:
        t.close()


@test
def no_mouse_leaves_capture_off(box):
    t = Term(box, box.argv("--no-mouse"))
    try:
        t.ready()
        t.alive(0.3)
        assert not (t.screen.modes & {1000, 1002, 1003, 1006}), t.screen.modes
        assert b"\x1b[?1000h" not in t.screen.raw
        t.send(ESC)
        assert t.exit() == 0
        t.restored()
    finally:
        t.close()


@test
def kitty_keyboard_flags_are_pushed_and_popped(box):
    t = Term(box, box.argv(), kitty=True)
    try:
        t.ready()
        t.wait("kitty flags pushed", lambda: t.screen.kitty == 1)
        t.type("a", settle="a")
        t.send("\x1b[13;2u")  # Shift+Enter
        t.type("b", settle="b")
        t.send("\x1b[13u")  # Enter
        assert t.exit() == 0
        assert box.writes() == ["paste:a\nb", "enter", "focus"], box.writes()
        assert t.screen.kitty_pushes == 1
        t.restored()
    finally:
        t.close()


@test
def keys_typed_before_the_editor_is_up_are_kept(box):
    # A terminal that never answers the keyboard-protocol query delays the first
    # frame; what the user types meanwhile must not be lost.
    t = Term(box, box.argv(), answers=False)
    try:
        t.send("early bird")
        # Not the tty's own echo of those keys: the alternate screen starts empty.
        t.ready()
        t.see("│early bird")
        assert t.screen.kitty == 0, "no kitty flags without an answer"
        t.send(ENTER)
        assert t.exit() == 0
        assert box.writes() == ["paste:early bird", "enter", "focus"], box.writes()
        t.restored()
    finally:
        t.close()


@test
def a_large_paste_arrives_whole(box):
    lines = [f"line {i:05d} 日本語 \tend" for i in range(4000)]
    text = "\n".join(lines)
    t = Term(box, box.argv())
    try:
        t.ready()
        data = paste_bytes(text.replace("\n", "\r"))
        for i in range(0, len(data), 4096):
            os.write(t.master, data[i : i + 4096])
            t.pump(0)
        t.see("line 03999")
        t.send(ENTER)
        assert t.exit() == 0
        assert box.writes() == ["paste:" + text, "enter", "focus"], "the paste was changed on its way through"
        assert box.history_texts() == [text]
        t.restored()
    finally:
        t.close()


@test
def no_enter_and_no_history_flags(box):
    t = Term(box, box.argv("--no-enter", "--no-history", "--after", "stay"))
    try:
        t.ready()
        t.type("paste only", settle="paste only")
        t.send(ENTER)
        t.see("Sent 1 line(s)")
        assert box.writes() == ["paste:paste only"], box.writes()
        t.type("and run", settle="and run")
        t.send(CTRL_O)
        t.wait("enter pressed", lambda: "enter" in box.writes())
        assert box.writes() == ["paste:paste only", "paste:and run", "enter"], box.writes()
        t.send(ESC)
        assert t.exit() == 0
        t.restored()
        assert not box.history.exists(), "--no-history writes no history file"
    finally:
        t.close()


def signal_case(box, sig):
    t = Term(box, box.argv(), env={"REX_BLOCK": "block:me"})
    try:
        t.ready()
        active = box.history.parent / "active"
        t.wait("active marker", lambda: active.is_dir() and [p.name for p in active.iterdir()] == ["block_me"])
        text = f"unsent {sig.name}"
        t.type(text, settle=text)
        t.alive(0.4)  # the loop stores the draft once per turn
        t.proc.send_signal(sig)
        code = t.exit()
        problems = []
        try:
            t.restored()
        except AssertionError as e:
            problems.append(str(e))
        if box.drafts() != [text]:
            problems.append(f"draft not saved exactly once: {box.drafts()}")
        if code != 128 + sig:
            problems.append(f"exit status {code}, not {128 + sig}")
        if list(active.iterdir()):
            problems.append("stale active-composer marker left behind")
        assert not problems, f"{sig.name}: " + "; ".join(problems)
        assert box.writes() == [], box.writes()
    finally:
        t.close()


@test
def sigterm_saves_the_draft_and_restores_the_terminal(box):
    signal_case(box, signal.SIGTERM)


@test
def sighup_saves_the_draft_and_restores_the_terminal(box):
    signal_case(box, signal.SIGHUP)


@test
def sigint_saves_the_draft_and_restores_the_terminal(box):
    signal_case(box, signal.SIGINT)


@test
def stdout_that_is_not_a_terminal_is_refused(box):
    out = box.root / "stdout.txt"
    with open(out, "wb") as f:
        t = Term(box, box.argv(), stdout=f)
        try:
            # Without the refusal it sits in raw mode drawing into the file.
            code = t.exit(timeout=10)
            assert code == 1, f"exit {code}"
            assert "terminal" in t.screen.text().lower(), t.screen.text()
            assert "panicked" not in t.screen.text()
            t.restored()
        finally:
            t.close()
    assert out.read_bytes() == b"", f"drew into a file: {out.read_bytes()[:80]!r}"
    assert box.writes() == []


@test
def no_terminal_to_read_keys_from_is_an_error_not_a_panic(box):
    # stdout is a terminal, but stdin is not and the process has no controlling terminal.
    t = Term(box, box.argv(), stdin=subprocess.DEVNULL)
    try:
        code = t.exit(timeout=10)
        text = t.screen.text()
        assert code == 1, f"exit {code}\n{text}"
        assert "could not take over the terminal" in text and "panicked" not in text, text
        t.restored()
    finally:
        t.close()
    assert box.writes() == []


@test
def closing_the_terminal_ends_the_process_and_saves_the_draft(box):
    t = Term(box, box.argv(), env={"REX_BLOCK": "block:me"})
    try:
        t.ready()
        t.type("pane closed", settle="pane closed")
        t.alive(0.4)
        os.close(t.master)
        t.master = None
        end = time.monotonic() + WAIT
        while t.proc.poll() is None and time.monotonic() < end:
            time.sleep(0.05)
        assert t.proc.poll() is not None, "still running after its terminal went away"
        assert box.drafts() == ["pane closed"], box.drafts()
        active = box.history.parent / "active"
        assert not active.is_dir() or list(active.iterdir()) == [], "stale active marker after the pane closed"
    finally:
        t.close()


@test
def a_draft_saved_by_a_closed_pane_is_restored_in_the_next_composer(box):
    t = Term(box, box.argv())
    try:
        t.ready()
        t.type("lost and found", settle="lost and found")
        t.alive(0.4)
        os.close(t.master)
        t.master = None
        t.wait("the draft on disk", lambda: box.drafts() == ["lost and found"])
    finally:
        t.close()
    t = Term(box, box.argv())
    try:
        t.ready()
        t.see("Ctrl+G shows saved drafts")
        t.send(CTRL_G)
        t.see("saved drafts: 1 of 1")
        t.send(ENTER)
        t.see("Draft restored")
        t.see("lost and found")
        assert box.drafts() == [], "a restored draft lives in the editor, not on disk"
        assert box.writes() == [], "restoring never sends"
        t.send(ENTER)
        assert t.exit() == 0
        assert box.writes() == ["paste:lost and found", "enter", "focus"], box.writes()
        assert box.drafts() == []
    finally:
        t.close()


@test
def closing_the_pane_during_an_external_edit_keeps_only_saved_text(box):
    ed = box.bin / "slow-editor"
    ed.write_text(
        "#!/bin/sh\n"
        'if [ -e "$FAKE_REX_DIR/save-first" ]; then printf "half written" > "$1"; fi\n'
        'echo up > "$FAKE_REX_DIR/editor-up"\n'
        "exec sleep 60\n"
    )
    ed.chmod(0o755)
    up = box.rexdir / "editor-up"
    active = box.history.parent / "active"
    for saved, sig in ((False, None), (True, None), (False, signal.SIGTERM)):
        box.flag("save-first", saved)
        t = Term(box, box.argv(editor=str(ed)), env={"REX_BLOCK": "block:me"})
        try:
            t.wait("editor started", up.exists)
            assert [p.name for p in active.iterdir()] == ["block_me"]
            if sig is None:
                os.close(t.master)
                t.master = None
            else:
                t.proc.send_signal(sig)
            end = time.monotonic() + WAIT
            while t.proc.poll() is None and time.monotonic() < end:
                time.sleep(0.05)
            assert t.proc.poll() is not None, "still running after its terminal went away"
            assert list(active.iterdir()) == [], f"stale active marker (saved={saved}, sig={sig})"
            want = ["half written"] if saved else []
            assert box.drafts() == want, f"drafts after the pane closed (saved={saved}, sig={sig}): {box.drafts()}"
            assert box.writes() == []
        finally:
            t.close()
            up.unlink(missing_ok=True)
            d = box.cache / "rex-composer" / "drafts"
            for f in d.iterdir() if d.is_dir() else []:
                f.unlink()


@test
def ctrl_c_in_an_external_editor_reaches_only_the_editor(box):
    # Vim and vi leave ISIG on, so Ctrl+C (and Ctrl+backslash) signals the whole
    # foreground process group, which the sidecar shares with its editor.
    ed = box.bin / "vi-like"
    ed.write_text(
        "#!/bin/sh\n"
        "trap 'echo int >> \"$FAKE_REX_DIR/signals\"' INT\n"
        "trap 'echo quit >> \"$FAKE_REX_DIR/signals\"' QUIT\n"
        'echo up > "$FAKE_REX_DIR/editor-up"\n'
        'until [ -e "$FAKE_REX_DIR/finish" ]; do sleep 0.1; done\n'
        'printf "kept typing" > "$1"\n'
    )
    ed.chmod(0o755)
    signals = box.rexdir / "signals"
    t = Term(box, box.argv(editor=str(ed)), env={"REX_BLOCK": "block:me"})
    try:
        t.wait("editor started", (box.rexdir / "editor-up").exists)
        for key, name in ((CTRL_C, "int"), ("\x1c", "quit")):
            t.send(key)
            t.wait(f"SIG{name.upper()} at the editor", lambda: signals.exists() and name in signals.read_text())
            t.alive()
        box.flag("finish")
        assert t.exit() == 0
        assert box.writes() == ["paste:kept typing", "enter", "focus"], box.writes()
        assert box.drafts() == []
        assert list((box.history.parent / "active").iterdir()) == []
    finally:
        t.close()


@test
def ctrl_c_at_the_external_send_prompt_declines_and_keeps_the_draft(box):
    box.target("process_sleep.json")
    ed = box.bin / "quick-editor"
    ed.write_text('#!/bin/sh\nprintf "risky" > "$1"\n')
    ed.chmod(0o755)
    t = Term(box, box.argv(editor=str(ed)), env={"REX_BLOCK": "block:me"})
    try:
        t.see("Send anyway?")
        t.send(CTRL_C)
        t.see("draft saved to")
        # The pane closes with the process, so the notice stays up; Ctrl+C again skips it.
        t.send(CTRL_C)
        assert t.exit(timeout=4) == 128 + signal.SIGINT
        assert box.writes() == ["focus"], box.writes()
        assert box.drafts() == ["risky"]
        assert list((box.history.parent / "active").iterdir()) == []
    finally:
        t.close()


@test
def keys_typed_ahead_do_not_answer_the_confirmation(box):
    box.target("process_sleep.json")
    t = Term(box, box.argv())
    try:
        t.ready()
        t.type("rm -rf x", settle="rm -rf x")
        t.send(ENTER + "yes")  # typed before the question was on screen
        t.see("confirm")
        t.alive()
        assert box.writes() == [], f"approved by a key typed before the question: {box.writes()}"
        t.send("y")
        assert t.exit() == 0
        assert box.writes() == ["paste:rm -rf x", "enter", "focus"], box.writes()
    finally:
        t.close()


@test
def keys_typed_ahead_do_not_answer_the_external_send_prompt(box):
    box.target("process_sleep.json")
    opened, go = box.root / "editor-opened", box.root / "editor-go"
    ed = box.bin / "slow-editor"
    ed.write_text(
        f'#!/bin/sh\nprintf "risky" > "$1"\n: > "{opened}"\nwhile [ ! -e "{go}" ]; do sleep 0.05; done\n'
    )
    ed.chmod(0o755)
    t = Term(box, box.argv(editor=str(ed)), env={"REX_BLOCK": "block:me"})
    try:
        t.wait("the editor to open", opened.exists)
        t.send("y\r")  # typed before there was a question to answer
        go.touch()
        t.see("Send anyway?")
        t.alive()
        assert box.writes() == [], f"approved by a line typed before the question: {box.writes()}"
        t.send("y\r")
        assert t.exit() == 0
        assert box.writes() == ["paste:risky", "enter", "focus"], box.writes()
    finally:
        t.close()


@test
def pty_hangup_during_probe_and_event_loop_exits_promptly_without_spinning(box):
    # Closing the PTY master without SIGHUP (start_new_session=True) used to leave
    # rex-composer spinning at ~100% CPU inside crossterm's poll loop (#57).
    for delay in (0.08, 0.5):
        master, slave = pty.openpty()
        proc = subprocess.Popen(
            [*box.argv(editor="builtin"), "--after", "stay"],
            stdin=slave, stdout=slave, stderr=slave, env=box.env,
            start_new_session=True, cwd=box.root,
        )
        os.close(slave)
        try:
            time.sleep(delay)
            assert proc.poll() is None, f"exited before master close (delay={delay})"
            os.close(master)
            master = None
            rc = proc.wait(timeout=2.0)
            assert rc == 0, f"expected clean exit on PTY hangup (delay={delay}), got {rc}"
        finally:
            if master is not None:
                os.close(master)
            if proc.poll() is None:
                proc.kill()
                proc.wait()


@test
def sigterm_exits_promptly_with_143(box):
    master, slave = pty.openpty()
    proc = subprocess.Popen(
        [*box.argv(editor="builtin"), "--after", "stay"],
        stdin=slave, stdout=slave, stderr=slave, env=box.env,
        start_new_session=True, cwd=box.root,
    )
    os.close(slave)
    try:
        time.sleep(0.5)
        assert proc.poll() is None, "should still be running before SIGTERM"
        proc.send_signal(signal.SIGTERM)
        rc = proc.wait(timeout=2.0)
        assert rc == 143, f"expected 143 (128+SIGTERM), got {rc}"
    finally:
        os.close(master)
        if proc.poll() is None:
            proc.kill()
            proc.wait()


def main():
    sidecar = find_sidecar()
    wanted = sys.argv[1:]
    scratch = Path(os.environ.get("TMPDIR") or (Path.home() / ".cache/rex-composer/tmp"))
    scratch.mkdir(parents=True, exist_ok=True)
    failed = []
    with tempfile.TemporaryDirectory(prefix="tui-e2e-", dir=scratch) as tmp:
        for i, fn in enumerate(TESTS):
            if wanted and not any(w in fn.__name__ for w in wanted):
                continue
            box = Box(Path(tmp) / f"{i:02d}", sidecar)
            start = time.monotonic()
            try:
                fn(box)
                print(f"ok    {fn.__name__} ({time.monotonic() - start:.1f}s)", flush=True)
            except Exception:
                failed.append(fn.__name__)
                print(f"FAIL  {fn.__name__} ({time.monotonic() - start:.1f}s)", flush=True)
                traceback.print_exc()
    if failed:
        print(f"TUI_PTY_E2E_FAILED: {', '.join(failed)}")
        return 1
    print(f"TUI_PTY_E2E_OK ({sidecar})")
    return 0


if __name__ == "__main__":
    sys.exit(main())
