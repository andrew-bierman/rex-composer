# Configuration and how it works

## Configuration

`setup{}` options, all optional. Each becomes a sidecar flag.

| Option | Default | Meaning |
| --- | --- | --- |
| `action` | `"composer_open"` | Action name (lowercase letters, digits, underscores). |
| `key` | none | Key to bind to the action with `rex.bind`. |
| `bin` | found by name | Sidecar binary. When unset, the copy built with the plugin (Amber), then `rex-composer` in the Rex server's `PATH`, then the usual install directories such as `~/.local/bin`. A bare name is looked up the same way, starting at `PATH`. A name ending in `-pixel` applies to the pixel renderer only, any other name to the TUI only. |
| `ratio` | `0.75` | Share of the space the original pane keeps. |
| `after` | `"close"` | `"close"`: refocus the origin and exit. `"stay"`: clear and wait for the next command. |
| `confirm` | `"auto"` | `"auto"`, `"always"` or `"never"`. See How it works. |
| `enter` | `true` | `false`: plain Enter only pastes, without pressing Enter in the target. |
| `enter_delay_ms` | `80` | Pause between the paste and the Enter key. |
| `agents` | `{}` | Extra process names to treat as agents. |
| `ledger_dir` | `~/.local/share/rex-ledger` | rex-ledger data directory. |
| `history_file` | `~/.local/share/rex-composer/history.jsonl` | The composer's own history. |
| `no_history` | `false` | `true`: never write the composer's own history. |
| `shell_history` | bash, zsh and fish files | List of shell history files to search instead of the defaults, such as `{ "~/.zsh_history" }`. Paths start with `/` or `~/`. The format follows the file name: zsh if it contains `zsh`, fish if it contains `fish`, else bash. `{}` reads none. |
| `no_shell_history` | `false` | `true`: never read shell history files, even those in `shell_history`. |
| `mouse` | `true` | `false`: leave mouse capture off, so the terminal's own selection works without `Shift`. |
| `wrap` | `true` | `false`: long lines scroll sideways instead of continuing on the next row. The text sent is the same either way. |
| `editor` | `"auto"` | `"auto"` (`edit`/`msedit` -> `micro` -> `fresh` -> `$VISUAL`/`$EDITOR`, else built-in), `"builtin"`, or an explicit editor command/path. |
| `renderer` | `"tui"` | `"tui"`, `"pixel"` (needs `rex-composer-pixel`), or `"auto"`: pixel if installed, else TUI. The pixel renderer ignores `editor`, `mouse`, `wrap` and `ledger_dir`, and never reads shell history. |
| `placement` | `"auto"` | `"split"`, `"panel"` (a floating layer over the target's window), or `"auto"`: a panel for pixel, a split for the TUI. |
| `panel_bounds` | `{ 0.12, 0.56, 0.76, 0.36 }` | Panel `{ x, y, width, height }` as fractions of the window. |
| `transparent` | `true` | Transparent pixel window. |
| `theme` | none | Pixel theme preset. |

A wrong type or value fails `rex config check`. An unknown option name is ignored, with a warning on the Rex server's stderr (its log) and from `rex config check`. `agents` must be a list of names that are not empty and do not start with `-`.

## How it works

The Lua side registers one action. It splits the pane and starts a Rust sidecar (ratatui) in the split, passing it the origin block id. The sidecar drives the origin pane through `rex api call` and `rex send-key`. [DESIGN.md](DESIGN.md) says why it is a sidecar and records the Rex behaviour it depends on.

A send does this:

1. Asks the target pane what is running (`process`) and whether bracketed paste is on (`modes`).
2. Removes ESC and other control characters (not newline or tab), so text like `ESC[201~` cannot end the target's paste early. If anything was removed, it asks first and says how many.
3. Sends one `paste` event. The JSON body goes to `rex api call` on stdin, not argv.
4. If Enter is wanted, waits `enter_delay_ms`, then runs `rex send-key enter`.
5. Records the text in history, then closes or stays.

If the paste fails, the draft is kept and an error shows. If the paste lands but Enter fails, the text counts as sent and the composer offers Enter only. It never pastes the same text twice.

If the target changes while a confirmation is open, `y` sends nothing and keeps the draft. The pixel renderer asks again instead, and names the change. Neither presses a retried Enter into a program that replaced the one the text was pasted into. A draft that was not sent stays in `~/.cache/rex-composer/drafts` (plaintext, mode `0600`) when an external editor crashed or its send was refused, and when the composer pane was closed or its process ended with text in the built-in editor. `Ctrl+G` in the built-in editor brings it back ([KEYS.md](KEYS.md#saved-drafts)). Discarding with `Esc` leaves no file, and neither does an external editor that exits with an error code, such as `:cq`. `Ctrl+C` in an external editor goes to the editor only; at the `Send anyway?` question it means no, and the draft is kept. A `rex` call that gets no answer in 10 seconds counts as failed; the message says it may still have taken effect.

With `confirm = "auto"` the composer asks before sending when the risk is real:

| Target | Result |
| --- | --- |
| Multi-line to a shell prompt, bracketed paste on | Send. |
| Multi-line to claude, codex, gemini or opencode, bracketed paste on | Send. |
| Single line to a shell prompt or known agent | Send. |
| Other foreground program, or unknown (even one line) | Ask. It may be vim, a password prompt or a REPL. |
| Multi-line, or text with a tab, to any target with bracketed paste off | Ask. Each newline would run as Enter, and a tab may trigger completion. |

Agent detection is exact: the foreground executable name (or argv0) is an agent name, or `node`, `bun` or `deno` runs a script named for the agent or installed in an agent's npm package. A shell running a script, and lookalikes such as `claude-deploy.sh`, count as "running" and ask. Rex 1.0.1 on Linux does not report the script for `sh x.sh` or `bash -c …`, so a foreground shell that the pane's own shell started, with bracketed paste off, also asks, even for one line. A pane whose own shell runs the `read` builtin still looks like a prompt.

## Sending from a script

`--stdin` sends the text on stdin once, without an editor, and exits. It does not move the focus.

```sh
git diff | rex-composer --stdin --session session:<uuid> --target block:<uuid>
```

The text goes through the same steps as a send from the editor, so a multi-line prompt arrives as one paste and is recorded under the same history rules. `--no-enter`, `--enter-delay-ms`, `--agent`, `--history-file` and `--no-history` work as usual. Nobody is there to answer a question, so a send that would ask is refused; `--confirm never` sends it anyway. Input must be UTF-8, up to 8 MiB.

| Exit status | Meaning |
| --- | --- |
| 0 | Sent. |
| 1 | Not sent: nothing to send, bad input, the target is unreachable or is a composer, or the paste failed. |
| 2 | Bad command line. |
| 3 | Not sent: it needs a confirmation. The reason is on stderr. |
| 4 | Pasted, but Enter failed. Sending again would paste the text twice. |

A call to `rex` that gets no answer within 10 seconds counts as failed, though it may still have taken effect.

## History

`Ctrl+R` searches newest first, with the target's cwd ranked higher. Sources: the composer's own history (`c`), [rex-ledger](https://github.com/andrew-bierman/rex-ledger) command records (`l`, schema in [LEDGER-SCHEMA.md](LEDGER-SCHEMA.md)), and bash, zsh (extended format) and fish history files (`s`). Duplicates are dropped.

Sends are saved in **plaintext** in `history.jsonl`, like a shell history file.

- The file is created `0600` and its directory `0700`. An older, looser file is tightened on the next write.
- A send is recorded only when the target is a shell with bracketed paste on, or a known agent. Plain `sh` and the bash 3.2 that ships with macOS never turn it on, so sends to them are not recorded: Rex cannot tell such a prompt from a script asking for a password. Text typed at a password or token prompt is not saved.
- Text that starts with a space is not saved, like bash `HISTCONTROL=ignorespace`.
- `no_history = true` turns recording off.

Search also **shows** your shell history files and the ledger. An old `export TOKEN=...` line will appear in the search view. Set `no_shell_history = true` where that matters, or list only the files you want in `shell_history`. Neither option hides the ledger, which records shell commands too: point `ledger_dir` at an empty directory for that. Nothing is size-capped or redacted by pattern.
