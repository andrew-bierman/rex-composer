"""Run a smoke fixture against a fresh local Rex server (Python 3.9+).

    isolated-rex.py [--config INIT_LUA] COMMAND [ARG...]

The server loads an empty configuration unless --config names a file. A config
finds its sidecar through REX_COMPOSER_BIN, which points at bin/rex-composer in
the sandbox: the fixture puts one there before it opens a composer.
"""

import json
import os
from pathlib import Path
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from urllib.parse import quote_from_bytes, unquote_to_bytes


def stop(process):
    if process.poll() is None:
        os.killpg(process.pid, signal.SIGTERM)
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            os.killpg(process.pid, signal.SIGKILL)
            process.wait()


def interrupted(signum, _frame):
    raise SystemExit(128 + signum)


def run(root, binary, fixture, config=None):
    socket_path = root / "rex.sock"
    endpoint = f"unix://{quote_from_bytes(os.fsencode(socket_path), safe='/')}"
    if config is None:
        config = root / "init.lua"
        config.write_text("-- Empty smoke configuration.\n")
    (root / "bin").mkdir()
    env = {
        "HOME": str(root),
        "REX_TEST_SOCKET": str(socket_path),
        "REX_SERVER": endpoint,
        "REX_COMPOSER_BIN": str(root / "bin/rex-composer"),
        "PATH": f"{root}/bin:{os.environ.get('PATH', os.defpath)}",
        "SHELL": "/bin/sh",
        "TMPDIR": str(root),
        "LC_ALL": "C",
    }
    for name in ("CONFIG", "CACHE", "DATA", "STATE", "RUNTIME"):
        directory = root / name.lower()
        directory.mkdir(mode=0o700)
        env[f"XDG_{name}_HOME" if name != "RUNTIME" else "XDG_RUNTIME_DIR"] = str(directory)

    cli = [binary, "--server", endpoint, "--autostart=false", "--timeout=20s"]
    shim = root / "bin/rex"
    guard = shlex.quote(str(socket_path))
    shim.write_text(f'#!/bin/sh\n[ -S {guard} ] || exit 4\nexec {shlex.join(cli)} "$@"\n')
    shim.chmod(0o700)

    def request(*args, check=True):
        return subprocess.run(
            [*cli, *args], env=env, cwd=root, check=check, text=True,
            stdin=subprocess.DEVNULL, capture_output=True, timeout=8,
        )

    def require_unreachable():
        result = request("whoami", "--json", check=False)
        if result.returncode == 0 or str(socket_path) not in result.stderr:
            raise RuntimeError("Rex did not refuse the missing fixture endpoint")

    require_unreachable()
    with (root / "rex.log").open("w+") as log:
        server = subprocess.Popen(
            [binary, "--autostart=false", "server", "run", "--listen", endpoint,
             "--config", str(config), "--state-dir", str(root / "server"),
             "--block-dir", str(root / "blocks"), "--restore=false", "--tailscale=false",
             "--no-fs", "--log-level=warn"],
            env=env, cwd=root, stdin=subprocess.DEVNULL, stdout=log, stderr=log,
            start_new_session=True,
        )
        try:
            deadline = time.monotonic() + 5
            while not socket_path.is_socket():
                if server.poll() is not None or time.monotonic() >= deadline:
                    raise RuntimeError("Disposable Rex server did not start")
                time.sleep(0.05)
            identity = json.loads(request("whoami", "--json").stdout)
            reported_endpoint = identity.get("endpoint")
            if (
                not isinstance(reported_endpoint, str)
                or not reported_endpoint.startswith("unix://")
                or unquote_to_bytes(reported_endpoint.removeprefix("unix://")) != os.fsencode(socket_path)
                or identity.get("pid") != server.pid
                or identity.get("session_count") != 0
                or identity.get("tailscale", {}).get("state") != "disabled"
            ):
                raise RuntimeError(f"Unexpected Rex fixture identity: {identity}")
            print(
                f"Isolated Rex {identity['rex_version']} (API {identity['api_revision']}) at unix://{socket_path}",
                flush=True,
            )
            process = subprocess.Popen(
                fixture, env=env, stdin=subprocess.DEVNULL, start_new_session=True,
            )
            try:
                status = process.wait(timeout=300)
            finally:
                stop(process)
            if json.loads(request("session", "ls", "--json").stdout)["sessions"]:
                raise RuntimeError("The smoke fixture left sessions behind")
        except (RuntimeError, subprocess.SubprocessError):
            log.seek(0)
            print(log.read(), file=sys.stderr, end="")
            raise
        finally:
            stop(server)
    require_unreachable()
    shim_result = subprocess.run([str(shim), "whoami"], env=env, capture_output=True)
    if shim_result.returncode != 4:
        raise RuntimeError("The fixture Rex shim did not refuse the stopped server")
    print("Verified empty fixture session list and stopped socket", flush=True)
    return status


if __name__ == "__main__":
    for signum in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
        signal.signal(signum, interrupted)
    fixture, config = sys.argv[1:], None
    if fixture[:1] == ["--config"]:
        config, fixture = Path(fixture[1]).resolve(strict=True), fixture[2:]
    rex = shutil.which("rex")
    if rex is None:
        raise SystemExit("Rex is required on PATH (verified on Linux with Rex 1.0.1 / API 31)")
    override = os.environ.get("TMPDIR")
    scratch = Path(override) if override else Path.home() / ".cache" / "rex-composer" / "tmp"
    scratch = scratch.resolve()
    if ":" in str(scratch):
        raise SystemExit(
            f"Rex smoke scratch path contains a colon: {scratch}\n"
            "Set TMPDIR to a short, existing SSD-backed directory whose resolved path contains no colon."
        )
    if override:
        if not scratch.is_dir():
            raise SystemExit(f"Create the TMPDIR directory before running the smoke test: {scratch}")
    else:
        scratch.mkdir(parents=True, exist_ok=True)

    with tempfile.TemporaryDirectory(prefix="rex-test-", dir=scratch) as tmp:
        root = Path(tmp)
        socket_path = root / "rex.sock"
        # Leave one byte in sockaddr_un.sun_path for the terminating NUL.
        limit = 107 if sys.platform.startswith("linux") else 103
        length = len(os.fsencode(socket_path))
        if length > limit:
            raise SystemExit(
                f"Rex smoke socket path is {length} bytes (limit {limit}): {socket_path}\n"
                "Set TMPDIR to a shorter existing SSD-backed directory."
            )
        raise SystemExit(run(root, os.path.abspath(rex), fixture, config))
