# Build notes

Notes kept from building rex-composer. They are not needed to use it. The
current design is in [../DESIGN.md](../DESIGN.md).

## Corrections found while building

- The prototype assumed `modes` as having a flat `bracketed_paste` field. The real
  reply is `{"screen":..,"modes":[{"name":"bracketed_paste","set":true,..}]}`.
  The first smoke run caught it: every multi-line send asked for confirmation.
  The parser now reads the list, and an absent mode counts as off so the sender
  asks first. Fixtures `tests/fixtures/modes_*.json` keep the real shape.
- Confirmation is shown for a multi-line send to `sleep` because the target has
  bracketed paste off, which is the more precise reason than "not a shell".


## Prior art read for conventions

Nothing was copied (rex-rune is MIT).

- rex-rune's `tui` (rex-tui): Cargo edition, crate set, module layout. It
  has an opt-in input composer (`tui/src/composer.rs`, a separate worktree
  commit). That one lives inside the rex-tui client, is single-line (tabs and
  newlines become spaces), and pastes without Enter. This plugin is
  client-independent, multi-line, and can press Enter, so the two do not overlap.
- No third-party Rex community Lua plugins were found to follow.

## Roadmap

Only things with a reason, not yet built:

1. Verify against real agents and a real client keyboard; tune `enter_delay_ms`.
2. Test `src/ledger.rs` against a ledger written by a real running hook, and
   re-check it when rex-ledger's schema is final; add a `block` field boost so
   history from the target pane ranks first.
3. If Rex documents a block-plugin protocol, evaluate an in-pane overlay instead
   of a split.
4. Draft persistence across `after = "close"` runs, if losing a cancelled draft
   proves annoying.
5. A wheel-scroll or click-to-position story, only if someone asks for it.
