---
title: "Send-path trust boundaries: what review passes keep finding in rex-composer"
module: rex-composer
date: 2026-11-24
problem_type: security_issue
component: tooling
severity: high
symptoms:
  - "Text with an embedded ESC[201~ would end bracketed paste early and run the rest as typed input"
  - "Paste body visible in ps and /proc/<pid>/cmdline, and capped at 128 KiB by one argv entry"
  - "Lookalike executables such as claude-deploy.sh classified as agents, skipping confirmation"
root_cause: missing_validation
resolution_type: code_fix
tags: [rex, bracketed-paste, confirm, history, terminal-restore, ledger, untested]
---

# Send-path trust boundaries

Review passes on rex-composer kept finding the same few classes of bug. Each class has a guard in the code and a test; this note records the reasoning the tests do not carry. Cite commits by subject; nothing here is pushed or merged yet.

## Classes and where the guard lives

1. **Text is untrusted, even your own history.** Editor input, terminal paste, shell history files and the ledger all feed the send path. `send::sanitize()` (called from `send::plan()`) strips ESC, DEL and every control character except newline and tab. A bracketed paste is only a boundary if the payload cannot contain its own end marker. Removal forces a confirm in Auto and Always modes; `--confirm never` sends without asking. Test: `plan_strips_paste_end_marker_and_forces_confirm_in_auto`. Any new source of text must go through `plan()`, not around it.
2. **Secrets must not reach argv.** `rex.rs` passes the JSON body to `rex api call` on stdin (`-`, per `rex api call --help`) via `run_stdin`. Never put paste text, history text or tokens in a child's argument list. Same reason history recording is skipped for non-shell/agent targets, leading-space text and `--no-history`, and `history.jsonl` is 0600 in a 0700 dir.
3. **Confirm-step gaps come from adding a send path without asking what the confirm covers.** Single-line sends to unrecognised targets, retry-after-failed-Enter (retry Enter only, never re-paste), and "only `y` confirms, Enter is ignored" were each separate fixes. When changing send flow, list every path that reaches `rex.paste` and check each is behind `plan().confirm`.
4. **Agent detection must match the exact executable.** Matching any name token made `claude-deploy.sh` and `gemini_test.py` agents, which skips multi-line confirmation. A shell running a script is never an agent. Negative tests (`lookalike_names_are_not_agents`) are the guard; add a negative case whenever the agent list grows. The smoke fake agent sets argv0 to `claude` for the same reason.
5. **Partial writes: record the half that landed.** If the paste succeeds and Enter fails, the state is distinct ("pasted, Enter failed") and must not be retried as a full send.
6. **Terminal restore on every exit path.** `TerminalGuard` (Drop) pops kitty keyboard flags, disables bracketed paste and restores the screen; a chained panic hook does the same; nothing may use `?` between `ratatui::init` and guard creation. Signals (SIGTERM/SIGHUP) end the loop cleanly. The panic path is UNTESTED.
7. **Ledger schema drift.** The sibling rex-ledger layout was assumed, not read: first version read only top-level files and treated `ts` as seconds. Real layout is `<ledger dir>/commands/YYYY-MM-DD.jsonl` with epoch-ms `ts`. Read the sibling's design doc and copy a real line into `tests/fixtures/ledger_real.jsonl` before writing an adapter; normalise `ts` by magnitude (`ledger::normalize_ts`). See `docs/LEDGER-SCHEMA.md`.

## Still UNTESTED

- Server-side handling of ESC[201~ in Rex was never verified; sanitizing makes it moot but the real behaviour is unknown.
- The stdin path of `rex api call` was not run against a live Rex server; only the CLI help backs it.
- Ledger written by a live hook; nested-composer refusal live; terminal restore after a panic; the non-bracketed paste path.
- With the composer closing after a send, the "N control characters removed" status line is not shown; only the confirm prompt flags removal.

## Prevention

Before merging send-path changes: every text source goes through `send::plan()`, no text in argv, a negative test for any new classifier match, and a real fixture for any external format. Label anything not run against a live Rex as UNTESTED in docs and commit bodies, as the existing commits do.
