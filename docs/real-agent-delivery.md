# Real-agent delivery evidence

The launch gate is open for Claude Code and Codex. The operator had no approved disposable account context for either agent, so the live cases below were blocked before launch. Both agent binaries reported their versions from a credential-free scratch home.

## Candidate and configuration

| Item | Value |
| --- | --- |
| Candidate used for build and transport checks | `f8ef9ce8a93811812332cb7aee5b20fc719e7f77`, the published `origin/main` revision pinned in the verification worktree |
| Platform | Linux x86_64 |
| Sidecar and Lua | Composer 0.2.1 from a locked release build with the Lua extension from the same revision |
| Rust | 1.96.1 |
| Rex for the transport fixture | 1.0.1, API 31 |
| Agent set | Claude Code and Codex, the requirements default |
| Planned real-agent launch settings | Built-in editor, `enter=true`, `confirm=auto`, `enter_delay_ms=80`, `no_history=true` |

The candidate SHA identifies the runtime under review. This evidence page is committed separately.

## Real-agent case matrix

| Agent and installed version | Composer action | Planned confirmation and delay | Outcome |
| --- | --- | --- | --- |
| Claude Code 2.1.341 | Enter | Auto, 80 ms | Blocked. Approved disposable Claude Code context unavailable. |
| Claude Code 2.1.341 | Ctrl+O | Auto, 80 ms configured, no trailing Enter | Blocked. Approved disposable Claude Code context unavailable. |
| Claude Code 2.1.341 | Enter with forced confirmation, if Auto sends silently | Always, 80 ms | Blocked. Auto behavior remains unobserved and the approved context is unavailable. |
| Codex CLI 0.176.0 | Enter | Auto, 80 ms | Blocked. Approved disposable Codex context unavailable. |
| Codex CLI 0.176.0 | Ctrl+O | Auto, 80 ms configured, no trailing Enter | Blocked. Approved disposable Codex context unavailable. |
| Codex CLI 0.176.0 | Enter with forced confirmation, if Auto sends silently | Always, 80 ms | Blocked. Auto behavior remains unobserved and the approved context is unavailable. |

These rows have no case markers or measured baselines. Target classification, bracketed-paste state, confirmation, line preservation, queued drafts, submitted-turn counts, and observation durations remain unmeasured.

The live procedure calls for distinct three-line drafts sent through `composer_open` to an idle agent at the verified private endpoint. Check the origin during any confirmation prompt. Inspect folded text in a supported read-only view. Allow 15 seconds for the first submitted turn with Enter, then observe for at least ten seconds or the delay plus five seconds, whichever is longer. Use the same minimum window before confirmation approval and after Ctrl+O, and recheck hidden queued input at idle. Clear any queued draft after measuring it.

The launch owner's delay decision is pending. The 80 ms candidate value has no live timing observations or retests.

## Supporting checks and cleanup

The locked release build passed. Formatting and Clippy passed. The host repository check stopped at one editor-resolution test after 108 unit tests passed. The failing test picked up the system `/usr/bin/edit` alias for `ex` ahead of its fixture editor. The affected test passed with that alias masked inside a disposable mount namespace. The installer tests and Lua configuration check passed when run separately.

The host Rex 0.1.0-preview.22 (API 19) rejected `--no-fs` at fixture startup. The prepared Rex 1.0.1 binary supported that option. Initial fixture runs with 1.0.1 exposed two host dependencies. The system `edit` alias selected an external editor, and the pane's inherited `REX_BIN_DIR` took priority over the fixture's socket-pinned `PATH`. The successful run masked the alias in the disposable namespace and set `REX_BIN_DIR` to the fixture shim in a scratch wrapper that verified the endpoint before invoking the pinned sidecar. A first wrapper attempt failed its startup probe due to shell quoting and was corrected in scratch.

With those adjustments, `scripts/smoke.sh` passed all 35 checks. The stand-in received one bracketed multiline paste followed by Enter. In the mode-off case it received the confirmed paste without trailing Enter, and the cancelled send produced no input. The smoke configuration used a 150 ms delay, so the run leaves 80 ms unverified for real-agent use.

The completed fixture runs verified an empty Rex session list before shutdown. The interrupted wrapper attempt closed its disposable session during cleanup. All fixture scratch directories from the started servers were removed, their private and fallback sockets refused requests with autostart disabled, and no fixture Rex process remained. The run created zero real-agent sessions or drafts.
