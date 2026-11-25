# rex-composer

A Warp-style multi-line composer for [Rex](https://www.superlogical.com/rex/docs/).
One action opens a small split below the pane you are in. You write a command
or a prompt in a real multi-line editor, then send it to the pane you came from.
Composing a prompt for Claude Code or Codex in another pane is the main use.

```
 -> claude [agent:claude]  ~/Code/demo       <- target pane: process, kind, cwd
┌ compose ──────────────────────────────────┐
│Refactor the parser so errors carry spans. │
│Keep the public API the same.              │
└───────────────────────────────────────────┘
 Enter send  S-Enter/A-Enter/C-j newline  C-o send w/o Enter  C-r history ...
```

It is a Rust sidecar (ratatui) plus about 100 lines of Lua. See
[docs/DESIGN.md](docs/DESIGN.md) for why a sidecar, what the spike found, and
the roadmap.

## Install

Needs Rex (developed against 0.1.0-preview.22) and [mise](https://mise.jdx.dev).

```sh
git clone <this repo> ~/Code/rex-composer && cd ~/Code/rex-composer
mise run install        # builds release, installs ~/.local/bin/rex-composer
```

Then, in your Rex config, put `lua/rex_composer.lua` beside your `init.lua`
(a symlink works) and add:

```lua
require("rex_composer").setup{ key = "ctrl+alt+e" }   -- key is optional
```

Check it: `rex config check init.lua`. Try it without touching your config:
`rex do ~/Code/rex-composer/init.lua --action composer_open` from inside a pane.

The server looks up `bin` in its own `PATH`, so the default is
`$HOME/.local/bin/rex-composer`. Set `bin` if you installed elsewhere.

## Config

`setup{}` options (all optional). Each becomes a sidecar flag.

| Option | Default | Meaning |
| --- | --- | --- |
| `action` | `"composer_open"` | Action name (lowercase letters, digits, underscores). |
| `key` | none | Key to bind to the action with `rex.bind`. |
| `bin` | `~/.local/bin/rex-composer` | Sidecar binary. |
| `ratio` | `0.75` | Share of the space the original pane keeps. |
| `after` | `"close"` | `"close"`: refocus origin and exit. `"stay"`: clear and wait for the next command. |
| `confirm` | `"auto"` | `"auto"`, `"always"` or `"never"`. See below. |
| `enter` | `true` | `false`: plain Enter only pastes, without pressing Enter in the target. |
| `enter_delay_ms` | `80` | Pause between the paste and the Enter key. |
| `agents` | `{}` | Extra process names to treat as agents. |
| `ledger_dir` | `~/.local/share/rex-ledger` | rex-ledger data directory. |
| `history_file` | `~/.local/share/rex-composer/history.jsonl` | Composer's own history. |
| `no_history` | `false` | `true`: never write the composer's own history. |

The action also takes `after=stay` and `ratio=0.6` arguments:
`rex do composer_open after=stay`.

Sidecar-only flags: `--shell-history FILE` (repeatable, replaces the default
`~/.bash_history`, `~/.zsh_history`, fish history), `--no-shell-history`.

## Keys

| Key | Action |
| --- | --- |
| `Enter` | Send the text to the target and press Enter there. |
| `Ctrl+O` | Send without pressing Enter (reverse of the `enter` option). |
| `Shift+Enter` | New line (needs the kitty keyboard protocol, which Rex supports). |
| `Alt+Enter`, `Ctrl+J` | New line, for terminals that cannot send Shift+Enter (unit-tested only, see Limitations). |
| `Ctrl+R` | Fuzzy history search. Enter loads the pick into the editor. It never sends. |
| `Up` on the first line, `Down` on the last | Browse history, then return to your draft. |
| `Ctrl+Z` / `Ctrl+Y` | Undo / redo (also `Alt+Z`, `Ctrl+Shift+Z` for redo, unit-tested only). |
| `Esc`, `Ctrl+C` | Cancel. With an unsent draft, press twice. |
| Paste | Multi-line paste goes in as written. |

Everything else is the editor's default (arrows, Home/End, word moves, `Ctrl+W`,
`Ctrl+K`, ...), from [ratatui-textarea](https://crates.io/crates/ratatui-textarea).

## What a send does

1. Probes the target with the terminal block methods `process` and `modes`.
2. Sends one `paste` input event with `block.event`. As observed on Rex
   0.1.0-preview.22 (not stated in the Rex docs, which only say the payload is
   `{"text"}`), the server wraps it in bracketed paste when the target asked for
   it, and otherwise sends raw text with newlines as Enter. Likewise `rex send`
   and `block.method write` were seen not to bracket text. Only the bracketed
   case was checked end to end; the non-bracketed encoding was never sent and
   read back.
   Before sending, ESC and other control characters (everything except newline
   and tab) are removed, so text such as `ESC[201~` cannot end the target's
   bracketed paste early. When anything is removed the send asks for
   confirmation (unless `--confirm never`) and says how many were removed. The
   JSON body goes to `rex api call` on stdin, not argv, so it is not visible in
   `ps` or `/proc` and has no 128 KiB argument cap.
3. If Enter is wanted: waits `enter_delay_ms`, then `rex send-key enter`.
4. Records the text in the composer's history, then closes or stays.

If the paste fails the draft is kept and an error is shown. If the paste lands
but Enter fails, the text counts as sent (it is recorded) and the composer offers
Enter only; it never pastes the same text twice.

**Confirmation** (`confirm = "auto"`):

| Target | Result |
| --- | --- |
| Multi-line to a shell prompt, bracketed paste on | Send, no question. |
| Multi-line to a known agent (claude, codex, gemini, opencode), bracketed paste on | Send, no question. |
| Single line to a shell prompt or known agent | Send, no question. |
| Other foreground program, or unknown (even one line) | Ask: it may be vim, a password prompt or a REPL. |
| Multi-line to any target with bracketed paste off | Ask: each newline would run as Enter. |

Detection is exact: a foreground whose executable name (or argv0) is an agent
name, or a `node`/`bun`/`deno` run of a script named for the agent or installed
in an agent's npm package, is an agent. `bash`, `zsh`, `fish` and friends without
a script are shells. A shell running a script, and lookalikes such as
`claude-deploy.sh` or `python3 gemini_test.py`, are "running" and ask.

## History

`Ctrl+R` searches, newest first with the target's cwd ranked higher:
the composer's own submissions, rex-ledger command records (via the versioned
adapter in [docs/LEDGER-SCHEMA.md](docs/LEDGER-SCHEMA.md); the real ledger's
layout differed from the first draft and the adapter now reads
`<dir>/commands/*.jsonl` with millisecond `ts`, but a real ledger is untested), then bash, zsh
(extended format) and fish history files. Duplicates are dropped. The list
shows `c`, `l` or `s` for the source and `(+N lines)` for multi-line entries.

### Secrets and history

Sends are saved in **plaintext** in `history.jsonl`, so treat it like a shell
history file. What the composer does about that:

- The file is created `0600` and its directory `0700` (an older, looser file is
  tightened on the next write).
- A send is recorded only when the target is a shell or a known agent. Text typed
  to a password or token prompt (a "running" or "unknown" target) is not saved.
- Text that starts with a space is not saved, like bash's `HISTCONTROL=ignorespace`.
  Use it for one-off secrets typed at a shell.
- `--no-history` (Lua `no_history = true`) turns recording off.

Search also **displays** `~/.bash_history`, `~/.zsh_history`, fish history and
the ledger, so an old `export TOKEN=...` line shows on screen in the search
view. Use `--no-shell-history` where that matters. Nothing is size-capped or
redacted by pattern.

## Tests

```sh
mise run check              # fmt, clippy, unit tests, rex config check (run it in the background)
mise run build && scripts/smoke.sh   # live-server smoke test
```

`scripts/smoke.sh` creates a throwaway session labelled `spike-rex-composer`,
drives the real sidecar with `rex send` / `rex send-key`, reads results back with
`rex capture`, and kills the session on exit. Last run: 21 of 21 checks passed
against Rex 0.1.0-preview.22. Unit tests: 53, covering target classification,
the send/confirm rules, all history formats, the ledger adapter, key handling,
and a render in a tiny pane.

## Limitations and what is UNTESTED

Be careful with these claims; they are the honest edge of what was verified.

- **UNTESTED: a real GUI keyboard.** Keys in the smoke test come from
  `rex send-key`, which Rex encodes for the pane's keyboard mode. Shift+Enter
  worked that way. A physical keyboard through a Rex client was not tried.
  Without the kitty protocol, Shift+Enter is dropped by the sidecar (crossterm
  does not parse the `ESC[27;2;13~` form); use Alt+Enter or Ctrl+J.
- **UNTESTED: the newline fallbacks and extra redo keys in a real terminal.**
  `Alt+Enter` and `Ctrl+J` (the documented workaround when Shift+Enter is
  dropped) were only unit tested (`alt_enter_and_ctrl_j_are_newline_fallbacks` in
  `src/app.rs`), as were `Alt+Z` and `Ctrl+Shift+Z` redo
  (`alt_z_and_ctrl_shift_z_also_redo`). No real terminal or `rex send-key` ever
  delivered them to the sidecar.
- **UNTESTED: the non-bracketed send path.** Smoke tests only cover the
  bracketed-on case. Sending to a target with bracketed paste off, and reading
  back the bytes, has not been done.
- **UNTESTED: terminal restore after a panic or signal**, nested-composer
  refusal, and the Enter-only retry against a real server. Unit tests use a mock.
- **UNTESTED: real agents.** Only `tests/smoke/claude`, a fake that logs the
  bytes it receives, was used. It confirmed one bracketed paste plus Enter. How
  Claude Code, Codex, Gemini CLI or opencode treat that (paste folding, Enter
  timing, `enter_delay_ms`) is unknown. Agent detection is by process name; the
  node-script fixture is synthetic.
- **UNTESTED: resizing and split sizing.** The throwaway session has no client,
  so every pane was 80x24 and `ratio` had no visible effect. Layout is verified
  only by a unit render at 60x8.
- **Mouse is not used.** Mouse capture stays off so you can select and copy text
  with your terminal. Nothing about the mouse was tested in the sidecar.
- **UNTESTED: focus with a real client.** Closing refocuses the origin pane
  (`session.focus_block`); in the smoke session the active-window focus did
  return, but no client was attached.
- **UNTESTED: zsh and fish files, and the real ledger.** Only fixtures (one line is copied from rex-ledger's DESIGN.md). Only
  `~/.bash_history` exists on the development machine, and rex-ledger's own
  schema is not final and no ledger had been written by a running hook.
- **UNTESTED: the file watcher** (`notify`) that marks history stale when the
  ledger changes, and `mise run install`.
- **UNTESTED: `rex.bind` via `key`.** `rex config check` accepts it; it was run
  with `rex do` only. A key-bound function gets 5 seconds; this one needs well under 1.
- Same session only. The sidecar talks to the server it was started on. Remote
  servers (`-S`) and cross-session targets are not handled.
- A paste lands after anything already typed at the target's prompt.
- bash stores multi-line commands as separate lines, so those cannot be rebuilt.

## Rex docs this relies on

- [Custom Actions](https://www.superlogical.com/rex/docs/customize/actions.md): `rex.action`, args, `ctx`, limits
- [Keyboard Shortcuts](https://www.superlogical.com/rex/docs/customize/keyboard-shortcuts.md): `rex.bind`
- [Lua API reference](https://www.superlogical.com/rex/docs/reference/lua.md): `rex.exec`, `rex.layout.block`, `rex.session.new_split`, terminal block methods
- [Server API](https://www.superlogical.com/rex/docs/automate/server-api.md) and [API reference](https://www.superlogical.com/rex/docs/reference/api.md): `block.event`, `block.method`, `session.focus_block`
- [CLI](https://www.superlogical.com/rex/docs/automate/cli.md) and [CLI reference](https://www.superlogical.com/rex/docs/reference/cli.md): `rex api call`, `rex send-key`, `rex capture`, `rex do`, `rex config check`

See `docs/solutions/` for recorded lessons (send-path trust boundaries, confirm gaps, terminal restore, ledger drift).

## License

GPL-3.0-only (SPDX: `GPL-3.0-only`). See [LICENSE](LICENSE).
