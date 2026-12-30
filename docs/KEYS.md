# Action, keys, mouse, and clipboard

## Action

The Rex action is `composer_open`. It takes six optional arguments: `ratio` (the share of the space the original pane keeps, for example `ratio=0.6`), `after` (`close` or `stay`), and `editor` (`"auto"`, `"builtin"`, `"edit"`, `"msedit"`, `"micro"`, `"fresh"`, or a custom command), plus `renderer`, `placement` and `theme` (see [CONFIG.md](CONFIG.md)). Example: `rex do composer_open after=stay editor=micro`.

## Keys

| Key | Does |
| --- | --- |
| `Enter` | Send the text to the target and press Enter there. |
| `Ctrl+O` | Send without pressing Enter. |
| `Shift+Enter` | New line (needs the kitty keyboard protocol, which Rex supports). |
| `Alt+Enter`, `Ctrl+J` | New line, for terminals that cannot send Shift+Enter. |
| `Ctrl+R` | Fuzzy history search. Enter loads the pick into the editor. It never sends. See [History search](#history-search). |
| `Ctrl+G` | List saved drafts and restore one. See [Saved drafts](#saved-drafts). |
| `Up` on the first row, `Down` on the last | Browse history, then return to your draft. In a wrapped line, `Up` and `Down` move by screen row first. `Up` stops at the oldest entry. |
| `Ctrl+Z`, `Ctrl+Y` | Undo, redo. |
| `Esc` | Cancel. With an unsent draft, press twice. |
| `Ctrl+C` | With text selected, copy it. With nothing selected, cancel (an unsent draft needs two presses). |
| `Ctrl+Shift+C` | Copy the selection. Needs the kitty keyboard protocol; without it the terminal sends plain `Ctrl+C`, which also copies when text is selected. |
| `Ctrl+Shift+X`, `Ctrl+X` | Cut the selection. |
| `Ctrl+V`, `Ctrl+Shift+V` | Paste the system clipboard over the selection. Falls back to the editor's own cut/copy buffer when no clipboard tool can be read. `Ctrl+V` replaces the editor's page-down; `Alt+V` still pages up. |
| `Alt+A`, `Ctrl+Shift+A` | Select all. `Ctrl+A` stays "start of line". `Alt+A` needs Option set to send Escape on macOS terminals. |
| `Shift+Arrows`, `Shift+Home/End`, `Ctrl+Shift+Left/Right`, `Alt+Shift+Left/Right` | Extend the selection by character, line edge or word. Typing, Enter, Backspace or Delete replaces or removes it. |
| Paste | Multi-line paste goes in as written. The terminal's own paste (`Cmd+V`, `Ctrl+Shift+V` in most terminals) arrives as bracketed paste and works as before. |

Everything else is the editor default (arrows, Home/End, word moves, `Ctrl+W`, `Ctrl+K`) from [ratatui-textarea](https://crates.io/crates/ratatui-textarea).

With `enter = false` (`--no-enter`), `Enter` only pastes and `Ctrl+O` also presses Enter. The footer and the placeholder say so.

### History search

| Key | Does |
| --- | --- |
| `Up`/`Down`, `Ctrl+P`/`Ctrl+N` | Move by one entry. |
| `PageUp`, `PageDown` | Move by one screen. |
| `Home`, `End` | Go to the first or last result. |
| `Ctrl+W`, `Ctrl+U` | Delete the last word of the query, or all of it. |
| `Enter`, double-click | Load the entry into the editor. |
| `Esc`, `Ctrl+C`, `Ctrl+R` | Back to the draft. |

When a result has more text than its row shows and the pane is tall enough (about 11 rows), the lower half of the list previews the selected entry.

### Saved drafts

A draft that was not sent when its composer closed is kept on disk ([CONFIG.md](CONFIG.md) says when). The built-in editor mentions it at startup if it was saved in the last 24 hours. `Ctrl+G` lists saved drafts, newest first with their age, and works like history search: type to filter, `Enter` or double-click to restore, `Esc` or `Ctrl+G` to go back.

Restoring moves the draft into the editor and removes its file. It never sends. If you were writing something else, that text is saved in its place, so the two swap. Undo does not go back past a restored draft. To delete a saved draft, restore it and discard it with `Esc` twice.

External editors have no `Ctrl+G`. Run `rex do composer_open editor=builtin` to get at a draft one of them left. A draft that an external editor still has open is not listed.

## Long lines

A line wider than the box continues on the next row, at a word break when there is one. This only changes what you see: the text is sent without added newlines. `Home`, `End` and triple-click act on the whole line, not the row. Set `wrap = false` in `setup{}` (or pass `--no-wrap`) to scroll long lines sideways instead.

## Mouse

The editor takes the mouse, like a normal text field:

| Mouse | Does |
| --- | --- |
| Click | Place the cursor. |
| Drag | Select. Dragging past the edge of the box keeps extending. |
| `Shift`+click | Extend the selection to the click. |
| Double-click, triple-click | Select the word, the line. |
| Wheel | Scroll the editor; in `Ctrl+R` history, move the selection. |
| Click, double-click in `Ctrl+R` history | Select the entry, load it into the editor. |

Clicks outside the text box (header, footer, border) are ignored, and clicks do nothing while a send confirmation is showing.

Because the sidecar captures the mouse, **terminal-native selection needs `Shift` held while dragging** (`Option` in macOS terminals such as Terminal.app and iTerm2; Rex's own client is untested). That also means a terminal may keep `Shift`+click for itself, so the sidecar may never see it. Set `mouse = false` in `setup{}` (or pass `--no-mouse`) to leave capture off and get the old behaviour.

## Clipboard

Copy and cut write to the **system clipboard** two ways at once: an OSC 52 escape (base64, `ST` terminator), which travels through Rex and SSH when the terminal client honours it, and the first of `pbcopy`, `wl-copy`, `xclip -selection clipboard` or `xsel -ib` found on `PATH`. Paste reads `pbpaste`, `wl-paste -n`, `xclip -o` or `xsel -ob`, whichever works first. A copy clears the selection (an editor-library behaviour).

The shell history flags, `--shell-history FILE` (repeatable, replaces the default bash, zsh and fish history files) and `--no-shell-history`, are `shell_history` and `no_shell_history` in `setup{}`. See [CONFIG.md](CONFIG.md#history).
