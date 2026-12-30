# Design

## Goal

A composer like Warp's input editor, for Rex: write a multi-line command or
agent prompt with real editing, search past input, see what the target pane is
running, send it, and get out of the way.

## Why a sidecar

Rex's own UI API cannot do this. `rex.ui` offers a single-line `input{}` and a
`pick{}` palette, there is no panel, status or toast API, and prompts work only
inside an action's `run` function. The block-plugin protocol is undocumented, so
we do not build on it. A normal program in a terminal block is the supported way
to get arbitrary UI.

So the Lua side only registers an action that splits the pane and starts the
sidecar with the origin block id. The sidecar is a TUI that drives the origin
through the same control API every Rex CLI command uses.

```
 action composer_open (Lua)                 rex-composer (Rust, in the split)
 ctx.block_id, ctx.session_id  ---argv--->  --target block:.. --session session:..
 new_split(focus=true, shell=none)             |  process / modes  (block.method)
                                               |  paste            (block.event)
 origin pane  <--------------------------------+  enter            (rex send-key)
                                               |  refocus origin   (session.focus_block)
```

The origin block id cannot go in an environment variable: the terminal flavor has
no `env` option. It travels as argv.

## Observed Rex behaviour that shaped the build

All observed against Rex 0.1.0-preview.22 (API revision 19) in throwaway sessions.
**These are observations, not documented behaviour.** The Rex docs and the
`block.event` schema only say a paste payload is `{"text"}`; the encoding rules
below come from those sessions and could change in another version. Only the
bracketed case was verified end to end (smoke test B, a fake agent that logs
bytes). The non-bracketed path (newlines sent as `\r`) was never sent and read
back, and neither was the claim that `rex send` and `block.method write` do not
bracket. Smoke D only checks that a confirmation appears and can be declined.

- The sidecar has its own `REX_BLOCK` and `REX_SESSION`; the origin is not in
  its environment. Same-session `-b` works without `-s`.
- `rex send` does not bracket multi-line text, and `block.method write` does not
  either; a raw newline is Enter, so line one ran immediately. Only a
  `block.event` of type `paste` lets the server pick the encoding: bracketed
  paste if the target turned it on, otherwise raw text with newlines as `\r`.
  The send path is therefore one paste event.
- Terminal `modes` says whether the target has bracketed paste on. At a bash
  prompt it is on; during `sleep` it is off. That drives confirmation.
- `process` returns `child`, `foreground` and `home`. At a prompt `foreground`
  is the shell. `pwd` is empty on plain bash, so cwd comes from the foreground
  process.
- Shift+Enter, Ctrl+Enter and Alt+Enter are not collapsed to plain Enter. In the
  default mode they arrive as xterm `modifyOtherKeys` sequences that crossterm
  does not parse. The kitty keyboard protocol is supported and, once pushed,
  delivers Shift+Enter as `CSI 13;2u`, which crossterm reads correctly.
- Mouse (SGR 1006 press, motion, release, wheel) and focus events reach a pane that asks for
  them with DECSET 1000/1002/1006; verified with `rex api call block.event` in a throwaway
  server. Rex also captures OSC 52 from a pane (`clipboard_read`).
- The sidecar can focus the origin and close its own pane; exiting the process
  also closes the pane and focus falls back to the origin.
- A split opened with `focus = false` leaves the composer without the keyboard,
  so the real action uses `focus = true`.
- The docs say `-s "$REX_BLOCK"` selects a block's session. On this server it
  fails ("is a block ID, not a session"). The sidecar always passes a real
  `session:<uuid>`. Cross-session needs an explicit session too.

## Decisions

- **Rust, ratatui 0.30, crossterm 0.29.** Same stack and edition (2024) as
  rex-rune's `tui` client (see [history/BUILD-NOTES.md](history/BUILD-NOTES.md)). There was no concrete reason to prefer Go and Bubble Tea.
- **One paste event for every send**, single line or not. One code path.
- **Confirmation only where it protects.** A send to a shell or a known agent
  (multi-line only with bracketed paste on) is the normal case and does not nag. Everything else
  asks. `--confirm always|never` overrides.
- **Enter is separate from the paste**, after a short delay, because agent TUIs
  fold pasted text and may need a moment. The delay is configurable and unproven
  against real agents.
- **Draft safety.** A failed probe or send keeps the draft. Esc on a non-empty
  draft needs a second press. History loads into the editor through the
  undo-able path, so Ctrl+Z restores what was there. A saved draft is moved, not
  copied: removing the file decides which of two composers gets it, and text it
  displaces is saved first.
- **The CLI, not the socket.** The sidecar shells out to `rex api call` and
  `rex send-key`. The wire protocol is not a documented contract. A spawn per
  call is fine: calls happen on send and every 2 seconds for the header. A send
  first asks for `process` and `modes`; both only read, so they run at the same
  time. Everything that writes (paste, Enter, focus) stays strictly in order.
- **Kitty keyboard flag `DISAMBIGUATE_ESCAPE_CODES` only.** Requesting
  more flags was considered, including event types; that only adds release events we would discard.
  Alt+Enter and Ctrl+J stay as fallbacks.
- **Mouse capture on by default** (`--no-mouse` / `mouse = false` turns it off) so click,
  drag and word/line select work in the editor. The cost: terminal-native selection needs
  Shift (Option on macOS) held.
- **Long lines wrap on screen** (`--no-wrap` / `wrap = false` turns it off). Prompts are
  prose, and the split is narrow. Wrapping is drawing only: no newline is added to
  the draft or to what is sent. Rows are worked out again on every edit, for the whole draft.
- **No config file.** The Lua `setup{}` passes flags. One place to configure.
- **Own history file.** Prompts to agents are in no shell history or command
  ledger.

## Prior art and libraries

Preferred existing, maintained crates. Versions are from crates.io at build time.

| Need | Used | Why / alternatives |
| --- | --- | --- |
| TUI | `ratatui` 0.30, `crossterm` 0.29 | Same as rex-rune's `tui`. |
| Multi-line editor, undo | `ratatui-textarea` 0.9.4 (MIT) | Maintained under the ratatui org, built on ratatui 0.30 (`tui-textarea` 0.7.0 was last released Oct 2024 for older ratatui). Gives cursor movement, undo/redo, selection, paste. |
| Fuzzy match | `nucleo-matcher` 0.3.1 | Matcher behind helix pickers, fzf-like syntax. `fuzzy-matcher` last released 2020. |
| CLI flags | `clap` 4 (derive) | Standard. |
| XDG paths | `directories` 6 | Standard. |
| File watching | `notify` 9 | Marks history stale when the ledger or our file changes; reload is lazy. |
| JSON | `serde`, `serde_json` | Standard. |
| Errors | `anyhow` | As in rex-rune's `tui`. |

Not used, deliberately:

- A clipboard or OSC 52 crate (`arboard` etc.): there is no copy feature. The
  composer sends text to a pane; selection and copy work through the terminal.
- `rex.json` and `rex.ui` in Lua: the Lua side builds a command list and calls
  `rex.exec`, `rex.layout.block` and `rex.session.new_split`. It never decodes
  JSON. `rex.ui` cannot edit multi-line text, which is the reason for the sidecar.
- A history crate: `atuin-client` pulls in a database and sync stack for a
  read-only job.

Hand-rolled, and why: the bash, zsh and fish history parsers (about 70 lines;
no small maintained crate for just reading the file formats), the `rex` CLI
wrapper (no Rust client for Rex was found), and
the send/confirm planning, which is the plugin's actual logic.

## Ledger integration

The ledger is read through `src/ledger.rs` only, against the v1 schema in
[LEDGER-SCHEMA.md](LEDGER-SCHEMA.md). The schema is based on
[rex-ledger](https://github.com/andrew-bierman/rex-ledger)'s `docs/DESIGN.md` and
`hooks/ledger.sh`. Two details differ from a naive reading and the adapter
handles them: records live in a `commands/` subdirectory, and `ts` is in
milliseconds. Remaining differences (rex-ledger's `cwd` is the directory after the
command; its schema is not final) are listed in LEDGER-SCHEMA.md.
Reading output of a real running hook is UNTESTED.

## Rex docs alignment

- Action name `composer_open`: lowercase letters, digits, underscores, no dot.
- `args` schema declared (`ratio` number, `after` string). A bad argument is
  rejected by `rex do` (checked: `no argument named "bogus"`).
- Only documented `ctx` fields are used: `session_id`, `block_id`.
- The action runs a `rex.exec` of `--version` with a 3 second timeout, then one
  `new_split`: far inside the 30 second action limit and the 5 second limit for a
  key-bound function.
- Every `rex.*` call carries a comment pointing at its docs page. `rex config
  check init.lua` passes.
- API methods used, all confirmed with `rex api describe`: `block.event`,
  `block.method` (`process`, `modes`), `session.focus_block`; plus
  `rex send-key`.
