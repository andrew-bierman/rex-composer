# rex-composer

A multi-line editor for [Rex](https://www.superlogical.com/rex/docs/) that opens in a split and sends what you write to the pane you came from.

A terminal prompt is a poor place to write a long prompt for Claude Code or Codex. You cannot edit it well, you cannot search what you sent last week, and one stray Enter sends it half-written. `rex-composer` opens a split editor with undo, fuzzy history search, and a send step that checks the target pane's foreground process and paste mode before pasting.

![rex-composer in a Rex split targeting a Claude pane](docs/screenshot.png)

```
 -> claude [agent:claude]  ~/Code/demo       <- target pane: process, kind, cwd
┌ compose ──────────────────────────────────┐
│Refactor the parser so errors carry spans. │
│Keep the public API the same.              │
└───────────────────────────────────────────┘
 Enter send  S-Enter/A-Enter/C-j newline  C-o send w/o Enter  C-r history ...
```

## Install

Requires Linux, Rex `1.0.1+`, Git, and [rustup](https://rustup.rs) to build the Rust sidecar. `rust-toolchain.toml` pins Rust 1.96.1, so rustup selects it without a default toolchain. [mise](https://mise.jdx.dev) works too. History search reads [rex-ledger](https://github.com/andrew-bierman/rex-ledger) and shell history files.

Install with [Amber](https://github.com/rawnly/amber):

1. Add `rex-composer` to `~/.config/rex/init.lua` (`main = "rex_composer"` is required):

```lua
local amber = dofile(os.getenv("HOME") .. "/.local/share/rex/amber/amber.lua")

amber.setup({
  plugins = {
    {
      "andrew-bierman/rex-composer",
      main = "rex_composer",
      -- version = "^0.4.0",
      build = 'cargo build --release --locked --target-dir "${CARGO_TARGET_DIR:-target}" && mkdir -p "$AMBER_PREFIX/bin" && cp "${CARGO_TARGET_DIR:-target}/release/rex-composer" "$AMBER_PREFIX/bin/rex-composer"',
      opts = {
        key = "ctrl+alt+e", -- optional
      },
    },
  },
})
```

If you installed Amber with Homebrew, replace the `dofile` path with the path printed by `brew info amber-rex` (for example `/opt/homebrew/opt/amber-rex/libexec/amber.lua`). If your `init.lua` already loads `amber`, omit the `local amber = ...` line.

2. Reload Rex so it loads the plugin spec, install `rex-composer`, and verify your config:

```sh
rex config reload
amber install andrew-bierman/rex-composer
rex config check
```

<details>
<summary>Alternative: install.sh or manual install</summary>

```sh
curl -fsSL https://raw.githubusercontent.com/andrew-bierman/rex-composer/main/install.sh | bash
```

`install.sh` clones the latest release tag, builds the sidecar, and prints the `init.lua` snippet without editing `~/.config/rex/init.lua`.

Or clone to `~/.local/share/rex-plugins/rex-composer`, run `mise run install`, and load `lua/rex_composer.lua` with `.setup{ key = "ctrl+alt+e" }` in `~/.config/rex/init.lua`.

</details>

## Try it

Focus a pane and press `Ctrl+Alt+E` (or run `rex do composer_open`). Type, press `Enter` to send, `Shift+Enter` for a new line, and `Ctrl+R` to search history.

| Key | Action |
| --- | --- |
| `Enter` | Send text to the target pane and press Enter there. |
| `Ctrl+O` | Send text without pressing Enter. |
| `Shift+Enter`, `Alt+Enter`, `Ctrl+J` | Insert a new line. |
| `Ctrl+R` | Search history (`Up`/`Down` also browse history). |
| `Ctrl+G` | Restore a draft saved when a composer closed before it was sent. |
| `Ctrl+Z`, `Ctrl+Y` | Undo or redo. |
| `Ctrl+C`, `Ctrl+V`, `Ctrl+X` | Copy selection, paste, or cut. |
| `Alt+A`, `Ctrl+Shift+A` | Select all. |
| `Esc` | Cancel (press twice when a draft is unsent). |

Scripts can send too, with the same safeguards: `git diff | rex-composer --stdin --session session:<uuid> --target block:<uuid>`. See [Sending from a script](docs/CONFIG.md#sending-from-a-script).

## Docs

- Keys, mouse, clipboard, and `composer_open` arguments: [docs/KEYS.md](docs/KEYS.md)
- Configuration, history, and send behavior: [docs/CONFIG.md](docs/CONFIG.md)
- Known limits and untested areas: [docs/LIMITATIONS.md](docs/LIMITATIONS.md)
- Design notes: [docs/DESIGN.md](docs/DESIGN.md)
- Tests and development: [CONTRIBUTING.md](CONTRIBUTING.md)

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
