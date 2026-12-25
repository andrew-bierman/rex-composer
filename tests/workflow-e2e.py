#!/usr/bin/env python3
"""Drive the repo's own init.lua through a real, disposable Rex server.

    REX_COMPOSER_BIN=target/debug/rex-composer python3 -I tests/workflow-e2e.py

The server loads init.lua itself, so this covers what `rex do FILE` cannot:
the action a user's keybinding would call, and which pane it aims at when the
focus is somewhere else. No client is attached.
"""

import fcntl
import json
import os
from pathlib import Path
import pty
import select
import shlex
import signal
import struct
import subprocess
import sys
import termios
import time

ROOT = Path(__file__).resolve().parent.parent


def rex(*args, check=True):
    result = subprocess.run(
        ["rex", *args], text=True, stdin=subprocess.DEVNULL, capture_output=True, timeout=30,
    )
    if check and result.returncode:
        raise AssertionError(f"rex {shlex.join(args)} exited {result.returncode}: {result.stderr}")
    return result


def rex_json(verb, *args):
    return json.loads(rex(verb, "--json", *args).stdout)


def until(what, probe, timeout=15):
    deadline = time.monotonic() + timeout
    while True:
        value = probe()
        if value:
            return value
        if time.monotonic() >= deadline:
            raise AssertionError(f"timed out waiting for {what}")
        time.sleep(0.15)


class Session:
    def __init__(self, label, cwd):
        created = rex_json(
            "new", label, "--cwd", str(cwd), "--shell=none", "--env", "PS1=$ ", "--", *SHELL)
        self.id = created["session_id"]
        self.origin = created["initial_windows"][0]["block_ids"][0]
        self.wait(self.origin, "$")

    def capture(self, block):
        return rex("capture", "-s", self.id, "-b", block, "--trim", "--unwrap", check=False).stdout

    def wait(self, block, text):
        try:
            until(repr(text), lambda: text in self.capture(block))
        except AssertionError as error:
            raise AssertionError(f"{error} in {block}:\n{self.capture(block)}") from None

    def view(self):
        return json.loads(rex("api", "call", "session.view", json.dumps({"session_id": self.id})).stdout)

    def blocks(self):
        return {b["block_id"] for w in self.view()["windows"] for l in w["layers"] for b in l["blocks"]}

    def focus(self, block):
        rex("api", "call", "session.focus_block", json.dumps({"session_id": self.id, "block_id": block}))

    def split(self, *args):
        return rex_json("split", "-s", self.id, "-b", self.origin, "--shell=none",
                        "--env", "PS1=$ ", *args, "--", *SHELL)["block_ids"][0]

    def type(self, block, text, *keys):
        rex("send", "-s", self.id, "-b", block, text)
        if keys:
            rex("send-key", "-s", self.id, "-b", block, *keys)

    def open(self, block, *args):
        opened = rex_json("do", "composer_open", "-s", self.id, "-b", block, "editor=builtin", *args)
        composer = opened["block_ids"][0]
        self.wait(composer, "[shell]")
        return composer

    def close(self, block):
        rex("block", "close", block, "-s", self.id)
        self.gone(block)

    def gone(self, block):
        until(f"{block} to close", lambda: block not in self.blocks())


SHELL = ["/bin/bash", "--norc", "--noprofile"]


def config_and_actions():
    report = json.loads(rex("config", "check", str(ROOT / "init.lua"), "--json").stdout)
    problems = [d for d in report.get("diagnostics", []) if d.get("severity") in ("error", "warning")]
    assert not problems, problems
    listed = rex_json("actions")
    listed = listed["actions"] if isinstance(listed, dict) else listed
    action = next(a for a in listed if a["name"] == "composer_open")
    assert action["title"] and action["description"], action
    assert action["args"]["type"] == "object", action
    types = {k: v["type"] for k, v in action["args"]["properties"].items()}
    assert types == {"ratio": "number", "after": "string", "editor": "string",
                     "renderer": "string", "placement": "string", "theme": "string"}, types
    assert not action["args"].get("required"), "every argument is optional"


def bad_arguments(s):
    before = s.blocks()
    for bad in ("ratio=2", "ratio=wide", "after=later", "placement=left", "renderer=gui", "rato=0.5"):
        result = rex("do", "composer_open", "-s", s.id, "-b", s.origin, bad, check=False)
        assert result.returncode, f"{bad} was accepted"
        assert bad.split("=")[0] in result.stderr, f"{bad}: {result.stderr}"
    assert s.blocks() == before, "a rejected call still opened a pane"


def sends_to_the_named_pane(s):
    """`-b` names an unfocused pane; the text must land there and nowhere else."""
    other = s.split("--split=right")
    s.focus(s.origin)
    composer = s.open(other)
    s.type(composer, "echo to-$((40+2))-other", "enter")
    s.wait(other, "to-42-other")
    s.gone(composer)
    assert "to-42-other" not in s.capture(s.origin), "text reached the focused pane too"
    s.close(other)


def other_window(s):
    """The target may be in a window that is not the active one."""
    created = rex_json("run", "-s", s.id, "--shell=none", "--env", "PS1=$ ", "--focus=false", "--", *SHELL)
    target = created["block_ids"][0]
    s.wait(target, "$")
    composer = s.open(target)
    window = next(w for w in s.view()["windows"]
                  if any(b["block_id"] == target for l in w["layers"] for b in l["blocks"]))
    assert any(b["block_id"] == composer for l in window["layers"] for b in l["blocks"]), \
        "the composer opened in another window than its target"
    s.type(composer, "echo win-$((40+2))", "enter")
    s.wait(target, "win-42")
    s.gone(composer)
    s.focus(s.origin)
    panel = s.open(target, "placement=panel")
    window = next(w for w in s.view()["windows"] if w["window_id"] == window["window_id"])
    assert any(b["block_id"] == panel for l in window["layers"] for b in l["blocks"]), \
        "the panel opened in the active window, not over its target"
    s.type(panel, "echo panel-$((40+2))", "enter")
    s.wait(target, "panel-42")
    s.gone(panel)
    s.close(target)


def focus_on_another_composer(s):
    """A focused composer must not block one aimed at a different pane, and an
    unfocused composer must still be refused as a target."""
    other = s.split("--split=right")
    s.wait(other, "$")
    first = s.open(s.origin)
    s.focus(first)
    second = s.open(other)
    s.focus(s.origin)
    before = s.blocks()
    refused = rex("do", "composer_open", "-s", s.id, "-b", first, "editor=builtin", check=False)
    assert refused.returncode and "already a composer" in refused.stderr, refused.stderr
    assert s.blocks() == before
    s.type(first, "echo first-$((40+1))", "enter")
    s.type(second, "echo second-$((40+2))", "enter")
    s.wait(s.origin, "first-41")
    s.wait(other, "second-42")
    assert "second-42" not in s.capture(s.origin) and "first-41" not in s.capture(other)
    s.gone(first)
    s.gone(second)
    s.close(other)


def lookalike_path(s):
    """A program in a directory called rex-composer is not a composer."""
    tool = Path(os.environ["HOME"]) / "rex-composer/bin/mytool"
    tool.parent.mkdir(parents=True)
    tool.symlink_to("/bin/cat")
    target = rex_json("split", "-s", s.id, "-b", s.origin, "--shell=none", "--", str(tool))["block_ids"][0]
    opened = rex_json("do", "composer_open", "-s", s.id, "-b", target, "editor=builtin")
    s.close(opened["block_ids"][0])
    s.close(target)


def two_sessions(a, b):
    composer_a, composer_b = a.open(a.origin), b.open(b.origin)
    a.type(composer_a, "echo sess-$((10+1)); pwd", "enter")
    b.type(composer_b, "echo sess-$((20+2)); pwd", "enter")
    a.wait(a.origin, "sess-11")
    b.wait(b.origin, "sess-22")
    a.wait(a.origin, "it's a \"dir\"")
    assert "sess-22" not in a.capture(a.origin) and "sess-11" not in b.capture(b.origin)
    a.gone(composer_a)
    b.gone(composer_b)


def literal_text(s):
    """Shell metacharacters and leading dashes reach the pane untouched."""
    composer = s.open(s.origin)
    s.type(composer, "printf '%s|' --flag 'a  b' \"$((1+1))\" '$HOME' '`x`' 'é漢'", "enter")
    s.wait(s.origin, "--flag|a  b|2|$HOME|`x`|é漢|")
    s.gone(composer)


def target_closes(s):
    """Sending to a pane that has gone keeps the draft on screen."""
    target = s.split("--split=right")
    s.wait(target, "$")
    composer = s.open(target)
    s.type(composer, "echo kept-draft")
    s.wait(composer, "echo kept-draft")
    s.close(target)
    rex("send-key", "-s", s.id, "-b", composer, "enter")
    # The refusal proves the send was tried; a sleep alone passes when Enter did nothing.
    s.wait(composer, "Target unreachable, draft kept")
    assert composer in s.blocks(), "the composer closed and lost the draft"
    s.wait(composer, "echo kept-draft")
    assert "kept-draft" not in s.capture(s.origin), "the draft went to another pane"
    rex("send-key", "-s", s.id, "-b", composer, "escape")
    rex("send-key", "-s", s.id, "-b", composer, "escape")
    s.gone(composer)


def drafts():
    found = Path(os.environ["XDG_CACHE_HOME"]) / "rex-composer/drafts"
    return sorted(p.read_text() for p in found.glob("*")) if found.is_dir() else []


def closing_keeps_the_draft(s):
    """Closing the composer's pane saves an unsent draft; sending leaves none."""
    before = drafts()
    composer = s.open(s.origin)
    s.type(composer, "echo closed-early")
    s.wait(composer, "echo closed-early")
    time.sleep(0.4)
    s.close(composer)
    until("the saved draft", lambda: drafts() == sorted([*before, "echo closed-early"]))


def lost_terminal(s):
    """When the terminal vanishes, as when Rex is killed, the sidecar exits
    instead of spinning, and the draft survives."""
    before = drafts()
    pid, master = pty.fork()
    if pid == 0:
        tool = str(Path(os.environ["HOME"]) / "bin/rex-composer")
        os.execv(tool, [tool, "--target", s.origin, "--session", s.id, "--editor", "builtin"])
    fcntl.ioctl(master, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 80, 0, 0))
    seen = b""

    def read_until(text):
        nonlocal seen
        deadline = time.monotonic() + 15
        while text not in seen:
            assert time.monotonic() < deadline, f"no {text!r} in {seen[-500:]!r}"
            if select.select([master], [], [], 0.2)[0]:
                seen += os.read(master, 65536)

    reaped = False
    try:
        read_until(b"[shell]")
        # As one paste: typed keys are drawn, and so echoed, one at a time.
        os.write(master, b"\x1b[200~orphaned\x1b[201~")
        read_until(b"orphaned")
        time.sleep(0.4)
        os.close(master)
        until("the sidecar to exit", lambda: os.waitpid(pid, os.WNOHANG)[0] == pid, timeout=5)
        reaped = True
    finally:
        if not reaped:
            os.kill(pid, signal.SIGKILL)
            os.waitpid(pid, 0)
    assert drafts() == sorted([*before, "orphaned"]), drafts()


def main(sidecar):
    home = Path(os.environ["HOME"])
    wrapper = home / "bin/rex-composer"
    # Rex puts its own directory first in a pane's PATH; pin the sandbox's shim.
    wrapper.write_text(
        f'#!/bin/sh\nexport REX_BIN_DIR={shlex.quote(str(home / "bin"))}\nexec {shlex.quote(sidecar)} "$@"\n')
    wrapper.chmod(0o700)
    odd = home / "it's a \"dir\""
    odd.mkdir()
    sessions, failed = [], 0

    def check(name, test, *args):
        nonlocal failed
        try:
            test(*args)
            print(f"PASS  {name}", flush=True)
        except AssertionError as error:
            failed += 1
            print(f"FAIL  {name}: {error}", flush=True)

    try:
        check("config check is clean; the served action is fully described", config_and_actions)
        s = Session("workflow", odd)
        sessions.append(s)
        check("bad arguments are refused before a pane opens", bad_arguments, s)
        check("the composer writes to the pane named by -b, not the focused one", sends_to_the_named_pane, s)
        check("a target in a background window", other_window, s)
        check("focus on another composer does not decide the target", focus_on_another_composer, s)
        check("quotes, dashes and wide characters arrive unchanged", literal_text, s)
        check("a program run from a rex-composer directory is a valid target", lookalike_path, s)
        check("a closed target keeps the draft", target_closes, s)
        check("closing the composer pane keeps the draft on disk", closing_keeps_the_draft, s)
        check("a lost terminal ends the sidecar and keeps the draft", lost_terminal, s)
        t = Session("workflow-2", home)
        sessions.append(t)
        check("two sessions stay separate; cwd with quotes and spaces", two_sessions, s, t)
    finally:
        for session in sessions:
            rex("kill", session.id, check=False)
    return 1 if failed else 0


if __name__ == "__main__":
    if sys.argv[1:2] == ["--fixture"]:
        raise SystemExit(main(sys.argv[2]))
    binary = Path(os.environ.get("REX_COMPOSER_BIN") or ROOT / "target/debug/rex-composer").resolve()
    if not os.access(binary, os.X_OK):
        raise SystemExit(f"build the sidecar first: {binary}")
    os.execv(sys.executable, [
        sys.executable, "-I", str(ROOT / "tests/isolated-rex.py"), "--config", str(ROOT / "init.lua"),
        sys.executable, "-I", __file__, "--fixture", str(binary)])
