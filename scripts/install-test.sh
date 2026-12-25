#!/usr/bin/env bash
# Test install.sh against a local clone, in throwaway dirs. Never builds Rust or touches real config.
#   scripts/install-test.sh
set -euo pipefail

# mise exports CARGO_TARGET_DIR=<repo>/target. The stub cargo below would write
# its fake binary there, over the real release build.
unset CARGO_TARGET_DIR PREFIX REF XDG_CONFIG_HOME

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
run() { HOME="$WORK/home" REX_CONFIG_DIR="$CFG" REX_COMPOSER_DIR="$PLUG" REPO_URL="$SRC" NO_BUILD="${NO_BUILD-1}" bash "$ROOT/install.sh" "$@"; }
commit() { git -C "$SRC" -c user.name=t -c user.email=t@example.com commit -q --allow-empty -m "$1"; }

bash -n "$ROOT/install.sh"
run --help | grep -q 'NO_BUILD' || fail "--help missing"

OUT1=$(run 2>/dev/null); OUT2=$(run 2>/dev/null)
[ -f "$PLUG/lua/rex_composer.lua" ] || fail "plugin not cloned"
[ "$(git -C "$PLUG" describe --tags --exact-match)" = v0.0.1 ] || fail "default ref is not the latest v* tag"
grep -q 'later' "$PLUG/lua/rex_composer.lua" && fail "tag checkout included untagged commit"
[ "$OUT1" = "$OUT2" ] || fail "second run output differs (not idempotent)"
[ "$(cat "$CFG/init.lua")" = "-- user line" ] || fail "init.lua was modified; README says the installer never edits it"
grep -q 'dofile(' <<<"$OUT1" || fail "snippet not printed"
grep -qx 'Next: rex config reload && rex config check' <<<"$OUT1" || fail "missing next step"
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

# Upstream moves: a branch REF picks up a new commit; an unset REF moves to a newer v* tag.
commit three
THREE=$(git -C "$SRC" rev-parse HEAD)
REF=main run >/dev/null 2>&1
[ "$(git -C "$PLUG" rev-parse HEAD)" = "$THREE" ] || fail "branch REF re-run did not pick up new commit"
commit four; git -C "$SRC" tag v0.0.2
run >/dev/null 2>&1
[ "$(git -C "$PLUG" describe --tags --exact-match)" = v0.0.2 ] || fail "unset REF did not move to the newest tag"

# Build path with a stub mise: PREFIX is passed through and the build runs in the plugin dir.
mkdir -p "$WORK/bin"
cat > "$WORK/bin/mise" <<'STUB'
#!/usr/bin/env bash
echo "$* PREFIX=${PREFIX-} PWD=$PWD" >> "$MISE_LOG"
STUB
chmod +x "$WORK/bin/mise"
MISE_LOG="$WORK/mise.log" PATH="$WORK/bin:$PATH" PREFIX="$WORK/p" NO_BUILD='' run >/dev/null 2>&1
grep -q "^run install PREFIX=$WORK/p PWD=.*install-test.*/rex-composer$" "$WORK/mise.log" || fail "build did not run with PREFIX in plugin dir: $(cat "$WORK/mise.log")"
grep -q '^install ' "$WORK/mise.log" || fail "mise install not run"

# Piped execution (curl | bash): main() wrapping works, including --help.
PIPED=$(HOME="$WORK/home" REX_CONFIG_DIR="$CFG" REX_COMPOSER_DIR="$PLUG" REPO_URL="$SRC" NO_BUILD=1 bash < "$ROOT/install.sh" 2>/dev/null)
grep -qx 'Next: rex config reload && rex config check' <<<"$PIPED" || fail "piped run failed"
bash -s -- --help < "$ROOT/install.sh" | grep -q 'NO_BUILD' || fail "piped --help failed"

# Build a PATH that excludes mise and cargo (even if mise lives in /usr/bin).
NO_TOOL_PATH=""
idx=0
IFS=: read -ra _dirs <<< "$PATH"
for d in "${_dirs[@]}"; do
  [ -d "$d" ] || continue
  if [ -e "$d/mise" ] || [ -e "$d/cargo" ]; then
    shadow="$WORK/shadow-$idx"
    mkdir -p "$shadow"
    for f in "$d"/*; do
      [ -e "$f" ] || continue
      base=$(basename "$f")
      [ "$base" = "mise" ] || [ "$base" = "cargo" ] && continue
      ln -s "$f" "$shadow/$base"
    done
    NO_TOOL_PATH="${NO_TOOL_PATH:+$NO_TOOL_PATH:}$shadow"
    idx=$((idx + 1))
  else
    NO_TOOL_PATH="${NO_TOOL_PATH:+$NO_TOOL_PATH:}$d"
  fi
done

# Neither mise nor cargo on PATH: prints a clear message.
NO_TOOL_OUT=$(PATH="$NO_TOOL_PATH" NO_BUILD='' run 2>&1)
grep -q 'neither mise nor cargo found on PATH' <<<"$NO_TOOL_OUT" || fail "missing neither-mise-nor-cargo message: $NO_TOOL_OUT"

# Fallback to cargo when mise is absent from PATH: runs cargo build --release --locked -j 3 and installs binary.
mkdir -p "$WORK/cargo-bin"
cat > "$WORK/cargo-bin/cargo" <<'STUB'
#!/usr/bin/env bash
echo "$* PWD=$PWD" >> "$CARGO_LOG"
target_dir="${CARGO_TARGET_DIR:-target}"
mkdir -p "$target_dir/release"
printf '#!/usr/bin/env bash\necho stub-rex-composer\n' > "$target_dir/release/rex-composer"
chmod +x "$target_dir/release/rex-composer"
STUB
chmod +x "$WORK/cargo-bin/cargo"
CARGO_LOG="$WORK/cargo.log" PATH="$WORK/cargo-bin:$NO_TOOL_PATH" PREFIX="$WORK/p-cargo" NO_BUILD='' run >/dev/null 2>&1
grep -q "^build --release --locked -j 3 --target-dir target PWD=.*install-test.*/rex-composer$" "$WORK/cargo.log" || fail "cargo fallback did not run expected build: $(cat "$WORK/cargo.log")"
[ -x "$WORK/p-cargo/bin/rex-composer" ] || fail "cargo fallback did not install binary into PREFIX/bin"

# Cargo fallback also honors a custom CARGO_TARGET_DIR.
rm -rf "$PLUG/target"
CARGO_TARGET_DIR="$WORK/custom-target" CARGO_LOG="$WORK/cargo-custom.log" PATH="$WORK/cargo-bin:$NO_TOOL_PATH" PREFIX="$WORK/p-cargo-custom" NO_BUILD='' run >/dev/null 2>&1
[ -x "$WORK/p-cargo-custom/bin/rex-composer" ] || fail "cargo fallback did not honor CARGO_TARGET_DIR"
[ ! -e "$PLUG/target/release/rex-composer" ] || fail "custom CARGO_TARGET_DIR unexpectedly wrote to default target/"

# Relative paths mean the caller's directory, and Rex reads $XDG_CONFIG_HOME/rex.
OUT5=$(cd "$WORK" && HOME="$WORK/home" XDG_CONFIG_HOME="$WORK/xdg" REX_COMPOSER_DIR=rel-plug PREFIX=rel-pfx \
  REPO_URL="$SRC" NO_BUILD='' CARGO_LOG="$WORK/cargo-rel.log" PATH="$WORK/cargo-bin:$NO_TOOL_PATH" bash "$ROOT/install.sh" 2>/dev/null)
[ -x "$WORK/rel-pfx/bin/rex-composer" ] || fail "relative PREFIX not resolved from the caller's directory"
grep -qF "dofile(\"$WORK/rel-plug/lua/rex_composer.lua\")" <<<"$OUT5" || fail "snippet path is not absolute"
grep -qF "add this to $WORK/xdg/rex/init.lua" <<<"$OUT5" || fail "XDG_CONFIG_HOME ignored"

echo INSTALL_SH_OK
