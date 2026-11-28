#!/usr/bin/env bash
# Smoke tests against a live Rex server, in a THROWAWAY session labelled
# "rex-composer-smoke" that is killed on exit. Never touches other sessions.
#
#   mise run build && scripts/smoke.sh
#
# Drives the real sidecar through `rex send` / `rex send-key` and reads results
# back with `rex capture`. It cannot test a real GUI keyboard, mouse or window
# resize: the throwaway session has no attached client.
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
BIN=${REX_COMPOSER_BIN:-$ROOT/target/release/rex-composer}
WORK=$HOME/.cache/rex-composer/smoke
export TMPDIR=$WORK/tmp
rm -rf "$WORK"; mkdir -p "$TMPDIR" "$WORK/ledger"
cp "$ROOT/tests/fixtures/ledger.jsonl" "$WORK/ledger/ledger.jsonl"
mkdir -p "$WORK/ledger/commands" && cp "$ROOT/tests/fixtures/ledger_real.jsonl" "$WORK/ledger/commands/2026-11-24.jsonl"
export FAKE_AGENT_LOG=$WORK/agent.log
: > "$FAKE_AGENT_LOG"

pass=0; fail=0
ok()   { echo "PASS  $1"; pass=$((pass+1)); }
bad()  { echo "FAIL  $1"; fail=$((fail+1)); }

SID=$(rex session new "${SMOKE_SESSION:-rex-composer-smoke}" --shell none --json -- bash --norc --noprofile | python3 -I -c 'import json,sys;d=json.load(sys.stdin);print(d["session_id"])')
cleanup() { rex session kill "$SID" >/dev/null 2>&1 || true; echo "session $SID killed"; }
trap cleanup EXIT
echo "throwaway session: $SID"

blocks() { rex api call session.view "{\"session_id\":\"$SID\"}" | python3 -I -c '
import json,sys
d=json.load(sys.stdin)
print(" ".join(b["block_id"] for w in d["windows"] for l in w["layers"] for b in l["blocks"]))'; }
focused() { rex api call session.view "{\"session_id\":\"$SID\"}" | python3 -I -c '
import json,sys
d=json.load(sys.stdin)
w=[w for w in d["windows"] if w["window_id"]==d["active_window_id"]][0]
print(w["focused_block_id"])'; }
cap() { rex capture -s "$SID" -b "$1" --trim 2>/dev/null; }
screen_has() {
  local screen
  # Waiting for capture to finish avoids a SIGPIPE when grep finds an early match.
  screen=$(cap "$1") || return 1
  grep -qE -- "$2" <<<"$screen"
}
wait_for() { # block pattern [tries]
  for _ in $(seq "${3:-40}"); do screen_has "$1" "$2" && return 0; sleep 0.25; done; return 1; }
sk() { rex send-key -s "$SID" -b "$1" "${@:2}"; }
tx() { rex send -s "$SID" -b "$1" "$2"; }

ORIGIN=$(blocks)
cat > "$WORK/init.lua" <<LUA
dofile("$ROOT/lua/rex_composer.lua").setup{
  bin = "$BIN", history_file = "$WORK/history.jsonl", ledger_dir = "$WORK/ledger",
  enter_delay_ms = 150,
}
LUA
rex config check "$WORK/init.lua" >/dev/null && ok "rex config check on generated init" || bad "rex config check"

open_composer() { # extra action args
  rex do "$WORK/init.lua" --action composer_open -s "$SID" -b "$ORIGIN" "$@" >/dev/null
  COMP=""
  for _ in $(seq 40); do
    for b in $(blocks); do [ "$b" != "$ORIGIN" ] && COMP=$b; done
    [ -n "$COMP" ] && break; sleep 0.25
  done
  [ -n "$COMP" ] && wait_for "$COMP" 'compose' 40
}

# --- A: multi-line to a shell prompt, close after send ----------------------
if open_composer; then ok "A: action opened a split running the composer"; else bad "A: composer did not start"; fi
[ "$(focused)" = "$COMP" ] && ok "A: composer has focus" || bad "A: composer lacks focus"
wait_for "$COMP" '\[shell\]' && ok "A: header shows target is a shell" || bad "A: header: $(cap "$COMP" | head -1)"
tx "$COMP" 'echo one'; sk "$COMP" shift+enter; tx "$COMP" 'echo two'
sleep 0.5
screen_has "$COMP" 'echo two' && screen_has "$COMP" 'echo one' && ok "A: shift+enter produced a two-line draft" || { bad "A: draft: $(cap "$COMP")"; }
sk "$COMP" enter
wait_for "$ORIGIN" '^two$' && wait_for "$ORIGIN" '^one$' && ok "A: both lines ran in the origin pane" || bad "A: origin: $(cap "$ORIGIN")"
sleep 0.5
[ "$(blocks)" = "$ORIGIN" ] && ok "A: composer pane closed itself" || bad "A: blocks: $(blocks)"
[ "$(focused)" = "$ORIGIN" ] && ok "A: focus returned to origin" || bad "A: focus: $(focused)"
grep -q 'echo one\\necho two' "$WORK/history.jsonl" && ok "A: submission saved to composer history" || bad "A: history file"

# --- B: agent pane, stay-open mode ------------------------------------------
# The fake sets argv0 to "claude" (as real agents set their process title).
# Detection is exact: `python3 claude` alone is a lookalike and is not an agent.
tx "$ORIGIN" "FAKE_AGENT_LOG=$FAKE_AGENT_LOG bash -c 'exec -a claude python3 $ROOT/tests/smoke/claude'"; sk "$ORIGIN" enter
wait_for "$ORIGIN" 'FAKE-AGENT-READY' && ok "B: fake agent running" || bad "B: fake agent"
open_composer after=stay || bad "B: composer did not start"
wait_for "$COMP" 'agent:claude' && ok "B: header recognises the agent" || bad "B: header: $(cap "$COMP" | head -1)"
tx "$COMP" 'fix the bug'; sk "$COMP" shift+enter; tx "$COMP" 'then add a test'; sk "$COMP" enter
sleep 1.2
if python3 -I - "$FAKE_AGENT_LOG" <<'PY'
import json,sys
data=b"".join(bytes.fromhex(json.loads(l)["hex"]) for l in open(sys.argv[1]))
want=b"\x1b[200~fix the bug\nthen add a test\x1b[201~\r"
sys.exit(0 if want in data else (print(repr(data)) or 1))
PY
then ok "B: agent received ONE bracketed paste of both lines, then Enter, no confirm"; else bad "B: bytes at agent"; fi
[ "$(blocks | wc -w)" = 2 ] && ok "B: composer stayed open" || bad "B: stay mode"
wait_for "$COMP" 'Sent 2 line' && ok "B: status says sent" || bad "B: status: $(cap "$COMP" | tail -2)"

# --- C: history search (own history + ledger fixture) -----------------------
sk "$COMP" ctrl+r
wait_for "$COMP" 'history:' && ok "C: ctrl+r opens history" || bad "C: history view: $(cap "$COMP")"
tx "$COMP" 'flaky'
wait_for "$COMP" 'fix the flaky test.*\(\+1 lines\)' && ok "C: ledger fixture entry found by fuzzy query" || bad "C: ledger entry: $(cap "$COMP")"
sk "$COMP" enter
wait_for "$COMP" 'then rerun it' && ok "C: selection loaded into the editor (multi-line)" || bad "C: load: $(cap "$COMP")"
sk "$COMP" escape; sk "$COMP" escape   # armed discard, then discard + close
sleep 0.6
[ "$(blocks)" = "$ORIGIN" ] && ok "C: double Esc discarded the draft and closed" || bad "C: close: $(blocks)"
sk "$ORIGIN" ctrl+d; sleep 0.3

# --- D: multi-line to a non-shell foreground asks for confirmation ----------
tx "$ORIGIN" 'sleep 30'; sk "$ORIGIN" enter; sleep 0.5
open_composer || bad "D: composer did not start"
wait_for "$COMP" '\[running\]' && ok "D: header shows a running non-shell process" || bad "D: header: $(cap "$COMP" | head -1)"
tx "$COMP" 'a'; sk "$COMP" shift+enter; tx "$COMP" 'b'; sk "$COMP" enter
wait_for "$COMP" 'Send 2 lines and press Enter' && ok "D: confirmation shown (sleep has bracketed paste off, so newlines would run)" || bad "D: confirm: $(cap "$COMP")"
sk "$COMP" n
wait_for "$COMP" 'compose' && wait_for "$COMP" '^│b' && ok "D: declining keeps the draft" || bad "D: after n: $(cap "$COMP")"
sk "$COMP" escape; sk "$COMP" escape; sleep 0.5
sk "$ORIGIN" ctrl+c; sleep 0.3

# --- E: the repo's own init.lua works with `rex do` ---------------------------
# Regression: init.lua used to return the module, and `rex do` failed to print it.
if REX_COMPOSER_BIN="$BIN" rex do "$ROOT/init.lua" --action composer_open -s "$SID" -b "$ORIGIN" >/dev/null 2>"$WORK/e.err"; then
  ok "E: rex do init.lua --action composer_open exits 0"
else
  bad "E: rex do init.lua failed: $(cat "$WORK/e.err")"
fi
COMP=""
for _ in $(seq 40); do
  for b in $(blocks); do [ "$b" != "$ORIGIN" ] && COMP=$b; done
  [ -n "$COMP" ] && break; sleep 0.25
done
[ -n "$COMP" ] && wait_for "$COMP" 'compose' 40 && ok "E: init.lua opened the composer" || bad "E: no composer from init.lua"
[ -n "$COMP" ] && { sk "$COMP" escape; sleep 0.5; }

echo; echo "passed=$pass failed=$fail"
[ "$fail" = 0 ]
