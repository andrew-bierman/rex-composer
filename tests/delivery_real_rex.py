#!/usr/bin/env python3
"""Delivery against a private Rex server: what bytes really reach the target.

    python3 -I tests/delivery_real_rex.py

Starts a disposable server through tests/isolated-rex.py (own socket, isolated
home, restore and Tailscale off) and runs the built sidecar in external-editor
mode as a plain child process, so no terminal and no attached client are needed.
The sidecar reaches the server only through the socket-pinned `rex` shim.

Each case writes a draft with a scripted "editor", lets the sidecar deliver it to
a pane, and reads back the exact bytes from tests/smoke/claude (a recorder) or
the shell's screen. Covered: text that looks like flags or shell syntax, control
bytes, a large draft, a draft past the server's request limit, a script waiting
on `read`, a target without bracketed paste, a declined confirmation, a target
block that has closed, and a session that does not exist.

The sidecar binary comes from REX_COMPOSER_BIN, else target/release or
target/debug. Verified on Linux with Rex 1.0.1 (API 31).
"""

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parent.parent
RECORDER = ROOT / "tests/smoke/claude"
# A refusal keeps its message up for six seconds before the sidecar exits.
SIDECAR_LIMIT = 60

failures = []


def check(name, ok, detail=""):
    print(f"{'PASS' if ok else 'FAIL'}  {name}" + (f": {detail}" if detail and not ok else ""), flush=True)
    if not ok:
        failures.append(name)


def find_sidecar():
    override = os.environ.get("REX_COMPOSER_BIN")
    candidates = [Path(override)] if override else [ROOT / "target/release/rex-composer", ROOT / "target/debug/rex-composer"]
    for candidate in candidates:
        if candidate.is_file():
            return candidate.resolve()
    raise SystemExit("Build Composer or set REX_COMPOSER_BIN to the executable sidecar")


def rex(*args, stdin=None, check_status=True):
    result = subprocess.run(["rex", *args], input=stdin, capture_output=True, text=True, timeout=20)
    if check_status and result.returncode != 0:
        raise RuntimeError(f"rex {' '.join(args)}: {result.stderr.strip()}")
    return result


class Fixture:
    def __init__(self, sidecar):
        self.sidecar = sidecar
        self.home = Path(os.environ["HOME"])
        self.work = self.home / "dlv"
        self.work.mkdir()
        self.drafts_dir = Path(os.environ["XDG_CACHE_HOME"]) / "rex-composer/drafts"
        self.editor = self.work / "ed"
        self.editor.write_text('#!/bin/sh\ncat "$DRAFT_SOURCE" > "$1"\n')
        self.editor.chmod(0o755)
        created = json.loads(rex("session", "new", "rex-composer-delivery", "--shell", "none", "--json",
                                 "--", "bash", "--norc", "--noprofile").stdout)
        self.session = created["session_id"]
        self.origin = self.blocks()[0]

    def blocks(self):
        view = json.loads(rex("api", "call", "session.view", json.dumps({"session_id": self.session})).stdout)
        return [b["block_id"] for w in view["windows"] for layer in w["layers"] for b in layer["blocks"]]

    def screen(self, block=None):
        return rex("capture", "-s", self.session, "-b", block or self.origin, "--trim").stdout

    def wait_screen(self, text, block=None, limit=10):
        deadline = time.monotonic() + limit
        while time.monotonic() < deadline:
            if text in self.screen(block):
                return True
            time.sleep(0.2)
        return False

    def type_line(self, text, block=None):
        rex("send", "-s", self.session, "-b", block or self.origin, text)
        rex("send-key", "-s", self.session, "-b", block or self.origin, "enter")

    def compose(self, draft, *args, answer=b"", target=None, session=None):
        """Run the sidecar on `draft`. Returns (exit code, stderr, kept drafts)."""
        shutil.rmtree(self.drafts_dir, ignore_errors=True)
        source = self.work / "draft-source"
        source.write_bytes(draft)
        env = dict(os.environ)
        # The sidecar checks REX_BIN_DIR before PATH; both name the pinned shim.
        env.update(REX_BIN_DIR=str(self.home / "bin"), DRAFT_SOURCE=str(source))
        done = subprocess.run(
            [str(self.sidecar), "--target", target or self.origin, "--session", session or self.session,
             "--editor", str(self.editor), "--history-file", str(self.work / "history.jsonl"),
             "--ledger-dir", str(self.work / "ledger"), "--no-shell-history", "--agent", "python", "--agent", "python3",
             *args],
            input=answer, env=env, cwd=self.work, capture_output=True, timeout=SIDECAR_LIMIT,
        )
        kept = [p.read_bytes() for p in sorted(self.drafts_dir.glob("*"))] if self.drafts_dir.is_dir() else []
        return done.returncode, done.stderr.decode(errors="replace"), kept


class Recorder:
    """tests/smoke/claude in the origin pane, logging every byte it reads."""

    def __init__(self, fx, name, paste):
        self.fx = fx
        self.log = fx.work / f"{name}.log"
        self.log.write_text("")
        # argv0 `claude` is what makes the sidecar treat it as an agent on Linux.
        fx.type_line(f"FAKE_AGENT_LOG='{self.log}' FAKE_AGENT_PASTE={paste} bash -c 'exec -a claude python3 -I {RECORDER}'")
        if not fx.wait_screen(f"FAKE-AGENT-READY {paste}"):
            raise RuntimeError(f"recorder did not start: {fx.screen()}")
        self.seen = 0

    def data(self):
        lines = self.log.read_text().splitlines(keepends=True)
        return b"".join(bytes.fromhex(json.loads(line)["hex"]) for line in lines if line.endswith("\n"))

    def next(self, marker):
        """Bytes received since the last call, up to a marker written behind them."""
        write = {"data": marker}
        rex("block", "call", "-s", self.fx.session, "-b", self.fx.origin, "write", json.dumps(write))
        deadline = time.monotonic() + 15
        while time.monotonic() < deadline:
            fresh = self.data()[self.seen:]
            if fresh.endswith(marker.encode()):
                self.seen += len(fresh)
                return fresh[: -len(marker)]
            time.sleep(0.05)
        raise RuntimeError(f"recorder never saw {marker}: {self.data()[self.seen:][-200:]!r}")

    def stop(self):
        rex("send-key", "-s", self.fx.session, "-b", self.fx.origin, "ctrl+d")
        if not self.fx.wait_screen("$", limit=5):
            raise RuntimeError("recorder did not exit")
        time.sleep(0.3)


def shell_cases(fx):
    # A shell prompt has bracketed paste on (bash 5.1+), so nothing is asked.
    code, err, kept = fx.compose(b'echo delivery-ok -- --help "$((6*7))" \'$HOME\'\n')
    check("shell: single line runs once, flag-like words are plain text",
          code == 0 and fx.wait_screen("delivery-ok -- --help 42 $HOME"), err + fx.screen())
    check("shell: a delivered draft is not kept", kept == [], str(kept))
    code, err, _ = fx.compose(b"echo first-$((1+1))\necho second-$((2+2))\n")
    check("shell: multi-line paste runs every line",
          code == 0 and fx.wait_screen("first-2") and fx.wait_screen("second-4"), err + fx.screen())
    code, err, _ = fx.compose(b"echo not-run-yet-$((3+3))\n", "--no-enter")
    time.sleep(0.5)
    screen = fx.screen()
    check("shell: --no-enter leaves the text at the prompt", code == 0 and "not-run-yet-$((3+3))" in screen
          and "not-run-yet-6" not in screen, err + screen)
    rex("send-key", "-s", fx.session, "-b", fx.origin, "ctrl+c")


def script_cases(fx):
    # Rex 1.0.1 reports no `script` for `sh ask.sh`: the foreground is a plain
    # `bash`, like a prompt, and one line plus Enter would answer the question.
    script = fx.work / "ask.sh"
    script.write_text('printf "Really delete? "\nread -r answer\necho "ANSWER=[$answer]"\n')
    fx.type_line(f"sh {script}")
    if not fx.wait_screen("Really delete?"):
        raise RuntimeError(f"script did not start: {fx.screen()}")
    code, err, kept = fx.compose(b"y\n", answer=b"n\n")
    time.sleep(0.5)
    check("script reading input: one line is not sent without asking",
          "Send anyway?" in err and "ANSWER=" not in fx.screen() and kept == [b"y\n"], err + fx.screen())
    code, err, _ = fx.compose(b"y\n", answer=b"y\n")
    check("script reading input: a confirmed line arrives", code == 0 and fx.wait_screen("ANSWER=[y]"), err + fx.screen())

    # A shell the user started by hand is a prompt like any other.
    fx.type_line("bash --norc --noprofile")
    time.sleep(1)
    code, err, _ = fx.compose(b"echo nested-$((5+5))\n")
    check("nested interactive shell: still a prompt, no question",
          code == 0 and "Send anyway?" not in err and fx.wait_screen("nested-10"), err + fx.screen())
    fx.type_line("exit")
    time.sleep(0.5)


def bracketed_cases(fx):
    rec = Recorder(fx, "on", "on")
    text = "--help -s x\n-b '$(id)' `id` \"q\" \\ \u00e9\U0001f600\ttab\n{\"session_id\":\"x\"}"
    code, err, kept = fx.compose(text.encode() + b"\n\n")
    got = rec.next("MARK-A")
    check("agent: one bracketed paste of the exact text, then Enter, no question",
          code == 0 and got == b"\x1b[200~" + text.encode() + b"\x1b[201~\r" and kept == [], f"{err} {got!r}")

    code, err, _ = fx.compose(b"a\x1b[201~b\x00\x07\nc\x7f\n", "--confirm", "never")
    got = rec.next("MARK-B")
    check("agent: control bytes are gone, so the paste cannot end early",
          code == 0 and got == b"\x1b[200~a[201~b\nc\x1b[201~\r", f"{err} {got!r}")

    big = "".join(f"line {i} of a long prompt\n" for i in range(12000)).encode()
    code, err, _ = fx.compose(big, "--no-enter")
    got = rec.next("MARK-C")
    check(f"agent: a {len(big) // 1024} KiB draft arrives whole in one paste",
          code == 0 and got == b"\x1b[200~" + big.rstrip() + b"\x1b[201~", f"{err} {len(got)} bytes")

    huge = b"x" * (2 << 20)
    code, err, kept = fx.compose(huge)
    got = rec.next("MARK-D")
    check("agent: a draft past the server's request limit fails whole and is kept",
          code == 1 and "too large" in err and "draft saved to" in err and kept == [huge] and got == b"",
          f"{code} {err[-300:]} {len(got)} bytes")

    code, err, kept = fx.compose(b"echo lost\n", session="session:00000000-0000-7000-8000-000000000000")
    got = rec.next("MARK-E")
    check("a session that does not exist: error, draft kept, nothing written",
          code == 1 and "not found" in err and kept == [b"echo lost\n"] and got == b"", f"{code} {err} {got!r}")

    # A stale target: the pane the composer was opened for has closed.
    before = set(fx.blocks())
    rex("split", "-s", fx.session, "-b", fx.origin, "--focus=false", "--", "bash", "--norc", "--noprofile")
    closed = (set(fx.blocks()) - before).pop()
    rex("block", "close", "-s", fx.session, closed)
    deadline = time.monotonic() + 5
    while closed in fx.blocks() and time.monotonic() < deadline:
        time.sleep(0.1)
    code, err, kept = fx.compose(b"echo stale\n", target=closed)
    got = rec.next("MARK-F")
    check("a closed target: error names the block, draft kept, no Enter lands in the focused pane",
          closed not in fx.blocks() and code == 1 and "not found" in err and kept == [b"echo stale\n"] and got == b"",
          f"{code} {err} {got!r}")
    rec.stop()


def unbracketed_cases(fx):
    rec = Recorder(fx, "off", "off")
    code, err, kept = fx.compose(b"one\ntwo\n", answer=b"n\n")
    got = rec.next("MARK-G")
    check("bracketed paste off: multi-line asks, and declining writes nothing",
          "every newline will run as Enter" in err and kept == [b"one\ntwo\n"] and got == b"", f"{err} {got!r}")
    code, err, kept = fx.compose(b"one\ntwo\n", answer=b"")
    got = rec.next("MARK-H")
    check("bracketed paste off: no answer is not a yes", kept == [b"one\ntwo\n"] and got == b"", f"{err} {got!r}")
    code, err, kept = fx.compose(b"one\ntwo\n", answer=b"y\n")
    got = rec.next("MARK-I")
    check("bracketed paste off: confirmed text arrives raw, newlines as CR, then Enter",
          code == 0 and got == b"one\rtwo\r" and kept == [], f"{err} {got!r}")
    rec.stop()


def fixture(sidecar):
    home = Path(os.environ.get("HOME", ""))
    if (
        os.environ.get("REX_TEST_SOCKET") != str(home / "rex.sock")
        or not (home / "rex.sock").is_socket()
        or shutil.which("rex") != str(home / "bin/rex")
        or any(name in os.environ for name in ("REX_BLOCK", "REX_SESSION", "REX_BIN_DIR"))
    ):
        raise SystemExit("Missing isolated Rex fixture")
    fx = Fixture(Path(sidecar))
    try:
        shell_cases(fx)
        script_cases(fx)
        bracketed_cases(fx)
        unbracketed_cases(fx)
    finally:
        rex("session", "kill", fx.session, check_status=False)
    print(f"\npassed={'all' if not failures else 'no'} failed={len(failures)}")
    return 1 if failures else 0


if __name__ == "__main__":
    if sys.argv[1:2] == ["--fixture"]:
        raise SystemExit(fixture(sys.argv[2]))
    os.execvp(sys.executable, [
        sys.executable, "-I", str(ROOT / "tests/isolated-rex.py"),
        sys.executable, "-I", str(Path(__file__).resolve()), "--fixture", str(find_sidecar()),
    ])
