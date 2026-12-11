# Rex Composer go-live roadmap

**Status on December 7, 2026 UTC** · Go-live is pending. Andrew Bierman owns the decision. The earlier December 6 target passed. Use the published candidate's proof and close the gates below before naming the launch revision.

## What shipped

| Capability | Evidence |
| --- | --- |
| Shell and fake-agent smoke with history search, focus return, and disposable cleanup | [PR #1](https://github.com/andrew-bierman/rex-composer/pull/1) |
| Portable source install with a configurable prefix and release build from the lockfile | [PR #2](https://github.com/andrew-bierman/rex-composer/pull/2) |
| Draft recovery, transport-failure cases, and duplicate-send prevention at the mock boundary | [PR #3](https://github.com/andrew-bierman/rex-composer/pull/3) |
| Isolated Rex mode-off cancellation and a single confirmed multiline paste without trailing Enter | [PR #4](https://github.com/andrew-bierman/rex-composer/pull/4) |

The baseline is [`1a3bcb684ca39`](https://github.com/andrew-bierman/rex-composer/commit/1a3bcb684ca39feff85413faa428008e943943aa). The December 7 inventory covered the tracked install, design, ledger schema, build notes, and smoke fixture, plus GitHub open issues and PRs, milestones, branch rules, workflows, releases, remote tags, and open rig work. GitHub returned zero open PRs and issues, no milestones, no active rules on `main`, no Actions workflows, and no check runs on the baseline. The classic protection endpoint reported that the branch was unprotected. There were no PRs to route, repair, close, or comment on. [Repository](https://github.com/andrew-bierman/rex-composer) · [Pull requests](https://github.com/andrew-bierman/rex-composer/pulls) · [Actions](https://github.com/andrew-bierman/rex-composer/actions)

## Launch blockers

### Hosted checks

**1. Publish revision-bound checks.** rxco-5atc covers the missing hosted check evidence. Run the approved format, lint, tests, and build checks on the current PR head, agree on the required-check policy with Andrew Bierman, and record the green check links and merged verification change.

### Mode-off delivery with Enter

**2. Complete the existing pane-level proof.** `rxco-1gl` already covers exact text and trailing Enter against an isolated non-bracketed reader. Add that missing positive case to the cancellation and no-Enter coverage from PR #4. Record the exact bytes, session cleanup, and green verification at the tested revision.

### Attached client

**3. Test the supported client path.** rxco-b4xi covers the Lua binding, physical keyboard input, newline fallbacks, resize, split ratio, and focus return with an attached Rex client. Verify the intended server version with an available attached Rex client on a private display and capture the results. The automated smoke uses CLI key injection into unattached panes.

### Real agent delivery

**4. Verify prompt folding and submit timing.** rxco-vz6r covers the real Claude Code and Codex experience or the agent set Andrew selects for launch. Check multiline delivery, submit exactly once, and no-Enter behavior in disposable contexts. Capture the tested versions and the approved Enter delay. The automated smoke records bytes from a fake agent.

The gate is open pending runs with approved disposable Claude Code and Codex accounts. [Real-agent delivery evidence](real-agent-delivery.md)

### Draft recovery on transport failure

**5. Reconcile the existing recovery work.** `rxco-ywh` overlaps the failure and retry assertions in PR #3. Its owner should compare those tests with the acceptance scope, then verify any outstanding real-server recovery case. The evidence needs to show preserved draft text, origin focus, and freedom from duplicate paste when retrying.

## Release and handoff

Source installation is the established release path. The candidate adds SSD-backed private smoke scratch space and checks the full Unix socket pathname before starting Rex. The workflow evidence records format, lint, tests, Lua validation, release build, isolated scratch-path cases, and installed-binary verification against the candidate SHA. The release guide has the commands and distribution evidence. [Release verification](RELEASING.md)

The factory run operator hands the reviewed candidate to the publisher with its SHA and verification results. After the push, Andrew Bierman verifies the three new bead IDs, adds the canonical roadmap links, and applies `gasgrid-auto` to the runnable work. He routes the green roadmap PR through the authorized merge owner, checks the merged revision and roadmap on `origin/main`, and posts the confirmed PR URL and remaining gates on `rxco-fb77`. Verify local proof again when affected by intervening changes.

Windows integration, remote or cross-session targets, and additional history-source coverage can follow the launch scope. Resolve any client, agent, or platform coverage that Andrew explicitly includes in launch before declaring readiness.
