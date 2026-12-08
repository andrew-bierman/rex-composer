#!/usr/bin/env bash
# Test install.sh against a local clone, in throwaway dirs. Never builds Rust or touches real config.
#   scripts/install-test.sh
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
SCRATCH_BASE="${REX_COMPOSER_TEST_TMP:-$HOME/.cache/rex-composer/tmp}"
mkdir -p "$SCRATCH_BASE"
WORK=$(mktemp -d "$SCRATCH_BASE/install-test.XXXXXX")
trap 'rm -rf "$WORK"' EXIT
fail() { echo "install-test: $*" >&2; exit 1; }

# Source clone with a v* tag so default-ref resolution is exercised; the repo under test is not touched.
SRC="$WORK/src"
git init -q -b main "$SRC"
cp "$ROOT/install.sh" "$SRC/"
mkdir -p "$SRC/lua"; echo 'return {}' > "$SRC/lua/rex_composer.lua"
git -C "$SRC" add -A
git -C "$SRC" -c user.name=t -c user.email=t@example.com commit -q -m one
git -C "$SRC" tag v0.0.1
echo '-- later' >> "$SRC/lua/rex_composer.lua"
git -C "$SRC" -c user.name=t -c user.email=t@example.com commit -q -am two
UNTAGGED=$(git -C "$SRC" rev-parse --short HEAD)

CFG="$WORK/cfg"; PLUG="$WORK/home/plugins/rex-composer"
mkdir -p "$CFG"; printf -- '-- user line\n' > "$CFG/init.lua"
run() { HOME="$WORK/home" REX_CONFIG_DIR="$CFG" REX_COMPOSER_DIR="$PLUG" REPO_URL="$SRC" NO_BUILD=1 bash "$ROOT/install.sh" "$@"; }

bash -n "$ROOT/install.sh"
run --help | grep -q 'NO_BUILD' || fail "--help missing"

OUT1=$(run 2>/dev/null); OUT2=$(run 2>/dev/null)
[ -f "$PLUG/lua/rex_composer.lua" ] || fail "plugin not cloned"
[ "$(git -C "$PLUG" describe --tags --exact-match)" = v0.0.1 ] || fail "default ref is not the latest v* tag"
grep -q 'later' "$PLUG/lua/rex_composer.lua" && fail "tag checkout included untagged commit"
[ "$OUT1" = "$OUT2" ] || fail "second run output differs (not idempotent)"
[ "$(cat "$CFG/init.lua")" = "-- user line" ] || fail "init.lua was modified; README says the installer never edits it"
grep -q 'dofile(' <<<"$OUT1" || fail "snippet not printed"
grep -q 'Next: rex config reload' <<<"$OUT1" || fail "missing next step"
grep -q 'skipped the build' <<<"$OUT1" || fail "NO_BUILD not honored"
git -C "$PLUG" status --porcelain | grep -q . && fail "checkout dirty"

# REF override: a branch tracks the remote tip.
OUT3=$(REF=main run)
grep -q "main ($UNTAGGED)" <<<"$OUT3" || fail "REF=main did not resolve to remote tip"
# No init.lua at all: still not created.
rm "$CFG/init.lua"; run >/dev/null
[ ! -e "$CFG/init.lua" ] || fail "installer created init.lua"
# Non-default PREFIX prints the bin note.
OUT4=$(PREFIX="$WORK/p" run 2>&1)
grep -q 'set bin = ' <<<"$OUT4" || fail "PREFIX note missing"

echo INSTALL_SH_OK
