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

        init_lua = root / "init.lua"
        init_lua.write_text(
            f'local M = dofile("{repo_root}/lua/rex_composer.lua")\n'
            'M.setup{}\n'
            'M.setup{ action = "composer_open_bare", bin = "rex-composer" }\n'
        )

        # True minimal launchd/systemd environment: PATH=/usr/bin:/bin ONLY.
        # REX_SERVER targets this isolated server (production uses the default socket).
        min_env = {
            "HOME": str(root),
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
                "--restore=false",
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
            time.sleep(0.4)

            # 1. composer_open (default setup{}) resolves ~/.local/bin/rex-composer under minimal PATH
            #    and connects cleanly to the target pane.
            opened = json.loads(
                rex_cmd("do", "composer_open", "-s", sid, "-b", bid, "--json").stdout
            )
            comp_bid = opened["block_ids"][0]
            assert comp_bid, f"unexpected composer_open result: {opened}"
            time.sleep(0.8)
            cap = rex_cmd("capture", "-s", sid, "-b", comp_bid, "--trim").stdout
            assert "Cannot reach target" not in cap, f"composer failed to reach target:\n{cap}"
            assert "[shell]" in cap, f"composer did not classify target shell:\n{cap}"
            print("PASS 1/3: composer_open (default setup{}, minimal PATH) -> TUI connected & classified [shell]")

            # 2. Type into composer and press Enter -> pastes into origin pane and closes.
            rex_cmd("send", "-s", sid, "-b", comp_bid, "echo composer-e2e-ok")
            time.sleep(0.2)
            rex_cmd("send-key", "-s", sid, "-b", comp_bid, "enter")
            time.sleep(0.6)
            origin_cap = rex_cmd("capture", "-s", sid, "-b", bid, "--trim").stdout
            assert "composer-e2e-ok" in origin_cap, f"origin pane did not receive composer text:\n{origin_cap}"
            print("PASS 2/3: composer_open -> typed & sent command to origin pane")

            # 3. composer_open_bare (explicit bare bin = "rex-composer" under minimal PATH).
            opened2 = json.loads(
                rex_cmd("do", "composer_open_bare", "-s", sid, "-b", bid, "--json").stdout
            )
            comp_bid2 = opened2["block_ids"][0]
            time.sleep(0.8)
            cap2 = rex_cmd("capture", "-s", sid, "-b", comp_bid2, "--trim").stdout
            assert "Cannot reach target" not in cap2, f"bare-bin composer failed to reach target:\n{cap2}"
            assert "[shell]" in cap2, f"bare-bin composer did not classify target shell:\n{cap2}"
            print("PASS 3/3: composer_open (bare bin='rex-composer', minimal PATH) -> resolved & connected")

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


if __name__ == "__main__":
    repo_root = Path(__file__).resolve().parent.parent
    run_test(repo_root, find_rex(), find_sidecar(repo_root))
