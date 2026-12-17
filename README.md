# rex-composer

A multi-line input editor for [Rex](https://www.superlogical.com/rex/docs/) that opens in a split and sends what you write to the pane you came from.

A terminal prompt is a poor place to write a long prompt for Claude Code or Codex. You cannot edit it well, you cannot search what you sent last week, and one stray Enter sends it half-written. `rex-composer` gives you a real editor with undo, fuzzy history search and a send step that knows what the target pane is running.

```
 -> claude [agent:claude]  ~/Code/demo       <- target pane: process, kind, cwd
┌ compose ──────────────────────────────────┐
│Refactor the parser so errors carry spans. │
│Keep the public API the same.              │
└───────────────────────────────────────────┘
 Enter send  S-Enter/A-Enter/C-j newline  C-o send w/o Enter  C-r history ...
```

## Install

Linux, Rex `1.0.1+`, Git and [mise](https://mise.jdx.dev) (for the Rust toolchain). History search reads [rex-ledger](https://github.com/andrew-bierman/rex-ledger).

Install with [Amber](https://github.com/rawnly/amber) (recommended):

```sh
amber install andrew-bierman/rex-composer
```

Add `rex-composer` to your `~/.config/rex/init.lua` (`main = "rex_composer"` is required):

```lua
local amber = dofile(os.getenv("HOME") .. "/.local/share/rex/amber/amber.lua")

amber.setup({
  plugins = {
    {
      "andrew-bierman/rex-composer",
      main = "rex_composer",
      -- version = "^0.4.0",
      build = 'cargo build --release --locked && mkdir -p "$AMBER_PREFIX/bin" && cp target/release/rex-composer "$AMBER_PREFIX/bin/rex-composer"',
      opts = {
        key = "ctrl+alt+e", -- optional
      },
    },
  },
})
```

If you installed Amber with Homebrew, replace the `dofile` path with the path printed by `brew info amber-rex` (for example `/opt/homebrew/opt/amber-rex/libexec/amber.lua`). If your `init.lua` already loads `amber` earlier, omit the `local amber = ...` line.

<details>
<summary>Alternative: install.sh or manual install</summary>

```sh
curl -fsSL https://raw.githubusercontent.com/andrew-bierman/rex-composer/main/install.sh | bash
```

Or clone to `~/.local/share/rex-plugins/rex-composer`, run `mise run install`, and load `lua/rex_composer.lua` with `.setup{ key = "ctrl+alt+e" }` in `~/.config/rex/init.lua`.

</details>

## Try it

Focus a pane and press `Ctrl+Alt+E` (or run `rex do composer_open`). Type, press `Enter` to send, `Shift+Enter` for a new line, `Ctrl+R` to search history.

| Key | Does |
| --- | --- |
| `Enter` | Send the text to the target and press Enter there. |
| `Ctrl+O` | Send without pressing Enter. |
| `Shift+Enter`, `Alt+Enter`, `Ctrl+J` | Insert a new line. |
| `Ctrl+R` | Fuzzy history search (`Up`/`Down` also browse history). |
| `Ctrl+Z`, `Ctrl+Y` | Undo, redo. |
| `Ctrl+C` / `Ctrl+V` / `Ctrl+X` | Copy (when selected), paste, cut. |
| `Alt+A` / `Ctrl+Shift+A` | Select all. |
| `Esc` | Cancel (press twice with an unsent draft). |

## Docs

- Keys, mouse, clipboard, and `composer_open` args: [docs/KEYS.md](docs/KEYS.md)
- Configuration, history, and how it works: [docs/CONFIG.md](docs/CONFIG.md)
- Known limits and untested areas: [docs/LIMITATIONS.md](docs/LIMITATIONS.md)
- Design notes: [docs/DESIGN.md](docs/DESIGN.md)
- Tests and development: [CONTRIBUTING.md](CONTRIBUTING.md)

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
