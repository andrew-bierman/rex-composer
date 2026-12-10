# rex-composer

A multi-line input editor for [Rex](https://www.superlogical.com/rex/docs/) that opens in a split and sends what you write to the pane you came from.

## Why

A terminal prompt is a poor place to write a long prompt for Claude Code or Codex. You cannot edit it well, you cannot search what you sent last week, and one stray Enter sends it half-written. rex-composer gives you a real editor with undo, fuzzy history search and a send step that knows what the target pane is running.

```
 -> claude [agent:claude]  ~/Code/demo       <- target pane: process, kind, cwd
┌ compose ──────────────────────────────────┐
│Refactor the parser so errors carry spans. │
│Keep the public API the same.              │
└───────────────────────────────────────────┘
 Enter send  S-Enter/A-Enter/C-j newline  C-o send w/o Enter  C-r history ...
```

## Install

You need:

- Linux with Rex 1.0.1 (API 31), the version used for source-install verification. Check your Rex version with `rex version`.
- Git and [mise](https://mise.jdx.dev), which installs the pinned Rust toolchain.

One command clones the plugin into `~/.local/share/rex-plugins/rex-composer` (latest `v*` tag, else the default branch), builds and installs the sidecar when `mise` is on your `PATH`, and prints the `init.lua` snippet. It never edits `init.lua`.

```sh
curl -fsSL https://raw.githubusercontent.com/andrew-bierman/rex-composer/main/install.sh | bash
```

Or, from a clone: `bash install.sh`. Re-running it updates the checkout. Pin a version with `REF=v0.1.0 bash install.sh`. Skip the Rust build with `NO_BUILD=1 bash install.sh` (it then prints the build commands). Other overrides: `REX_COMPOSER_DIR`, `REPO_URL`, `PREFIX`. The `curl` one-liner has not been tested yet.

<details>
<summary>Manual install</summary>

```sh
git clone https://github.com/andrew-bierman/rex-composer ~/.local/share/rex-plugins/rex-composer
cd ~/.local/share/rex-plugins/rex-composer
mise trust
mise install
mise run install        # builds a release binary, copies it to ~/.local/bin/rex-composer
```

`mise run install` copies the binary to `$PREFIX/bin`. `PREFIX` defaults to `~/.local`. The plugin looks for `~/.local/bin/rex-composer`. If you use another `PREFIX`, set `bin` below.

</details>

Run `rex-composer --version` to check the installed binary. Run `git rev-parse --short HEAD` in the clone to identify the Lua plugin and the source used for the build.

Add this to your Rex `init.lua`. Nothing edits it for you (the installer prints it).

```lua
dofile(os.getenv("HOME") .. "/.local/share/rex-plugins/rex-composer/lua/rex_composer.lua")
  .setup{ key = "ctrl+alt+e" }   -- key is optional
```

Check and reload the file you just edited:

```sh
rex config check
rex config reload
```

The snippet adds one binding and one action when you set `key`. Run `rex actions | grep composer_open` to confirm the running server loaded the action.

## Quick start

Focus a pane, then press `Ctrl+Alt+E` (or run `rex do composer_open` from the pane). A split opens below. Type, then press `Enter` to send the text to the pane above and press Enter there. Press `Shift+Enter` for a new line.

To try it without touching your config, run this from inside a pane:

```sh
rex do ~/.local/share/rex-plugins/rex-composer/init.lua --action composer_open
```

This uses the binary at `~/.local/bin/rex-composer`. For another location, set `REX_COMPOSER_BIN=/path/to/rex-composer` in the same command.

## Action and keys

The Rex action is `composer_open`. It takes three optional arguments: `ratio` (the share of the space the original pane keeps, for example `ratio=0.6`), `after` (`close` or `stay`), and `editor` (`"auto"`, `"builtin"`, `"edit"`, `"msedit"`, `"micro"`, `"fresh"`, or a custom command). Example: `rex do composer_open after=stay editor=micro`.

| Key | Does |
| --- | --- |
| `Enter` | Send the text to the target and press Enter there. |
| `Ctrl+O` | Send without pressing Enter. |
| `Shift+Enter` | New line (needs the kitty keyboard protocol, which Rex supports). |
| `Alt+Enter`, `Ctrl+J` | New line, for terminals that cannot send Shift+Enter. |
| `Ctrl+R` | Fuzzy history search. Enter loads the pick into the editor. It never sends. |
| `Up` on the first line, `Down` on the last | Browse history, then return to your draft. |
| `Ctrl+Z`, `Ctrl+Y` | Undo, redo. |
| `Esc`, `Ctrl+C` | Cancel. With an unsent draft, press twice. |
| Paste | Multi-line paste goes in as written. |

Everything else is the editor default (arrows, Home/End, word moves, `Ctrl+W`, `Ctrl+K`) from [ratatui-textarea](https://crates.io/crates/ratatui-textarea).

Sidecar-only flags: `--shell-history FILE` (repeatable, replaces the default bash, zsh and fish history files) and `--no-shell-history`.

## Configuration

`setup{}` options, all optional. Each becomes a sidecar flag.

| Option | Default | Meaning |
| --- | --- | --- |
| `action` | `"composer_open"` | Action name (lowercase letters, digits, underscores). |
| `key` | none | Key to bind to the action with `rex.bind`. |
| `bin` | `~/.local/bin/rex-composer` | Sidecar binary. A bare name such as `rex-composer` is looked up in the Rex server's `PATH`. |
| `ratio` | `0.75` | Share of the space the original pane keeps. |
| `after` | `"close"` | `"close"`: refocus the origin and exit. `"stay"`: clear and wait for the next command. |
| `confirm` | `"auto"` | `"auto"`, `"always"` or `"never"`. See How it works. |
| `enter` | `true` | `false`: plain Enter only pastes, without pressing Enter in the target. |
| `enter_delay_ms` | `80` | Pause between the paste and the Enter key. |
| `agents` | `{}` | Extra process names to treat as agents. |
| `ledger_dir` | `~/.local/share/rex-ledger` | rex-ledger data directory. |
| `history_file` | `~/.local/share/rex-composer/history.jsonl` | The composer's own history. |
| `no_history` | `false` | `true`: never write the composer's own history. |
| `editor` | `"auto"` | `"auto"` (`edit`/`msedit` -> `micro` -> `fresh` -> `$VISUAL`/`$EDITOR`, else built-in), `"builtin"`, or an explicit editor command/path. |

## How it works

The Lua side registers one action. It splits the pane and starts a Rust sidecar (ratatui) in the split, passing it the origin block id. The sidecar drives the origin pane through `rex api call` and `rex send-key`. [docs/DESIGN.md](docs/DESIGN.md) says why it is a sidecar and records the Rex behaviour it depends on.

A send does this:

1. Asks the target pane what is running (`process`) and whether bracketed paste is on (`modes`).
2. Removes ESC and other control characters (not newline or tab), so text like `ESC[201~` cannot end the target's paste early. If anything was removed, it asks first and says how many.
3. Sends one `paste` event. The JSON body goes to `rex api call` on stdin, not argv.
4. If Enter is wanted, waits `enter_delay_ms`, then runs `rex send-key enter`.
5. Records the text in history, then closes or stays.

If the paste fails, the draft is kept and an error shows. If the paste lands but Enter fails, the text counts as sent and the composer offers Enter only. It never pastes the same text twice.

With `confirm = "auto"` the composer asks before sending when the risk is real:

| Target | Result |
| --- | --- |
| Multi-line to a shell prompt, bracketed paste on | Send. |
| Multi-line to claude, codex, gemini or opencode, bracketed paste on | Send. |
| Single line to a shell prompt or known agent | Send. |
| Other foreground program, or unknown (even one line) | Ask. It may be vim, a password prompt or a REPL. |
| Multi-line to any target with bracketed paste off | Ask. Each newline would run as Enter. |

Agent detection is exact: the foreground executable name (or argv0) is an agent name, or `node`, `bun` or `deno` runs a script named for the agent or installed in an agent's npm package. A shell running a script, and lookalikes such as `claude-deploy.sh`, count as "running" and ask.

### History

`Ctrl+R` searches newest first, with the target's cwd ranked higher. Sources: the composer's own history (`c`), [rex-ledger](https://github.com/andrew-bierman/rex-ledger) command records (`l`, schema in [docs/LEDGER-SCHEMA.md](docs/LEDGER-SCHEMA.md)), and bash, zsh (extended format) and fish history files (`s`). Duplicates are dropped.

Sends are saved in **plaintext** in `history.jsonl`, like a shell history file.

- The file is created `0600` and its directory `0700`. An older, looser file is tightened on the next write.
- A send is recorded only when the target is a shell or a known agent. Text typed at a password or token prompt is not saved.
- Text that starts with a space is not saved, like bash `HISTCONTROL=ignorespace`.
- `no_history = true` turns recording off.

Search also **shows** your shell history files and the ledger. An old `export TOKEN=...` line will appear in the search view. Use `--no-shell-history` where that matters. Nothing is size-capped or redacted by pattern.

## Tests

```sh
mise run test           # unit tests
mise run check          # fmt, clippy, unit tests, rex config check
mise run build
mkdir -p "$HOME/.cache/rex-composer/tmp"
TMPDIR="$HOME/.cache/rex-composer/tmp" scripts/smoke.sh
```

The smoke test needs Python 3.9+, a built sidecar, and a Rex executable on PATH whose `server run --help` lists `--no-fs`. Use Rex 1.0.1 (API 31) to reproduce the Linux x86-64 run, which passed all 28 assertions. With `TMPDIR` unset, the fixture creates `$HOME/.cache/rex-composer/tmp` and uses it for scratch space. Set `TMPDIR` to a short, existing SSD-backed directory when the cache is on another filesystem, its resolved path contains a colon, or the socket path would be too long. The fixture checks the resolved scratch path for colons and the full socket path for length before invoking Rex. Set `REX_COMPOSER_BIN` to test an installed binary.

In earlier macOS verification with Rex preview.25 (API 24), the mode-off fixture observed zero bytes on cancellation and exactly one confirmed paste without a trailing Enter.

`scripts/smoke.sh` starts a fresh local Rex server with a private Unix socket, temporary home, explicit config, and restore disabled. It drives the real sidecar in fake terminal panes, checks the status screens and recorded bytes, and verifies session and server cleanup.

## Limitations and what is untested

All unit tests use a fake `rex` and fake pane output. Only `scripts/smoke.sh` talks to a real Rex server, and only in a throwaway session with no client attached.

### Untested

- **a real GUI keyboard.** The smoke test sends keys with `rex send-key`, which Rex encodes for the pane's keyboard mode. Shift+Enter worked that way. A physical keyboard through a Rex client was not tried. Without the kitty protocol the sidecar drops Shift+Enter (crossterm does not parse the `ESC[27;2;13~` form). Use Alt+Enter or Ctrl+J.
- **the newline fallbacks and extra redo keys in a real terminal.** `Alt+Enter`, `Ctrl+J`, `Alt+Z` and `Ctrl+Shift+Z` are covered by unit tests only.
- **mode-off send with trailing Enter.** The macOS preview.25 smoke verifies the confirmed paste without a trailing Enter. It captures the carriage return Rex emits for the embedded newline and checks for duplicate bytes.
- **terminal restore after a panic or signal**, nested-composer refusal, and the Enter-only retry against a real server. Unit tests use a mock.
- **real agents.** Only `tests/smoke/claude`, a fake that logs the bytes it receives, was used. It confirmed one bracketed paste plus Enter. How Claude Code, Codex, Gemini CLI or opencode treat that (paste folding, Enter timing, `enter_delay_ms`) is unknown. The node-script agent fixture is synthetic.
- **resizing and split sizing.** The throwaway session has no client, so every pane was 80x24 and `ratio` had no visible effect. Layout is checked only by a unit render at 60x8.
- **focus with a real client.** Closing refocuses the origin pane. In the smoke session focus returned, but no client was attached.
- **zsh and fish files, and the real ledger.** Only fixtures. One ledger line is copied from rex-ledger's docs. rex-ledger's schema is not final, and no ledger written by a running hook was read. The adapter reads `<dir>/commands/*.jsonl` with millisecond `ts`.
- **the file watcher** that marks history stale when the ledger changes.
- **`rex.bind` through `key`.** `rex config check` accepts it. The smoke test only used `rex do`. A key-bound function gets 5 seconds; this one needs well under 1.

### Known limits

- **Mouse is not used.** Mouse capture stays off so terminal selection and copy work.
- Same session only. The sidecar talks to the server it started on. Remote servers (`-S`) and cross-session targets are not handled.
- A paste lands after anything already typed at the target's prompt.
- bash stores multi-line commands as separate lines, so those cannot be rebuilt.
- Current live-smoke verification covers Linux x86-64 with Rex 1.0.1 (API 31). The encoding rules in [DESIGN.md](docs/DESIGN.md) reflect the original preview.22 integration. Windows integration still needs testing.

## Related projects

- [rex-ledger](https://github.com/andrew-bierman/rex-ledger): command ledger for Rex. The composer reads it for history.
- [rex-blocks](https://github.com/andrew-bierman/rex-blocks): command blocks shown in a small terminal UI next to the pane.
- [rex-status](https://github.com/andrew-bierman/rex-status): shell wrappers that report progress for long-running tools to your Rex tab.
- [rex-broadcast](https://github.com/andrew-bierman/rex-broadcast): send text or a command to several panes at once.
- [rex-worktree-ops](https://github.com/andrew-bierman/rex-worktree-ops): per-worktree ports, database name and Redis namespace.
- [rex-fleet](https://github.com/andrew-bierman/rex-fleet): run one command on all your Rex hosts.
- [rex-markdown](https://github.com/andrew-bierman/rex-markdown): show a Markdown file in a split and keep it updated.

## License

GPL-3.0-or-later. See [LICENSE](LICENSE). Forks are welcome; derivative works must remain open source under the same license.
