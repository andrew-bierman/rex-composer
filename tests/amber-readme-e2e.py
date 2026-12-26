#!/usr/bin/env python3
"""Real non-mocked E2E test for rex-composer README Amber snippet and public install.sh."""

import json
import os
from pathlib import Path
import re
import shlex
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
import time


# GitHub's raw file host answers 503 now and then.
CURL_RETRY = ["--retry", "4", "--retry-delay", "2", "--retry-all-errors"]


def stop(process):
    if process.poll() is None:
        os.killpg(process.pid, signal.SIGTERM)
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            os.killpg(process.pid, signal.SIGKILL)
            process.wait()


def scratch_directory():
    override = os.environ.get("REX_COMPOSER_SCRATCH_BASE")
    base = Path(override).expanduser() if override else Path.home() / ".cache" / "rce"
    base = base.resolve()
    if base.is_relative_to(Path("/tmp").resolve()):
        raise SystemExit(f"Rex fixture cache must be outside /tmp: {base}")
    base.mkdir(mode=0o700, parents=True, exist_ok=True)
    return tempfile.TemporaryDirectory(prefix="c-", dir=base)


def extract_amber_lua_snippet(readme_text: str) -> str:
    idx = readme_text.find("Install with [Amber]")
    if idx == -1:
        raise RuntimeError("Could not find 'Install with [Amber]' section in README.md")
    m = re.search(r"```lua\n(.*?)\n```", readme_text[idx:], flags=re.DOTALL)
    if not m:
        raise RuntimeError("Could not find ```lua snippet after 'Install with [Amber]' in README.md")
    return m.group(1) + "\n"


def extract_amber_shell_steps(readme_text: str) -> list:
    """Return the commands in the first ```sh block after the Amber Lua snippet, in order."""
    idx = readme_text.find("Install with [Amber]")
    lua = re.search(r"```lua\n.*?\n```", readme_text[idx:], flags=re.DOTALL)
    if idx == -1 or not lua:
        raise RuntimeError("Could not find the Amber Lua snippet in README.md")
    rest = readme_text[idx + lua.end():]
    m = re.search(r"```sh\n(.*?)\n```", rest, flags=re.DOTALL)
    if not m:
        raise RuntimeError("Could not find the ```sh install steps after the Amber Lua snippet in README.md")
    return [shlex.split(line) for line in m.group(1).splitlines() if line.strip() and not line.lstrip().startswith("#")]


def check_amber_install_order(steps: list, repo: str) -> None:
    """Amber only installs plugins the loaded config declares: reload, then install, then check."""
    want = [["rex", "config", "reload"], ["amber", "install", repo], ["rex", "config", "check"]]
    if steps != want:
        raise AssertionError(f"README Amber steps must be exactly {want} in that order, got {steps}")


def run_cmd(cmd, *, env, cwd=None, timeout=120, check=True):
    res = subprocess.run(
        cmd,
        env=env,
        cwd=cwd,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=timeout,
    )
    if check and res.returncode != 0:
        raise RuntimeError(
            f"Command {cmd!r} failed (rc={res.returncode}):\nSTDOUT:\n{res.stdout}\nSTDERR:\n{res.stderr}"
        )
    return res


def test_public_curl_installer(root: Path, base_path: str):
    curl_home = root / "curl-home"
    plugin_dir = root / "curl-composer"
    curl_home.mkdir(mode=0o700)
    curl_env = {
        "HOME": str(curl_home),
        "PATH": base_path,
        "SHELL": "/bin/sh",
        "TMPDIR": str(root),
        "LC_ALL": "C",
        "GIT_TERMINAL_PROMPT": "0",
        "NO_BUILD": "1",
        "REX_COMPOSER_DIR": str(plugin_dir),
    }

    installer_path = root / "install-rex-composer.sh"
    run_cmd(
        [
            "curl",
            "-fsSL",
            *CURL_RETRY,
            "https://raw.githubusercontent.com/andrew-bierman/rex-composer/main/install.sh",
            "-o",
            str(installer_path),
        ],
        env=curl_env,
        timeout=60,
    )
    run_cmd(["bash", str(installer_path)], env=curl_env, timeout=120)

    if not (plugin_dir / ".git").is_dir():
        raise AssertionError(f"Expected cloned plugin repo at {plugin_dir}")

    tag = run_cmd(
        ["git", "-C", str(plugin_dir), "describe", "--tags", "--exact-match"],
        env=curl_env,
        timeout=15,
    ).stdout.strip()
    if not tag.startswith("v"):
        raise AssertionError(f"Expected checkout at a v* release tag, got {tag!r}")
    print(f"PASS rex-composer public curl installer E2E (NO_BUILD=1, tag {tag})", flush=True)


def test_amber_readme_snippet(repo_root: Path, root: Path, rex_bin: str):
    socket_path = root / "rex.sock"
    socket_limit = 107 if sys.platform.startswith("linux") else 103
    if len(os.fsencode(socket_path)) > socket_limit:
        raise SystemExit(f"Socket path too long ({len(os.fsencode(socket_path))}): {socket_path}")

    endpoint = f"unix://{socket_path}"
    init_lua = root / "init.lua"
    snippet = extract_amber_lua_snippet((repo_root / "README.md").read_text(encoding="utf-8"))
    if "^0.2." in snippet:
        raise AssertionError(f"README Amber snippet still has stale ^0.2.x version:\n{snippet}")
    init_lua.write_text(snippet, encoding="utf-8")
    steps = extract_amber_shell_steps((repo_root / "README.md").read_text(encoding="utf-8"))
    check_amber_install_order(steps, "andrew-bierman/rex-composer")

    (root / "bin").mkdir()
    env = {
        "HOME": str(root),
        "PATH": f"{root}/bin:{os.environ.get('PATH', os.defpath)}",
        "SHELL": "/bin/sh",
        "TMPDIR": str(root),
        "LC_ALL": "C",
        "REX_SERVER": endpoint,
        "GIT_TERMINAL_PROMPT": "0",
        "CARGO_BUILD_JOBS": os.environ.get("CARGO_BUILD_JOBS", "3"),
        "RUSTUP_HOME": os.environ.get("RUSTUP_HOME", str(Path.home() / ".rustup")),
        "CARGO_HOME": os.environ.get("CARGO_HOME", str(Path.home() / ".cargo")),
    }
    if "RUSTUP_TOOLCHAIN" in os.environ:
        env["RUSTUP_TOOLCHAIN"] = os.environ["RUSTUP_TOOLCHAIN"]

    for name in ("CONFIG", "CACHE", "DATA", "STATE", "RUNTIME"):
        d = root / name.lower()
        d.mkdir(mode=0o700)
        env[f"XDG_{name}_HOME" if name != "RUNTIME" else "XDG_RUNTIME_DIR"] = str(d)

    for cfg_link in (root / "config/rex/init.lua", root / ".config/rex/init.lua"):
        cfg_link.parent.mkdir(parents=True, exist_ok=True)
        cfg_link.symlink_to(init_lua)

    cli = [rex_bin, "--server", endpoint, "--autostart=false", "--timeout=5s"]
    shim = root / "bin/rex"
    shim.write_text(f'#!/bin/sh\n[ -S {shlex.quote(str(socket_path))} ] || exit 4\nexec {shlex.join(cli)} "$@"\n')
    shim.chmod(0o700)

    amber_installer = root / "install-amber.sh"
    run_cmd(
        ["curl", "-fsSL", *CURL_RETRY, "https://raw.githubusercontent.com/rawnly/amber/main/install.sh", "-o", str(amber_installer)],
        env=env,
        timeout=60,
    )
    run_cmd(["sh", str(amber_installer)], env=env, timeout=120)

    amber_bin = root / ".local/share/rex/amber/bin/amber"
    amber_lua = root / ".local/share/rex/amber/amber.lua"
    if not amber_lua.is_file() or not amber_bin.is_file():
        raise AssertionError("Amber installer did not create amber.lua and bin/amber")
    env["PATH"] = f"{amber_bin.parent}:{env['PATH']}"

    with (root / "rex.log").open("w+") as log:
        server = subprocess.Popen(
            [
                rex_bin,
                "--autostart=false",
                "server",
                "run",
                "--listen",
                endpoint,
                "--config",
                str(init_lua),
                "--state-dir",
                str(root / "server"),
                "--block-dir",
                str(root / "blocks"),
                "--restore=false",
                "--tailscale=false",
                "--no-fs",
                "--log-level=warn",
            ],
            env=env,
            cwd=root,
            stdin=subprocess.DEVNULL,
            stdout=log,
            stderr=log,
            start_new_session=True,
        )
        try:
            deadline = time.monotonic() + 5
            while not (socket_path.exists() and stat.S_ISSOCK(socket_path.stat().st_mode)):
                if server.poll() is not None or time.monotonic() >= deadline:
                    raise RuntimeError("Disposable Rex server did not start")
                time.sleep(0.05)

            # Run the README's install steps verbatim, in the README's order.
            for step in steps:
                if step[:2] == ["amber", "install"]:
                    run_cmd(step + ["--plain"], env=env, timeout=600)
                elif step == ["rex", "config", "check"]:
                    check_res = run_cmd(step, env=env, check=False)
                    combined = check_res.stdout + check_res.stderr
                    if check_res.returncode != 0:
                        raise AssertionError(f"rex config check failed (rc={check_res.returncode}):\n{combined}")
                    for forbidden in ("module amber not found", "attempt to index a non-table object(nil)"):
                        if forbidden in combined:
                            raise AssertionError(f"rex config check reported {forbidden!r}:\n{combined}")
                else:
                    run_cmd(step, env=env)

            check_json = json.loads(run_cmd(["rex", "config", "check", "--json"], env=env).stdout)
            if check_json.get("exists") is not True or check_json.get("diagnostics"):
                raise AssertionError(f"Unexpected config check JSON: {check_json}")

            list_out = run_cmd(["amber", "list", "--plain"], env=env).stdout
            if "No plugins declared" in list_out or "andrew-bierman/rex-composer" not in list_out:
                raise AssertionError(f"Unexpected amber list output:\n{list_out}")

            actions_json = json.loads(run_cmd(["rex", "actions", "--json"], env=env).stdout)
            action_names = {a.get("name") for a in actions_json.get("actions", actions_json) if isinstance(a, dict)}
            if "composer_open" not in action_names:
                raise AssertionError(f"Missing 'composer_open' action in rex actions: {sorted(action_names)}")

            composer_bin = root / "data/rex/plugins/.amber/bin/rex-composer"
            if not (composer_bin.is_file() and os.access(composer_bin, os.X_OK)):
                raise AssertionError(f"Missing built rex-composer binary at {composer_bin}")
            ver_out = run_cmd([str(composer_bin), "--version"], env=env).stdout
            if not ver_out.strip():
                raise AssertionError("rex-composer --version returned empty output")
        except Exception:
            log.seek(0)
            sys.stderr.write(log.read())
            raise
        finally:
            stop(server)

    print("PASS rex-composer README Amber snippet E2E (verbatim snippet, real Rex + Amber install)", flush=True)


def main():
    repo_root = Path(__file__).resolve().parent.parent
    rex_bin = shutil.which("rex")
    if not rex_bin:
        raise SystemExit("rex binary not found on PATH")
    rex_bin = os.path.abspath(rex_bin)

    with scratch_directory() as tmp:
        root = Path(tmp)
        test_amber_readme_snippet(repo_root, root, rex_bin)
        test_public_curl_installer(root, os.environ.get("PATH", os.defpath))


if __name__ == "__main__":
    main()
