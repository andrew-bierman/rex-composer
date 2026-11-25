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

- Rex 0.1.0-preview.22 (the version this was built and tested on)
- [mise](https://mise.jdx.dev), which installs the pinned Rust toolchain

```sh
git clone https://github.com/andrew-bierman/rex-composer ~/.local/share/rex-plugins/rex-composer
cd ~/.local/share/rex-plugins/rex-composer
mise install
mise run install        # builds a release binary, copies it to ~/.local/bin/rex-composer
```

`mise run install` copies the binary to `$PREFIX/bin`. `PREFIX` defaults to `~/.local`. Make sure `~/.local/bin` is on the PATH of the Rex server, or set `bin` below.

Add this to your Rex `init.lua`. Nothing edits it for you.

```lua
dofile(os.getenv("HOME") .. "/.local/share/rex-plugins/rex-composer/lua/rex_composer.lua")
  .setup{ key = "ctrl+alt+e" }   -- key is optional
```

Check it:

```sh
rex config check
```

## Quick start

Focus a pane, then press `Ctrl+Alt+E` (or run `rex do composer_open` from the pane). A split opens below. Type, then press `Enter` to send the text to the pane above and press Enter there. Press `Shift+Enter` for a new line.

To try it without touching your config, run this from inside a pane:

```sh
rex do ~/.local/share/rex-plugins/rex-composer/init.lua --action composer_open
```

## Keys and action

The Rex action is `composer_open`. It takes `ratio=0.6` and `after=stay` arguments, for example `rex do composer_open after=stay`.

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
| `bin` | `~/.local/bin/rex-composer` | Sidecar binary. The server looks it up in its own `PATH`. |
| `ratio` | `0.75` | Share of the space the original pane keeps. |
| `after` | `"close"` | `"close"`: refocus the origin and exit. `"stay"`: clear and wait for the next command. |
| `confirm` | `"auto"` | `"auto"`, `"always"` or `"never"`. See How it works. |
| `enter` | `true` | `false`: plain Enter only pastes, without pressing Enter in the target. |
| `enter_delay_ms` | `80` | Pause between the paste and the Enter key. |
| `agents` | `{}` | Extra process names to treat as agents. |
| `ledger_dir` | `~/.local/share/rex-ledger` | rex-ledger data directory. |
| `history_file` | `~/.local/share/rex-composer/history.jsonl` | The composer's own history. |
| `no_history` | `false` | `true`: never write the composer's own history. |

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

`Ctrl+R` searches newest first, with the target's cwd ranked higher. Sources: the composer's own history (`c`), rex-ledger command records (`l`, schema in [docs/LEDGER-SCHEMA.md](docs/LEDGER-SCHEMA.md)), and bash, zsh (extended format) and fish history files (`s`). Duplicates are dropped.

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
mise run build && scripts/smoke.sh   # live-server smoke test
```

Output of the smoke test from a clean clone on Rex 0.1.0-preview.22 (7 of the 21 checks shown):

```
PASS  A: action opened a split running the composer
PASS  A: shift+enter produced a two-line draft
PASS  A: both lines ran in the origin pane
PASS  A: submission saved to composer history
PASS  B: agent received ONE bracketed paste of both lines, then Enter, no confirm
PASS  C: ledger fixture entry found by fuzzy query
PASS  D: confirmation shown (sleep has bracketed paste off, so newlines would run)
passed=21 failed=0
```

`scripts/smoke.sh` creates a throwaway Rex session called `rex-composer-smoke`, drives the real sidecar with `rex send` and `rex send-key`, reads results back with `rex capture`, and kills the session on exit. Set `SMOKE_SESSION` to change its label.

## Limitations and what is untested

- **Untested: a real GUI keyboard.** The smoke test sends keys with `rex send-key`, which Rex encodes for the pane's keyboard mode. Shift+Enter worked that way. A physical keyboard through a Rex client was not tried. Without the kitty protocol the sidecar drops Shift+Enter (crossterm does not parse the `ESC[27;2;13~` form). Use Alt+Enter or Ctrl+J.
- **Untested: the newline fallbacks and extra redo keys in a real terminal.** `Alt+Enter`, `Ctrl+J`, `Alt+Z` and `Ctrl+Shift+Z` are covered by unit tests only.
- **Untested: the non-bracketed send path.** The smoke test covers bracketed paste on. Sending to a target with it off, and reading back the bytes, was not done. The claim that `rex send` and `block.method write` do not bracket text was observed once and is not in the Rex docs.
- **Untested: terminal restore after a panic or signal**, nested-composer refusal, and the Enter-only retry against a real server. Unit tests use a mock.
- **Untested: real agents.** Only `tests/smoke/claude`, a fake that logs the bytes it receives, was used. It confirmed one bracketed paste plus Enter. How Claude Code, Codex, Gemini CLI or opencode treat that (paste folding, Enter timing, `enter_delay_ms`) is unknown. The node-script agent fixture is synthetic.
- **Untested: resizing and split sizing.** The throwaway session has no client, so every pane was 80x24 and `ratio` had no visible effect. Layout is checked only by a unit render at 60x8.
- **Untested: focus with a real client.** Closing refocuses the origin pane. In the smoke session focus returned, but no client was attached.
- **Untested: zsh and fish files, and the real ledger.** Only fixtures. One ledger line is copied from rex-ledger's docs. rex-ledger's schema is not final, and no ledger written by a running hook was read. The adapter reads `<dir>/commands/*.jsonl` with millisecond `ts`.
- **Untested: the file watcher** that marks history stale when the ledger changes.
- **Untested: `rex.bind` through `key`.** `rex config check` accepts it. The smoke test only used `rex do`. A key-bound function gets 5 seconds; this one needs well under 1.
- **Mouse is not used.** Mouse capture stays off so terminal selection and copy work.
- Same session only. The sidecar talks to the server it started on. Remote servers (`-S`) and cross-session targets are not handled.
- A paste lands after anything already typed at the target's prompt.
- bash stores multi-line commands as separate lines, so those cannot be rebuilt.
- Built and tested only on Linux with Rex 0.1.0-preview.22. The encoding rules in docs/DESIGN.md are observations of that version, not documented behaviour.

Recorded lessons from review passes are in [docs/solutions/](docs/solutions/).

## Related projects

- [rex-ledger](https://github.com/andrew-bierman/rex-ledger): command ledger for Rex. The composer reads it for history.
- [rex-blocks](https://github.com/andrew-bierman/rex-blocks)
- [rex-status](https://github.com/andrew-bierman/rex-status)
- [rex-broadcast](https://github.com/andrew-bierman/rex-broadcast)
- [rex-worktree-ops](https://github.com/andrew-bierman/rex-worktree-ops)
- [rex-fleet](https://github.com/andrew-bierman/rex-fleet)
- [rex-markdown](https://github.com/andrew-bierman/rex-markdown)

## License

GPL-3.0-only. See [LICENSE](LICENSE).
