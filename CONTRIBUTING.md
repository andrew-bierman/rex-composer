# Tests and Development

```sh
mise run test           # unit tests
mise run check          # fmt, clippy, unit tests, rex config check
mise run build
mkdir -p "$HOME/.cache/rex-composer/tmp"
TMPDIR="$HOME/.cache/rex-composer/tmp" scripts/smoke.sh
```

The smoke test needs Python 3.9+, a built sidecar, and a Rex executable on PATH whose `server run --help` lists `--no-fs`. Use Rex 1.0.1 (API 31) to reproduce the Linux x86-64 run, which passed all 28 assertions before the mouse and clipboard section was added. With `TMPDIR` unset, the fixture creates `$HOME/.cache/rex-composer/tmp` and uses it for scratch space. Set `TMPDIR` to a short, existing SSD-backed directory when the cache is on another filesystem, its resolved path contains a colon, or the socket path would be too long. The fixture checks the resolved scratch path for colons and the full socket path for length before invoking Rex. Set `REX_COMPOSER_BIN` to test an installed binary.

On macOS the system `/bin/bash` is 3.2, which has no bracketed paste, so sections A and B of the smoke test fail there (the composer correctly asks before pasting). Put a newer bash first on `PATH` (for example `PATH=/opt/homebrew/bin:$PATH scripts/smoke.sh`). The final run of all 35 assertions, including section F (mouse, selection, clipboard), passed this way on macOS arm64 with Rex 1.0.1 (API 31) and a debug build.

In earlier macOS verification with Rex preview.25 (API 24), the mode-off fixture observed zero bytes on cancellation and exactly one confirmed paste without a trailing Enter.

`scripts/smoke.sh` starts a fresh local Rex server with a private Unix socket, temporary home, explicit config, and restore disabled. It drives the real sidecar in fake terminal panes, checks the status screens and recorded bytes, and verifies session and server cleanup.

`tests/workflow-e2e.py` has that server load the repo's own `init.lua` and checks which pane a composer writes to when the focus is on another pane, window or session. `scripts/e2e` runs every real-Rex test, as CI does on each pull request; it builds a debug sidecar first. `mise run lint-lua` runs luacheck, which CI requires.
