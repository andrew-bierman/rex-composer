# Limitations and what is untested

All unit tests use a fake `rex` and fake pane output. The end-to-end tests (`scripts/e2e`) talk to a real Rex server, but only a throwaway one with no client attached.

## Untested

- **a physical mouse through the Rex app.** The smoke test injects clicks, drags and wheel events with `rex api call block.event`, which is how a Rex client hands a mouse to a pane; Rex forwarded them to the sidecar as SGR (1006) reports and the sidecar acted on them. It was not run with a real mouse in the Rex macOS app, so whether that client forwards a click while this pane has mouse reporting on, and which modifier it keeps for its own selection, is unknown.
- **whether the Rex client puts an OSC 52 copy on the real macOS clipboard.** Rex's server captured it (`clipboard_read` returned the text), but the client side was not exercised. The smoke test used fake `pbcopy`/`pbpaste` scripts so it never touched a real clipboard, so the real `pbcopy`, `wl-copy`, `xclip` and `xsel` paths are untested too.
- **keys that depend on the terminal:** `Ctrl+Shift+C/X/A/V` need the kitty keyboard protocol (only `Ctrl+Shift+C` was sent, through `rex send-key`); `Alt+A` on macOS needs Option-as-Escape; the word-wise selection keys and `Shift`+click are covered by unit tests only.
- **a real GUI keyboard.** The smoke test sends keys with `rex send-key`, which Rex encodes for the pane's keyboard mode. Shift+Enter worked that way. A physical keyboard through a Rex client was not tried. Without the kitty protocol the sidecar drops Shift+Enter (crossterm does not parse the `ESC[27;2;13~` form). Use Alt+Enter or Ctrl+J.
- **the newline fallbacks and extra redo keys in a real terminal.** `Alt+Enter`, `Ctrl+J`, `Alt+Z` and `Ctrl+Shift+Z` are covered by unit tests only.
- **mode-off send with trailing Enter.** The macOS preview.25 smoke verifies the confirmed paste without a trailing Enter. It captures the carriage return Rex emits for the embedded newline and checks for duplicate bytes.
- **terminal restore after a panic or signal**, nested-composer refusal, and the Enter-only retry against a real server. Unit tests use a mock.
- **real agents.** Only `tests/smoke/claude`, a fake that logs the bytes it receives, was used. It confirmed one bracketed paste plus Enter. How Claude Code, Codex, Gemini CLI or opencode treat that (paste folding, Enter timing, `enter_delay_ms`) is unknown. The node-script agent fixture is synthetic.
- **resizing and split sizing.** The throwaway session has no client, so every pane was 80x24 and `ratio` had no visible effect. Layout is checked only by a unit render at 60x8.
- **focus with a real client.** Closing refocuses the origin pane. In the smoke session focus returned, but no client was attached.
- **zsh and fish files, and the real ledger.** Only fixtures. One ledger line is copied from rex-ledger's docs. rex-ledger's schema is not final, and no ledger written by a running hook was read. The adapter reads `<dir>/commands/*.jsonl` with millisecond `ts`.
- **the file watcher** that marks history stale when the ledger changes.
- **`rex.bind` through `key` with a physical key press.** `tests/plugin_e2e.py` checks the binding in `rex keymap` and a key-origin `client.action` call; a real key press was not tried. A key-bound function gets 5 seconds; this one needs well under 1.

## Known limits

- Backspace, Delete, the arrow keys and clicks treat a joined emoji or a letter with a combining accent as one character. Word deletion (`Ctrl+W`, `Alt+D`) still works per code point: it can stop at a combining accent.
- Clicks do not work past line, screen row or column 65,535, and past that line or column Backspace, Delete and the arrow keys work per code point.
- **The mouse is captured.** Terminal-native selection needs `Shift` (or `Option` on macOS terminals) held while dragging, or `mouse = false`. See [KEYS.md](KEYS.md).
- Same session only. The sidecar talks to the server it started on. Remote servers (`-S`) and cross-session targets are not handled.
- A paste lands after anything already typed at the target's prompt.
- bash stores multi-line commands as separate lines, so those cannot be rebuilt.
- Current live-smoke verification covers Linux x86-64 with Rex 1.0.1 (API 31). The encoding rules in [DESIGN.md](DESIGN.md) reflect the original preview.22 integration. Windows integration still needs testing.
