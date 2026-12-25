# Rex Composer agent guide

Use the repository's pinned Rust toolchain and locked dependencies. Run these from the candidate worktree.

```sh
mise run check
mise run build
mkdir -p "$HOME/.cache/rex-composer/tmp"
TMPDIR="$HOME/.cache/rex-composer/tmp" scripts/smoke.sh
```

`mise run check` runs formatting, Clippy, locked tests, the Lua plugin tests (needs `luajit` on PATH), and local Lua config validation. The live smoke needs Python 3.9+ and a Rex executable on PATH with `server run --no-fs` support. It launches a private server with an isolated home, explicit configuration, restore and Tailscale disabled, and a socket-pinned Rex shim. Wait for the empty-session and stopped-socket messages. Keep verification away from the active Rex service, configuration, and prompts.

Use a short, existing SSD-backed `TMPDIR` whose resolved path contains no colon. The fixture counts the bytes in the full Unix socket path, including the temporary child directory. Use `env -u TMPDIR scripts/smoke.sh` to exercise the default. Use `REX_COMPOSER_BIN` with a disposable install prefix to exercise source distribution. [Release verification](docs/RELEASING.md)

Smoke drives an unattached pane through Rex CLI commands. Record attached-client key, focus, and resize behavior separately from the fixture results. Use harmless prompts and disposable contexts for real-agent verification. [Verification gates](docs/ROADMAP.md)

Before handing a candidate to review, record the source and candidate SHAs, Rex and API versions, Rust version, OS and architecture, and the verification results. Refresh the proof after a change that affects it. Keep credentials, real shell history, and unrelated live Rex state out of artifacts.
