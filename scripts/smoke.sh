#!/usr/bin/env bash
# Smoke tests against a disposable local Rex instance with fixture panes.
#
#   mise run build && scripts/smoke.sh
#
# Drives the real sidecar through `rex send` / `rex send-key` and reads results
# back with `rex capture`. It cannot test a real GUI keyboard, mouse or window
# resize: the throwaway session has no attached client. Mouse events are
# injected with `block.event` (section F), not from a physical mouse.
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
if [[ ${1:-} != --fixture ]]; then
  binary=${REX_COMPOSER_BIN:-$ROOT/target/release/rex-composer}
  if [[ ! -x "$binary" ]]; then
    echo "Build Composer or set REX_COMPOSER_BIN to the executable sidecar" >&2
    exit 2
  fi
  binary=$(cd "$(dirname "$binary")" && printf '%s/%s\n' "$PWD" "$(basename "$binary")")
  exec python3 -I "$ROOT/tests/isolated-rex.py" bash "$ROOT/scripts/smoke.sh" --fixture "$binary"
fi
if [[ ${REX_TEST_SOCKET:-} != "$HOME/rex.sock" || ! -S "$HOME/rex.sock" ||
      $(command -v rex) != "$HOME/bin/rex" ]]; then
  echo "Missing isolated Rex fixture" >&2
  exit 2
fi
SIDECAR=$2
WORK=$HOME/smoke
export TMPDIR=$WORK/tmp
mkdir -p "$TMPDIR" "$WORK/ledger"
BIN=$WORK/rex-composer
# Rex prepends its own executable directory to pane PATH. Restore the socket-pinned shim.
# The sidecar checks REX_BIN_DIR before PATH, so pin both.
{
  printf '#!/usr/bin/env bash\n'
  printf 'export REX_BIN_DIR=%q\n' "$HOME/bin"
  printf 'export PATH=%q:"$PATH"\n' "$HOME/bin"
  printf 'exec %q "$@"\n' "$SIDECAR"
} > "$BIN"
chmod +x "$BIN"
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
python3 -I - "$ROOT/lua/rex_composer.lua" "$BIN" "$WORK/history.jsonl" "$WORK/ledger" > "$WORK/init.lua" <<'PY'
import os
import sys


def lua_string(path):
    # Lua decimal escapes preserve the original filesystem bytes.
    escaped = "".join(
        chr(byte) if 32 <= byte <= 126 and byte not in b'"\\' else f"\\{byte:03d}"
        for byte in os.fsencode(path)
    )
    return f'"{escaped}"'


module, binary, history, ledger = map(lua_string, sys.argv[1:])
print(f"""dofile({module}).setup{{
  editor = "builtin", bin = {binary}, history_file = {history}, ledger_dir = {ledger},
  enter_delay_ms = 150, agents = {{ "python", "python3" }},
}}""")
PY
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
for _ in $(seq 80); do
  [ "$(blocks)" = "$ORIGIN" ] && break
  sleep 0.25
done
[ "$(blocks)" = "$ORIGIN" ] && ok "A: composer pane closed itself" || bad "A: blocks: $(blocks)"
[ "$(focused)" = "$ORIGIN" ] && ok "A: focus returned to origin" || bad "A: focus: $(focused)"
grep -q 'echo one\\necho two' "$WORK/history.jsonl" && ok "A: submission saved to composer history" || bad "A: history file"

# --- B: agent pane, stay-open mode ------------------------------------------
# macOS Rex reports the interpreter rather than exec -a argv0. The generated
# config allowlists Python only for this isolated fake-agent fixture.
printf -v recorder '%q' "$ROOT/tests/smoke/claude"
printf -v recorder_log '%q' "$FAKE_AGENT_LOG"
printf -v agent_command '%q' "exec -a claude python3 $recorder"
tx "$ORIGIN" "FAKE_AGENT_LOG=$recorder_log bash -c $agent_command"; sk "$ORIGIN" enter
wait_for "$ORIGIN" 'FAKE-AGENT-READY' && ok "B: fake agent running" || bad "B: fake agent"
open_composer after=stay || bad "B: composer did not start"
wait_for "$COMP" 'agent:(claude|python3?)' && ok "B: header recognises the agent" || bad "B: header: $(cap "$COMP" | head -1)"
tx "$COMP" 'fix the bug'; sk "$COMP" shift+enter; tx "$COMP" 'then add a test'; sk "$COMP" enter
sleep 1.2
if python3 -I - "$FAKE_AGENT_LOG" <<'PY'
import json,sys
data=b"".join(bytes.fromhex(json.loads(l)["hex"]) for l in open(sys.argv[1]))
want=b"\x1b[200~fix the bug\nthen add a test\x1b[201~\r"
sys.exit(0 if want == data else (print(repr(data)) or 1))
PY
then ok "B: agent received ONE bracketed paste of both lines, then Enter, no confirm"; else bad "B: bytes at agent"; fi
[ "$(blocks | wc -w)" -eq 2 ] && ok "B: composer stayed open" || bad "B: stay mode"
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

# --- D: mode-off cancellation and confirmed paste without a trailing Enter ---
export FAKE_AGENT_LOG=$WORK/mode-off.log
: > "$FAKE_AGENT_LOG"
printf -v recorder_log '%q' "$FAKE_AGENT_LOG"
tx "$ORIGIN" "FAKE_AGENT_LOG=$recorder_log FAKE_AGENT_PASTE=off python3 -I $recorder"; sk "$ORIGIN" enter
wait_for "$ORIGIN" 'FAKE-AGENT-READY off' && ok "D: mode-off recorder ready" || bad "D: recorder did not start"
if rex block call -s "$SID" -b "$ORIGIN" modes | python3 -I -c '
import json, sys
modes = json.load(sys.stdin)["modes"]
assert [m["set"] for m in modes if m["name"] == "bracketed_paste"] == [False]
'; then ok "D: Rex reports bracketed paste off"; else bad "D: unexpected terminal modes"; fi

# A marker proves the recorder read past earlier delivery before asserting the exact bytes.
assert_recorded() {
  local marker=$1 want=$2
  rex block call -s "$SID" -b "$ORIGIN" write "{\"data\":\"$marker\"}" >/dev/null
  python3 -I - "$FAKE_AGENT_LOG" "$marker" "$want" <<'PYFIXTURE'
import json
from pathlib import Path
import sys
import time

log, marker, expected = Path(sys.argv[1]), sys.argv[2].encode(), sys.argv[3].encode()
deadline = time.monotonic() + 5
while time.monotonic() < deadline:
    lines = log.read_text().splitlines(keepends=True)
    data = b"".join(bytes.fromhex(json.loads(line)["hex"]) for line in lines if line.endswith("\n"))
    if marker in data:
        if data != expected:
            raise SystemExit(f"expected {expected!r}, received {data!r}")
        break
    time.sleep(0.05)
else:
    raise SystemExit(f"recorder did not receive {marker!r}")
PYFIXTURE
}

open_composer || bad "D: composer did not start"
tx "$COMP" 'off-one'; sk "$COMP" shift+enter; tx "$COMP" 'off-two'; sk "$COMP" enter
wait_for "$COMP" 'Send 2 lines and press Enter' && ok "D: confirmation shown with bracketed paste off" || bad "D: confirm: $(cap "$COMP")"
sk "$COMP" n
if wait_for "$COMP" 'compose' && screen_has "$COMP" 'off-one' && screen_has "$COMP" 'off-two'; then
  ok "D: declining keeps both lines of the draft"
else
  bad "D: after n: $(cap "$COMP")"
fi
assert_recorded CANCEL-BARRIER CANCEL-BARRIER && ok "D: no bytes arrived before or after declining" || bad "D: cancelled send wrote to target"

sk "$COMP" ctrl+o
wait_for "$COMP" 'Send 2 lines[?]' && ok "D: submit without trailing Enter still asks for confirmation" || bad "D: no-Enter confirm: $(cap "$COMP")"
sk "$COMP" y
for _ in $(seq 40); do
  [ "$(blocks)" = "$ORIGIN" ] && break
  sleep 0.25
done
[ "$(blocks)" = "$ORIGIN" ] && ok "D: confirmed composer closed after delivery" || bad "D: composer did not close"
assert_recorded SEND-BARRIER $'CANCEL-BARRIERoff-one\roff-twoSEND-BARRIER' &&
  ok "D: confirmed paste delivered once, without a trailing Enter" || bad "D: wrong bytes on confirmed send"
sk "$ORIGIN" ctrl+d; sleep 0.3

# --- F: mouse, selection and clipboard ---------------------------------------
# Mouse events are injected with block.event (the same path a Rex client uses);
# a physical mouse through a GUI client is NOT covered. pbcopy/pbpaste are fakes
# first on the sidecar's PATH so the smoke run never touches a real clipboard.
printf '#!/bin/sh\ncat > "%s"\n' "$WORK/clip.txt" > "$HOME/bin/pbcopy"
printf '#!/bin/sh\ncat "%s"\n' "$WORK/clip.txt" > "$HOME/bin/pbpaste"
chmod +x "$HOME/bin/pbcopy" "$HOME/bin/pbpaste"
: > "$WORK/clip.txt"
mev() { # action x y [button]
  rex api call block.event "{\"session_id\":\"$SID\",\"block_id\":\"$COMP\",\"event\":{\"type\":\"mouse\",\"payload\":{\"action\":\"$1\",\"button\":\"${4:-left}\",\"x\":$2,\"y\":$3}}}" >/dev/null
}
if open_composer after=stay; then ok "F: composer opened"; else bad "F: composer did not start"; fi
rex block call -s "$SID" -b "$COMP" modes | python3 -I -c '
import json, sys
on = {m["name"] for m in json.load(sys.stdin)["modes"] if m["set"]}
assert {"mouse_event_button", "mouse_format_sgr"} <= on, on
' && ok "F: composer asked Rex for button-event mouse reporting (SGR)" || bad "F: mouse modes not set"
tx "$COMP" 'echo hello world'
wait_for "$COMP" 'echo hello world' || bad "F: typed text: $(cap "$COMP")"
# Text starts at column 1, row 2 (header, then the border).
mev press 6 2; mev release 6 2; tx "$COMP" 'X'
wait_for "$COMP" 'echo Xhello world' && ok "F: click placed the cursor between 'echo ' and 'hello'" || bad "F: click: $(cap "$COMP")"
mev press 1 2; mev motion 5 2; mev release 5 2; tx "$COMP" 'Z'
wait_for "$COMP" 'Z Xhello world' && ok "F: drag selected 'echo' and typing replaced it" || bad "F: drag: $(cap "$COMP")"
mev press 5 2; mev release 5 2; mev press 5 2; mev release 5 2   # double click on the word
sk "$COMP" ctrl+shift+c
for _ in $(seq 20); do [ "$(cat "$WORK/clip.txt")" = "Xhello" ] && break; sleep 0.25; done
[ "$(cat "$WORK/clip.txt")" = "Xhello" ] && ok "F: double-click selected the word; Ctrl+Shift+C reached the clipboard helper" || bad "F: clipboard helper got: $(cat "$WORK/clip.txt")"
rex api call com.superlogical.terminal.clipboard_read "{\"session_id\":\"$SID\",\"block_id\":\"$COMP\"}" |
  python3 -I -c 'import json,sys; assert json.load(sys.stdin)["data"] == "Xhello"' && ok "F: Rex captured the OSC 52 copy" || bad "F: no OSC 52 clipboard in Rex"
printf 'FROM-SYSTEM' > "$WORK/clip.txt"
sk "$COMP" ctrl+v
wait_for "$COMP" 'FROM-SYSTEM' && ok "F: Ctrl+V pasted the system clipboard" || bad "F: ctrl+v: $(cap "$COMP")"
sk "$COMP" escape; sk "$COMP" escape; sleep 0.6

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
