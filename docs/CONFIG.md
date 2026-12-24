# Configuration and how it works

## Configuration

`setup{}` options, all optional. Each becomes a sidecar flag.

| Option | Default | Meaning |
| --- | --- | --- |
| `action` | `"composer_open"` | Action name (lowercase letters, digits, underscores). |
| `key` | none | Key to bind to the action with `rex.bind`. |
| `bin` | `~/.local/bin/rex-composer` | Sidecar binary. A bare name such as `rex-composer` is looked up in the Rex server's `PATH`. A name ending in `-pixel` applies to the pixel renderer only, any other name to the TUI only. |
| `ratio` | `0.75` | Share of the space the original pane keeps. |
| `after` | `"close"` | `"close"`: refocus the origin and exit. `"stay"`: clear and wait for the next command. |
| `confirm` | `"auto"` | `"auto"`, `"always"` or `"never"`. See How it works. |
| `enter` | `true` | `false`: plain Enter only pastes, without pressing Enter in the target. |
| `enter_delay_ms` | `80` | Pause between the paste and the Enter key. |
| `agents` | `{}` | Extra process names to treat as agents. |
| `ledger_dir` | `~/.local/share/rex-ledger` | rex-ledger data directory. |
| `history_file` | `~/.local/share/rex-composer/history.jsonl` | The composer's own history. |
| `no_history` | `false` | `true`: never write the composer's own history. |
| `mouse` | `true` | `false`: leave mouse capture off, so the terminal's own selection works without `Shift`. |
| `editor` | `"auto"` | `"auto"` (`edit`/`msedit` -> `micro` -> `fresh` -> `$VISUAL`/`$EDITOR`, else built-in), `"builtin"`, or an explicit editor command/path. |

## How it works

The Lua side registers one action. It splits the pane and starts a Rust sidecar (ratatui) in the split, passing it the origin block id. The sidecar drives the origin pane through `rex api call` and `rex send-key`. [DESIGN.md](DESIGN.md) says why it is a sidecar and records the Rex behaviour it depends on.

A send does this:

1. Asks the target pane what is running (`process`) and whether bracketed paste is on (`modes`).
2. Removes ESC and other control characters (not newline or tab), so text like `ESC[201~` cannot end the target's paste early. If anything was removed, it asks first and says how many.
3. Sends one `paste` event. The JSON body goes to `rex api call` on stdin, not argv.
4. If Enter is wanted, waits `enter_delay_ms`, then runs `rex send-key enter`.
5. Records the text in history, then closes or stays.

If the paste fails, the draft is kept and an error shows. If the paste lands but Enter fails, the text counts as sent and the composer offers Enter only. It never pastes the same text twice.

If the target changes while a confirmation is open, `y` sends nothing and keeps the draft. With an external editor, a draft that was not sent stays in `~/.cache/rex-composer/drafts` and the message names the file. A `rex` call that gets no answer in 10 seconds counts as failed; the message says it may still have taken effect.

With `confirm = "auto"` the composer asks before sending when the risk is real:

| Target | Result |
| --- | --- |
| Multi-line to a shell prompt, bracketed paste on | Send. |
| Multi-line to claude, codex, gemini or opencode, bracketed paste on | Send. |
| Single line to a shell prompt or known agent | Send. |
| Other foreground program, or unknown (even one line) | Ask. It may be vim, a password prompt or a REPL. |
| Multi-line to any target with bracketed paste off | Ask. Each newline would run as Enter. |

Agent detection is exact: the foreground executable name (or argv0) is an agent name, or `node`, `bun` or `deno` runs a script named for the agent or installed in an agent's npm package. A shell running a script, and lookalikes such as `claude-deploy.sh`, count as "running" and ask.

## History

`Ctrl+R` searches newest first, with the target's cwd ranked higher. Sources: the composer's own history (`c`), [rex-ledger](https://github.com/andrew-bierman/rex-ledger) command records (`l`, schema in [LEDGER-SCHEMA.md](LEDGER-SCHEMA.md)), and bash, zsh (extended format) and fish history files (`s`). Duplicates are dropped.

Sends are saved in **plaintext** in `history.jsonl`, like a shell history file.

- The file is created `0600` and its directory `0700`. An older, looser file is tightened on the next write.
- A send is recorded only when the target is a shell or a known agent. Text typed at a password or token prompt is not saved.
- Text that starts with a space is not saved, like bash `HISTCONTROL=ignorespace`.
- `no_history = true` turns recording off.

Search also **shows** your shell history files and the ledger. An old `export TOKEN=...` line will appear in the search view. Use `--no-shell-history` where that matters. Nothing is size-capped or redacted by pattern.
