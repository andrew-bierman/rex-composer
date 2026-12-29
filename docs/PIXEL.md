# Pixel renderer

An optional second front end for the composer. Instead of the terminal UI it shows a web page in a [PixelGUI](https://www.npmjs.com/package/@zenbu-labs/pixel) WebView, by default in a floating panel over the target's window. `rex-composer-pixel` starts a small HTTP server on `127.0.0.1`, protected by a random token, and the page sends through it. Sending follows the steps in [CONFIG.md](CONFIG.md#how-it-works).

It is written from the code and mostly untested by hand: see [Untested](#untested).

## Build and install

You need [Bun](https://bun.sh). Build the web page first, because the second build embeds it:

```sh
cd packages/rex-composer-pixel-web
bun install --frozen-lockfile
bun run build

cd ../rex-composer-pixel
bun install --frozen-lockfile --ignore-scripts
bun run build
```

This writes two files to `packages/rex-composer-pixel/dist`: the `rex-composer-pixel` program and `pixel-app.js`. The program looks for `pixel-app.js` next to itself, so install both in the same directory:

```sh
cp dist/rex-composer-pixel dist/pixel-app.js ~/.local/bin/
```

Then install the PixelGUI runtime, once:

```sh
rex-composer-pixel setup
```

`setup` runs `bun add @zenbu-labs/pixel` in `~/.local/share/rex-pixel` (under `$XDG_DATA_HOME` when that is set). If the runtime's Electron binary is still missing after that, it runs the package's install script with `node`. It downloads from the network.

## Turn it on

```lua
require("rex_composer").setup{
  renderer = "pixel",
  theme = "tokyo-night",
}
```

Use your existing `setup{}` or Amber `opts` table. For one time only: `rex do composer_open renderer=pixel theme=nord`.

| Option | Default | For the pixel renderer |
| --- | --- | --- |
| `renderer` | `"tui"` | `"pixel"`, or `"auto"`: pixel if `rex-composer-pixel --version` works, else the TUI. That check does not look for the PixelGUI runtime, so run `setup` first. |
| `placement` | `"auto"` | `"auto"` and `"panel"` open a floating panel, `"split"` a split sized by `ratio`. |
| `panel_bounds` | `{ 0.12, 0.56, 0.76, 0.36 }` | Panel `{ x, y, width, height }` as fractions of the window. It must fit in the window. |
| `transparent` | `true` | Transparent window background. |
| `theme` | none | A preset id from the list below. |
| `bin` | found by name | Applies to this renderer only when the name ends in `-pixel`. |

`after`, `confirm`, `enter`, `enter_delay_ms`, `agents`, `history_file` and `no_history` work as in [CONFIG.md](CONFIG.md).

Theme presets: `auto`, `dark`, `light`, `tokyo-night`, `catppuccin-mocha`, `gruvbox-dark`, `nord`, `rose-pine`, `solarized-dark`, `github-light`. `auto`, no theme, or an unknown name uses the terminal's own colors, or the system's dark or light setting when those cannot be read.

## Keys

These work wherever the focus is: in the editor, in Preview, or in the history filter.

| Key | Does |
| --- | --- |
| `Esc` | Close the open confirmation, else the history list, else cancel. With an unsent draft, press twice: the first press shows `Esc again to discard draft`. An edit, or 4 seconds, starts over. The Cancel button does the same. |
| `Cmd+Enter`, `Ctrl+Enter` | Send. With a confirmation open, confirm it. |
| `Ctrl+O` | Paste without pressing Enter in the target, this once. It does nothing while a confirmation is open. |
| `Ctrl+R`, `Cmd+R`, `Ctrl+H`, `Cmd+H` | Open the history list with the filter focused, or close it. |

In the editor:

| Key | Does |
| --- | --- |
| `Enter` | Send. It never confirms: use `Cmd+Enter`, `Ctrl+Enter` or the button. |
| `Shift+Enter`, `Alt+Enter`, `Ctrl+J` | New line. |
| `Up` on the first line, `Down` on the last | Browse history, then return to your draft. With `Ctrl` or `Cmd`, from any line. An entry you edit becomes the draft. |
| `Ctrl+A` | Select all. |
| `Ctrl+C`, `Ctrl+X` | Copy or cut the selection. Nothing happens without one. |

In the history filter:

| Key | Does |
| --- | --- |
| Typing | Keep the entries that contain every word, in any order and case. |
| `Up`, `Down` | Select an entry. |
| `Enter` | Load it into the editor. It never sends. `Down` in the editor then leads back through newer entries to the draft it replaced. |

`Ctrl+Q` closes the window at once, also with an unsent draft.

## Differences from the TUI

- It ignores `editor`, `mouse` and `ledger_dir`.
- History is the composer's own file only: no shell history, no rex-ledger, and at most the 200 newest entries. The default file is `~/.local/share/rex-composer/history.jsonl`, or `~/Library/Application Support/rex-composer/history.jsonl` on macOS. `$XDG_DATA_HOME` replaces the part before `rex-composer`.
- `Ctrl+O` never presses Enter. In the TUI it does the opposite of `enter`.
- Unsent drafts are not saved to disk. A discarded draft, or one in a window that was closed, is gone.
- `Ctrl+C` without a selection does not cancel.

## Troubleshooting

| Problem | Try |
| --- | --- |
| `Could not locate @zenbu-labs/pixel runtime` | Run `rex-composer-pixel setup`, or set `PIXEL_PACKAGE_DIR` to the `@zenbu-labs/pixel` package directory. It is used as given and wins over every other location. |
| `PixelGUI Electron binary is not installed` | Run the `postinstall.mjs` command from the message, or set `PIXEL_ELECTRON_APP` to an Electron executable, or to a `.app` bundle on macOS. |
| `PIXEL_ELECTRON_APP` has no effect | It is read only when the package has no `dist/bin.js`, or neither `bun` nor `node` was found. The package itself must be found first. |
| `Could not find dist/pixel-app.js` | Copy `pixel-app.js` next to `rex-composer-pixel`. |
| The page says `Rex Composer Web UI not built yet.` | Build `rex-composer-pixel-web` first, then `rex-composer-pixel` again. |
| `Connection lost, your draft is still here` | The page cannot reach `rex-composer-pixel`. It keeps trying, and the message goes away when it is back. If it stays, copy your text and open a new composer. |

The variables must be set where the Rex server starts `rex-composer-pixel`. When Electron is started directly, its errors go to `~/.local/state/pixel/logs/rex-composer-pixel.stderr.log` (under `$XDG_STATE_HOME` when that is set).

## Untested

- **Everything on this page in a real PixelGUI window.** The automated tests run the compiled program against a fake PixelGUI host and a fake `rex`. The key logic (what `Esc` and `Enter` do, selection, filtering) has unit tests; the page itself has none.
- **Which keys reach the page.** The Rex client, the terminal or PixelGUI may keep `Ctrl+R`, `Ctrl+O`, `Ctrl+H` or the `Cmd` keys for themselves, and may not mark a held key as a repeat. If not, holding `Esc` can count as two presses.
- **`rex-composer-pixel setup`** and the runtime it downloads, `PIXEL_ELECTRON_APP`, and running the program from a directory other than its build directory. `pixel-app.js` is built without `react` and `@zenbu-labs/pixel` inside it and loads them when it starts. Whether it finds them from `~/.local/bin` is not known.
- **Transparency, panel focus and the theme colors** taken from a live terminal.
- **The connection-lost message** with a bridge that really died.
