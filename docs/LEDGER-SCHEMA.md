# Ledger adapter schema (rex-composer side)

Status: **v1, defined by rex-composer**. The sibling `rex-ledger` project had no
`docs/DESIGN.md` (and no `~/.cache/rex-ledger-spike/findings.md`) when this was
written, so nothing here is aligned to it yet. Re-check both files, then update
only `src/ledger.rs`. The rest of the sidecar sees `history::Entry`.

## What the composer needs

Past commands that were run in Rex panes, newest-first, with the directory they
ran in. That feeds `Ctrl+R` search and Up-arrow browsing. Nothing else is read.

## Location

`<XDG data dir>/rex-ledger/*.jsonl` (default `~/.local/share/rex-ledger/`),
overridable with `--ledger-dir` (Lua: `ledger_dir`). Every `*.jsonl` file in the
directory is read, in file name order. A missing directory is not an error.

## Record format (v1)

One JSON object per line.

| Field | Type | Required | Meaning |
| --- | --- | --- | --- |
| `v` | integer | no (default 1) | Schema version. Records with `v` greater than 1 are skipped and counted. |
| `kind` | string | no | `"command"` is shown. Any other kind is ignored. A record with no `kind` is treated as a command. |
| `cmd` | string | yes | The command text. May contain newlines. Blank text is ignored. Alias: `command`. |
| `ts` | number | no | Start time, Unix seconds (fractional allowed). Orders history. |
| `cwd` | string | no | Directory it ran in. Entries from the target pane's cwd rank higher. |

Other fields (`exit`, `block`, `session`, `host`, `end`, ...) are accepted and
ignored. Unparseable lines are skipped and counted; the count is shown in the
history view title so a format drift is visible instead of silent.

### Example

```jsonl
{"v":1,"kind":"command","ts":1795498210,"cmd":"git status","cwd":"/home/u/Code/demo","exit":0}
{"v":1,"kind":"process_changed","ts":1795498201,"name":"cargo"}
```

`tests/fixtures/ledger.jsonl` exercises: a normal record, a non-command kind, a
`v: 2` record, a garbage line, the `command` alias, and a multi-line command.

## Where this guess came from

The only evidence was the sibling spike's raw probe output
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
