# Ledger adapter schema (rex-composer side)

Status: **v1, defined by rex-composer, partly aligned to the real rex-ledger.**
`~/Code/rex-ledger/docs/DESIGN.md` and `hooks/ledger.sh` now exist and were read
when this was revised. `~/.cache/rex-ledger-spike/findings.md` still does not
exist. The sibling's schema is not final.

**Alignment and remaining mismatches** (rex-ledger was not edited):

- Layout: the real ledger writes `<dir>/commands/YYYY-MM-DD.jsonl` (and
  `<dir>/snippets/...`). The first version of this adapter read only top-level
  files and would have found nothing. It now reads `<dir>/commands/*.jsonl`, then
  top-level `<dir>/*.jsonl` as a fallback. `snippets/` is never read.
- `ts`: the real ledger writes **epoch milliseconds**. This schema's first draft
  said seconds. The adapter now normalises by magnitude (above 1e11 is ms), so
  both read correctly; composer-side `ts` is seconds internally.
- `cwd` in the real ledger is the directory **after** the command ran (a `cd`
  shows the new one), so same-directory ranking can lag by one command.
- Same names, used as is: `v`, `kind` (`command`), `cmd`, `cwd`. Other fields
  (`id`, `dur_ms`, `exit`, `block`, `session`, `actor`, ...) are ignored.
- Reading a ledger written by a running hook is **UNTESTED**. The only evidence
  is `tests/fixtures/ledger_real.jsonl`, a line copied from the sibling's
  DESIGN.md, plus our own fixtures. `~/.local/share/rex-ledger` did not exist on
  the development machine.

The rest of the sidecar sees `history::Entry`; only `src/ledger.rs` knows the format.

## What the composer needs

Past commands that were run in Rex panes, newest-first, with the directory they
ran in. That feeds `Ctrl+R` search and Up-arrow browsing. Nothing else is read.

## Location

`<XDG data dir>/rex-ledger/commands/*.jsonl` (default root
`~/.local/share/rex-ledger/`), overridable with `--ledger-dir` (Lua: `ledger_dir`).
Top-level `<root>/*.jsonl` files are read too. Within a directory, files are read
in file name order. A missing directory is not an error.

## Record format (v1)

One JSON object per line.

| Field | Type | Required | Meaning |
| --- | --- | --- | --- |
| `v` | integer | no (default 1) | Schema version. Records with `v` greater than 1 are skipped and counted. |
| `kind` | string | no | `"command"` is shown. Any other kind is ignored. A record with no `kind` is treated as a command. |
| `cmd` | string | yes | The command text. May contain newlines. Blank text is ignored. Alias: `command`. |
| `ts` | number | no | Start time. Epoch milliseconds (real ledger) or Unix seconds; values above 1e11 are read as ms. Orders history. |
| `cwd` | string | no | Directory it ran in. Entries from the target pane's cwd rank higher. |

Other fields (`exit`, `block`, `session`, `host`, `end`, ...) are accepted and
ignored. Unparseable lines are skipped and counted; the count is shown in the
history view title so a format drift is visible instead of silent.

### Example

```jsonl
{"v":1,"kind":"command","ts":1795498210,"cmd":"git status","cwd":"/home/u/Code/demo","exit":0}
{"v":1,"kind":"process_changed","ts":1795498201,"name":"cargo"}
```

`tests/fixtures/ledger_real.jsonl` is a command line and a snippet line copied from
the sibling's DESIGN.md. `tests/fixtures/ledger.jsonl` exercises: a normal record, a non-command kind, a
`v: 2` record, a garbage line, the `command` alias, and a multi-line command.

## Where the first guess came from

Before the sibling existed, the only evidence was the sibling spike's raw probe output
(`~/.cache/rex-ledger-spike/direct.jsonl`), whose shell-hook records look like
`{"ts":..,"end":..,"exit":0,"cwd":..,"cmd":..,"host":..,"rex_block":..}` with no
`kind` or `v`. Hence: kindless means command, `ts`/`cwd`/`cmd` use the same names.
That probe output is a spike artifact, not a published contract.

## Versioning rules

- Additive fields never bump `v`.
- A change to the meaning of `cmd`, `ts` or `cwd` bumps `v`; the adapter then
  needs a new branch in `parse_line` and keeps reading the older version.
- Unknown newer versions are skipped, never partially read.

## Composer's own history

Prompts sent to agents never reach a shell history or a command ledger, so the
composer keeps its own file, `<XDG data dir>/rex-composer/history.jsonl`
(`--history-file`): `{"v":1,"ts":<unix secs>,"text":"...","cwd":"..."}` per line.
It is merged with the ledger and shell history files, newest first, duplicates
dropped.
