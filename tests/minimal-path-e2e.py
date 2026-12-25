#!/usr/bin/env python3
"""Real isolated-Rex E2E test for rex-composer under minimal launchd PATH=/usr/bin:/bin."""

import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import tempfile
import time


def find_rex():
    found = shutil.which("rex")
    if found:
        return os.path.abspath(found)
    for p in [
        Path.home() / ".local/bin/rex",
        Path("/opt/homebrew/bin/rex"),
        Path("/usr/local/bin/rex"),
    ]:
        if p.is_file():
            return str(p)
    raise SystemExit("rex binary not found")


def find_sidecar(repo_root: Path) -> Path:
    env_bin = os.environ.get("REX_COMPOSER_BIN")
    if env_bin:
        return Path(env_bin).resolve()
    for rel in ("target/release/rex-composer", "target/debug/rex-composer"):
        p = repo_root / rel
        if p.is_file():
            return p.resolve()
    raise SystemExit("rex-composer binary not built (build release or debug first)")


def run_test(repo_root: Path, rex_bin: str, sidecar_bin: Path):
    scratch_base = Path(os.environ.get("TMPDIR") or (Path.home() / ".cache/rex-sidecar-e2e"))
    scratch_base.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="rc-e2e-", dir=scratch_base) as tmp:
        root = Path(tmp)
        sock = root / "rex.sock"
        endpoint = f"unix://{sock}"
        state_dir = root / "state"
        state_dir.mkdir()
        local_bin = root / ".local/bin"
        local_bin.mkdir(parents=True)
        os.symlink(sidecar_bin, local_bin / "rex-composer")
        os.symlink(rex_bin, local_bin / "rex")

        ext_editor = local_bin / "mock-ext-editor"
        ext_editor.write_text(
            "#!/bin/sh\n"
            "printf 'echo ext-line-1\\necho ext-line-2\\n' > \"$1\"\n"
        )
        ext_editor.chmod(0o755)

        empty_editor = local_bin / "mock-empty-editor"
        empty_editor.write_text("#!/bin/sh\nprintf '   \\n' > \"$1\"\n")
        empty_editor.chmod(0o755)

        cancel_editor = local_bin / "mock-cancel-editor"
        cancel_editor.write_text("#!/bin/sh\nprintf 'echo should-not-send\\n' > \"$1\"\nexit 1\n")
        cancel_editor.chmod(0o755)

        weird_dir = root / "non git 'dir' with \"quotes\""
        weird_cmds = weird_dir / "ledger/commands"
        weird_cmds.mkdir(parents=True)
        (weird_cmds / "2026-12-10.jsonl").write_text(
            "not-json\n{\"v\":99,\"cmd\":\"future\"}\n"
            + json.dumps({"v": 1, "kind": "command", "ts": 1796874000000, "cmd": "echo from-corrupt-ledger", "cwd": str(weird_dir)})
            + "\n"
        )
        weird_history = weird_dir / "history.jsonl"
        weird_history.write_text("bad-json-line\n\xff\xfe\n")

        hist_json = json.dumps(str(root / "composer-history.jsonl"))
        init_lua = root / "init.lua"
        init_lua.write_text(
            f'local M = dofile("{repo_root}/lua/rex_composer.lua")\n'
            f'M.setup{{editor="builtin", history_file = {hist_json}}}\n'
            f'M.setup{{ editor = "builtin", action = "composer_open_bare", bin = "rex-composer", history_file = {hist_json} }}\n'
            'M.setup{ action = "composer_open_missing", bin = "/nonexistent/rex-composer-missing" }\n'
            f'M.setup{{ editor = "builtin", action = "composer_open_weird", bin = "rex-composer", after = "stay", ledger_dir = {json.dumps(str(weird_dir / "ledger"))}, history_file = {json.dumps(str(weird_history))} }}\n'
            f'M.setup{{ action = "composer_open_ext", bin = "rex-composer", confirm = "never", history_file = {hist_json} }}\n'
            f'M.setup{{ action = "composer_open_auto", bin = "rex-composer", history_file = {hist_json} }}\n'
        )

        # True minimal launchd/systemd environment: PATH=/usr/bin:/bin ONLY.
        # REX_SERVER targets this isolated server (production uses the default socket).
        min_env = {
            "HOME": str(root),
            "TMPDIR": str(root),
            "USER": os.environ.get("USER", "user"),
            "PATH": "/usr/bin:/bin",
            "REX_SERVER": endpoint,
        }
        log_path = root / "server.log"
        server = subprocess.Popen(
            [
                rex_bin,
                "--autostart=false",
                "server",
                "run",
                "--listen",
                endpoint,
                "--state-dir",
                str(state_dir),
                "--block-dir",
                str(root / "blocks"),
                "--restore=false",
                "--tailscale=false",
                "--no-fs",
                "--config",
                str(init_lua),
                "--log-level",
                "warn",
            ],
            env=min_env,
            stdin=subprocess.DEVNULL,
            stdout=log_path.open("w"),
            stderr=subprocess.STDOUT,
            start_new_session=True,
        )
        try:
            deadline = time.monotonic() + 8
            while not sock.is_socket():
                if server.poll() is not None or time.monotonic() >= deadline:
                    raise RuntimeError(f"server failed to start:\n{log_path.read_text()}")
                time.sleep(0.05)

            def rex_cmd(*args, check=True):
                return subprocess.run(
                    [rex_bin, "-S", endpoint, "--autostart=false", "--timeout=10s", *args],
                    env=min_env,
                    text=True,
                    capture_output=True,
                    check=check,
                    timeout=15,
                )

            shell = "/bin/bash" if Path("/bin/bash").is_file() else "/bin/sh"
            new_res = json.loads(
                rex_cmd(
                    "new",
                    "e2e",
                    "--shell=none",
                    "--env",
                    "PS1=$ ",
                    "--json",
                    "--",
                    shell,
                    "--norc",
                    "--noprofile",
                ).stdout
            )
            sid = new_res["session_id"]
            bid = new_res["initial_windows"][0]["block_ids"][0]

            def wait_screen(block, expected):
                deadline = time.monotonic() + 15
                while True:
                    screen = rex_cmd("capture", "-s", sid, "-b", block, "--trim", "--unwrap").stdout
                    if expected in screen or time.monotonic() >= deadline:
                        return screen
                    time.sleep(0.15)

            def open_blocks():
                view = json.loads(rex_cmd("api", "call", "session.view", json.dumps({"session_id": sid})).stdout)
                return {b["block_id"] for w in view["windows"] for l in w["layers"] for b in l["blocks"]}

            def wait_closed(block):
                deadline = time.monotonic() + 15
                while block in open_blocks():
                    assert time.monotonic() < deadline, f"{block} did not close"
                    time.sleep(0.1)

            # 1. composer_open (built-in editor) resolves ~/.local/bin/rex-composer under minimal PATH
            #    and connects cleanly to the target pane.
            opened = json.loads(
                rex_cmd("do", "composer_open", "-s", sid, "-b", bid, "--json").stdout
            )
            comp_bid = opened["block_ids"][0]
            assert comp_bid, f"unexpected composer_open result: {opened}"
            cap = wait_screen(comp_bid, "[shell]")
            assert "Cannot reach target" not in cap, f"composer failed to reach target:\n{cap}"
            assert "[shell]" in cap, f"composer did not classify target shell:\n{cap}"
            print("PASS 1/10: composer_open (built-in editor, minimal PATH) -> TUI connected & classified [shell]")

            # 2. Type into composer and press Enter -> pastes into origin pane and closes.
            rex_cmd("send", "-s", sid, "-b", comp_bid, "echo composer-e2e-ok")
            time.sleep(0.2)
            rex_cmd("send-key", "-s", sid, "-b", comp_bid, "enter")
            origin_cap = wait_screen(bid, "composer-e2e-ok")
            assert "composer-e2e-ok" in origin_cap, f"origin pane did not receive composer text:\n{origin_cap}"
            wait_closed(comp_bid)
            print("PASS 2/10: composer_open -> typed & sent command to origin pane")

            # 3. composer_open_bare (explicit bare bin = "rex-composer" under minimal PATH).
            opened2 = json.loads(
                rex_cmd("do", "composer_open_bare", "-s", sid, "-b", bid, "--json").stdout
            )
            comp_bid2 = opened2["block_ids"][0]
            cap2 = wait_screen(comp_bid2, "[shell]")
            assert "Cannot reach target" not in cap2, f"bare-bin composer failed to reach target:\n{cap2}"
            assert "[shell]" in cap2, f"bare-bin composer did not classify target shell:\n{cap2}"
            print("PASS 3/10: composer_open (bare bin='rex-composer', minimal PATH) -> resolved & connected")

            # 4. composer_open_missing & invalid args fail cleanly before new_split.
            r_miss = rex_cmd("do", "composer_open_missing", "-s", sid, "-b", bid, "--json", check=False)
            r_bad_after = rex_cmd("do", "composer_open", "-s", sid, "-b", bid, "--json", "after=bogus", check=False)
            r_bad_ratio = rex_cmd("do", "composer_open", "-s", sid, "-b", bid, "--json", "ratio=1.5", check=False)
            assert r_miss.returncode != 0 and r_bad_after.returncode != 0 and r_bad_ratio.returncode != 0
            # Each must fail for its own reason, and none may leave a pane behind.
            assert "not usable at /nonexistent/rex-composer-missing" in r_miss.stderr, r_miss.stderr
            assert "invalid after=bogus" in r_bad_after.stderr, r_bad_after.stderr
            assert "ratio must be between 0 and 1" in r_bad_ratio.stderr, r_bad_ratio.stderr
            assert open_blocks() == {bid, comp_bid2}, f"a refused call opened a pane: {open_blocks()}"
            print("PASS 4/10: composer_open rejects missing binary and invalid after/ratio before new_split")

            # 5. Targeting another rex-composer pane refuses instead of opening a nested composer.
            nested = rex_cmd("do", "composer_open", "-s", sid, "-b", comp_bid2, "--json", check=False)
            assert nested.returncode != 0 and "already a composer" in nested.stderr, nested.stderr
            rex_cmd("send-key", "-s", sid, "-b", comp_bid2, "esc")
            print("PASS 5/10: composer_open targeting another rex-composer refuses cleanly")

            # 6. Spaced/quoted non-git dir + corrupted ledger/history + after=stay + Ctrl+R search.
            opened_w = json.loads(
                rex_cmd("do", "composer_open_weird", "-s", sid, "-b", bid, "--json").stdout
            )
            comp_w = opened_w["block_ids"][0]
            cap_w = wait_screen(comp_w, "[shell]")
            assert "[shell]" in cap_w, f"weird-dir composer failed:\n{cap_w}"
            rex_cmd("send-key", "-s", sid, "-b", comp_w, "ctrl+r")
            search_cap = wait_screen(comp_w, "echo from-corrupt-ledger")
            assert "echo from-corrupt-ledger" in search_cap, f"Ctrl+R search missing ledger entry:\n{search_cap}"
            rex_cmd("send-key", "-s", sid, "-b", comp_w, "esc")
            time.sleep(0.2)
            rex_cmd("send", "-s", sid, "-b", comp_w, "echo 'stay-ok'")
            time.sleep(0.2)
            rex_cmd("send-key", "-s", sid, "-b", comp_w, "enter")
            origin_cap2 = wait_screen(bid, "stay-ok")
            assert "stay-ok" in origin_cap2, f"origin missing stay-ok:\n{origin_cap2}"
            cap_after_stay = wait_screen(comp_w, "Sent 1 line(s)")
            assert "Sent 1 line(s)" in cap_after_stay, f"expected composer to stay open with status:\n{cap_after_stay}"
            print("PASS 6/10 & 7/10: spaced/quoted corrupt ledger/history + Ctrl+R search + after=stay verified")

            # 8. External editor mode under minimal PATH: resolves ~/.local/bin/mock-ext-editor,
            #    delivers multiline draft to origin pane, and cleans up ~/.cache/rex-composer/drafts.
            opened_ext = json.loads(
                rex_cmd("do", "composer_open_ext", "-s", sid, "-b", bid, "--json", "editor=mock-ext-editor").stdout
            )
            comp_ext = opened_ext["block_ids"][0]
            origin_ext = wait_screen(bid, "ext-line-2")
            if not ("ext-line-1" in origin_ext and "ext-line-2" in origin_ext):
                comp_cap = rex_cmd("capture", "-s", sid, "-b", comp_ext, "--trim", check=False).stdout
                raise AssertionError(
                    f"origin pane did not receive external editor multiline draft:\n{origin_ext}\n--- comp_ext ---\n{comp_cap}\n--- server.log ---\n{log_path.read_text()}"
                )
            drafts_dir = root / ".cache/rex-composer/drafts"
            if not drafts_dir.is_dir() and os.uname().sysname == "Darwin":
                # macOS /usr/bin/login resets HOME inside terminal blocks to the user's real home.
                drafts_dir = Path.home() / ".cache/rex-composer/drafts"
            # The draft outlives the paste on purpose: it goes once Enter has landed too.
            deadline = time.monotonic() + 5
            while drafts_dir.is_dir() and any(drafts_dir.iterdir()) and time.monotonic() < deadline:
                time.sleep(0.05)
            assert drafts_dir.is_dir() and list(drafts_dir.iterdir()) == [], (
                f"drafts dir not cleaned up: {list(drafts_dir.iterdir()) if drafts_dir.exists() else 'missing'}"
            )
            print("PASS 8/10: external editor multiline draft delivered & draft file cleaned up")

            # 9. Empty and cancelled external editor runs are no-ops and clean up drafts.
            # Wait for each composer to finish: a fixed sleep can end before a wrong send starts.
            for noop_editor in ("mock-empty-editor", "mock-cancel-editor"):
                opened_noop = json.loads(
                    rex_cmd("do", "composer_open", "-s", sid, "-b", bid, "--json", f"editor={noop_editor}").stdout
                )
                wait_closed(opened_noop["block_ids"][0])
            origin_noop = rex_cmd("capture", "-s", sid, "-b", bid, "--trim").stdout
            assert "should-not-send" not in origin_noop, f"cancelled editor unexpectedly delivered:\n{origin_noop}"
            assert list(drafts_dir.iterdir()) == [], f"drafts dir not empty after noop: {list(drafts_dir.iterdir())}"
            print("PASS 9/10: empty and cancelled external editor runs are no-ops")

            # 10. Explicit editor=builtin opens Ratatui TUI even when args override.
            opened_bi = json.loads(
                rex_cmd("do", "composer_open", "-s", sid, "-b", bid, "--json", "editor=builtin").stdout
            )
            comp_bi = opened_bi["block_ids"][0]
            cap_bi = wait_screen(comp_bi, "[shell]")
            assert "[shell]" in cap_bi, f"explicit editor=builtin failed to open TUI:\n{cap_bi}"
            rex_cmd("send-key", "-s", sid, "-b", comp_bi, "esc")
            time.sleep(0.3)
            print("PASS 10/11: explicit editor=builtin opens built-in Ratatui composer")

            # 11. editor="auto" with $EDITOR/$VISUAL unset and nvim absent falls back to built-in TUI.
            opened_auto = json.loads(
                rex_cmd("do", "composer_open_auto", "-s", sid, "-b", bid, "--json").stdout
            )
            comp_auto = opened_auto["block_ids"][0]
            cap_auto = wait_screen(comp_auto, "[shell]")
            assert "[shell]" in cap_auto, f"editor=auto fallback failed to open built-in TUI:\n{cap_auto}"
            rex_cmd("send-key", "-s", sid, "-b", comp_auto, "esc")
            time.sleep(0.3)
            print("PASS 11/11: editor=auto with unset EDITOR/VISUAL falls back to built-in TUI")

            rex_cmd("kill", sid)
        finally:
            try:
                subprocess.run(
                    [rex_bin, "-S", endpoint, "--autostart=false", "server", "stop"],
                    env=min_env,
                    capture_output=True,
                    timeout=5,
                )
            except Exception:
                pass
            if server.poll() is None:
                os.killpg(server.pid, signal.SIGTERM)
                try:
                    server.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    os.killpg(server.pid, signal.SIGKILL)
                    server.wait()


if __name__ == "__main__":
    repo_root = Path(__file__).resolve().parent.parent
    run_test(repo_root, find_rex(), find_sidecar(repo_root))
