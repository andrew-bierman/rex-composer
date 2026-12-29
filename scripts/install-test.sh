#!/usr/bin/env bash
# Test install.sh against a local clone, in throwaway dirs. Never builds Rust or touches real config.
#   scripts/install-test.sh
set -euo pipefail

# mise exports CARGO_TARGET_DIR=<repo>/target. The stub cargo below would write
# its fake binary there, over the real release build.
unset CARGO_TARGET_DIR PREFIX REF XDG_CONFIG_HOME REX_COMPOSER_DIR REX_CONFIG_DIR REPO_URL NO_BUILD

ROOT=$(cd "$(dirname "$0")/.." && pwd)
SCRATCH_BASE="${REX_COMPOSER_TEST_TMP:-$HOME/.cache/rex-composer/tmp}"
mkdir -p "$SCRATCH_BASE"
WORK=$(mktemp -d "$SCRATCH_BASE/install-test.XXXXXX")
RUNNING_PID=""
trap '[ -z "$RUNNING_PID" ] || kill "$RUNNING_PID" 2>/dev/null || true; chmod -R u+w "$WORK" 2>/dev/null || true; rm -rf "$WORK"' EXIT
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

# ---- Edge cases. Each uses its own source repo and plugin dir, so state from above cannot mask a failure.
gitc() { git -C "$1" -c user.name=t -c user.email=t@example.com "${@:2}"; }
newsrc() { git init -q -b "${2:-main}" "$1"; mkdir -p "$1/lua"; echo 'return {}' > "$1/lua/rex_composer.lua"; gitc "$1" add -A; gitc "$1" commit -q -m one; }
# Like run, but the caller names REPO_URL and REX_COMPOSER_DIR.
run2() { HOME="$WORK/home" REX_CONFIG_DIR="$CFG" NO_BUILD="${NO_BUILD-1}" bash "$ROOT/install.sh"; }
tagof() { git -C "$1" describe --tags --exact-match; }
CARGO_OK_PATH="$WORK/cargo-bin:$NO_TOOL_PATH"
mkdir -p "$WORK/cargo-fail"
printf '#!/usr/bin/env bash\necho "error: could not compile rex-composer" >&2\nexit 101\n' > "$WORK/cargo-fail/cargo"
chmod +x "$WORK/cargo-fail/cargo"
CARGO_FAIL_PATH="$WORK/cargo-fail:$NO_TOOL_PATH"

# A prerelease tag (hyphen; the release workflow marks it a prerelease) is not the default ref.
commit five; git -C "$SRC" tag v0.1.0-rc.1
run >/dev/null 2>&1
[ "$(tagof "$PLUG")" = v0.0.2 ] || fail "unset REF picked the prerelease tag: $(tagof "$PLUG")"
REF=v0.1.0-rc.1 run >/dev/null 2>&1
[ "$(tagof "$PLUG")" = v0.1.0-rc.1 ] || fail "REF=<prerelease tag> not honored"
# ... unless it is the only kind of tag there is.
newsrc "$WORK/src-pre"; git -C "$WORK/src-pre" tag v0.1.0-rc.1
REPO_URL="$WORK/src-pre" REX_COMPOSER_DIR="$WORK/home/plug-pre" run2 >/dev/null 2>&1
[ "$(tagof "$WORK/home/plug-pre")" = v0.1.0-rc.1 ] || fail "prerelease-only repo did not fall back to the prerelease tag"
# No tags at all: the default branch, whatever its name, and a re-run follows it.
newsrc "$WORK/src-notag" trunk
OUT6=$(REPO_URL="$WORK/src-notag" REX_COMPOSER_DIR="$WORK/home/plug-notag" run2 2>/dev/null)
grep -q "installed rex-composer trunk (" <<<"$OUT6" || fail "tagless repo did not install the default branch: $OUT6"
gitc "$WORK/src-notag" commit -q --allow-empty -m two
REPO_URL="$WORK/src-notag" REX_COMPOSER_DIR="$WORK/home/plug-notag" run2 >/dev/null 2>&1
[ "$(git -C "$WORK/home/plug-notag" rev-parse HEAD)" = "$(git -C "$WORK/src-notag" rev-parse HEAD)" ] || fail "tagless re-run did not follow the default branch"

# A tag moved upstream: the re-run follows it (a plain `fetch --tags` is rejected, silently under -q).
newsrc "$WORK/src-moved"; git -C "$WORK/src-moved" tag v1.0.0
REPO_URL="$WORK/src-moved" REX_COMPOSER_DIR="$WORK/home/plug-moved" run2 >/dev/null 2>&1
gitc "$WORK/src-moved" commit -q --allow-empty -m two; git -C "$WORK/src-moved" tag -f v1.0.0 >/dev/null
MOVED_OUT=$(REPO_URL="$WORK/src-moved" REX_COMPOSER_DIR="$WORK/home/plug-moved" run2 2>&1) || fail "re-run after an upstream tag move failed: $MOVED_OUT"
[ "$(git -C "$WORK/home/plug-moved" rev-parse HEAD)" = "$(git -C "$WORK/src-moved" rev-parse HEAD)" ] || fail "re-run did not follow the moved tag"

# An explicit REPO_URL on a re-run replaces the remote the first run cloned from.
git clone -q "$WORK/src-moved" "$WORK/src-fork"
gitc "$WORK/src-fork" commit -q --allow-empty -m fork; git -C "$WORK/src-fork" tag v2.0.0
REPO_URL="$WORK/src-fork" REX_COMPOSER_DIR="$WORK/home/plug-moved" run2 >/dev/null 2>&1
[ "$(git -C "$WORK/home/plug-moved" remote get-url origin)" = "$WORK/src-fork" ] || fail "explicit REPO_URL did not replace origin on re-run"
[ "$(tagof "$WORK/home/plug-moved")" = v2.0.0 ] || fail "re-run with a new REPO_URL still installed from the old remote"

# A failed build exits with the build's status. On an upgrade the checkout goes back to the revision
# the installed sidecar was built from; a retry that builds then upgrades both.
newsrc "$WORK/src-up"; git -C "$WORK/src-up" tag v1.0.0
UP_PLUG="$WORK/home/plug-up"; UP_PFX="$WORK/p-up"
CARGO_LOG="$WORK/cargo-up.log" PATH="$CARGO_OK_PATH" REPO_URL="$WORK/src-up" REX_COMPOSER_DIR="$UP_PLUG" PREFIX="$UP_PFX" NO_BUILD='' run2 >/dev/null 2>&1
[ -x "$UP_PFX/bin/rex-composer" ] || fail "upgrade fixture: first install did not build"
cp "$UP_PFX/bin/rex-composer" "$WORK/up-binary.before"
echo '-- v1.1.0' >> "$WORK/src-up/lua/rex_composer.lua"; gitc "$WORK/src-up" commit -q -am two; git -C "$WORK/src-up" tag v1.1.0
rc=0
UP_OUT=$(PATH="$CARGO_FAIL_PATH" REPO_URL="$WORK/src-up" REX_COMPOSER_DIR="$UP_PLUG" PREFIX="$UP_PFX" NO_BUILD='' run2 2>&1) || rc=$?
[ "$rc" = 101 ] || fail "failed build exited $rc, want cargo's 101: $UP_OUT"
grep -q 'sidecar build failed' <<<"$UP_OUT" || fail "failed build not reported: $UP_OUT"
grep -q 'Next: rex config reload' <<<"$UP_OUT" && fail "failed build still printed the next steps"
[ "$(tagof "$UP_PLUG")" = v1.0.0 ] || fail "failed upgrade left the plugin on $(tagof "$UP_PLUG") next to the v1.0.0 sidecar"
grep -q 'v1.1.0' "$UP_PLUG/lua/rex_composer.lua" && fail "failed upgrade left the new Lua in place"
cmp -s "$UP_PFX/bin/rex-composer" "$WORK/up-binary.before" || fail "failed upgrade touched the installed sidecar"
CARGO_LOG="$WORK/cargo-up.log" PATH="$CARGO_OK_PATH" REPO_URL="$WORK/src-up" REX_COMPOSER_DIR="$UP_PLUG" PREFIX="$UP_PFX" NO_BUILD='' run2 >/dev/null 2>&1
[ "$(tagof "$UP_PLUG")" = v1.1.0 ] || fail "retry after a failed upgrade did not upgrade"
# First install with a failing build: same exit status, nothing in PREFIX.
rc=0
PATH="$CARGO_FAIL_PATH" REPO_URL="$WORK/src-up" REX_COMPOSER_DIR="$WORK/home/plug-fresh-fail" PREFIX="$WORK/p-fresh-fail" NO_BUILD='' run2 >/dev/null 2>&1 || rc=$?
[ "$rc" = 101 ] || fail "failed first build exited $rc, want 101"
[ ! -e "$WORK/p-fresh-fail/bin/rex-composer" ] || fail "failed first build left a binary"

# A destination that cannot be written fails loudly and leaves no partial binary.
mkdir -p "$WORK/p-ro"; chmod 555 "$WORK/p-ro"
if [ ! -w "$WORK/p-ro" ]; then
  rc=0
  RO_OUT=$(CARGO_LOG="$WORK/cargo-ro.log" PATH="$CARGO_OK_PATH" REPO_URL="$SRC" REX_COMPOSER_DIR="$WORK/home/plug-ro" PREFIX="$WORK/p-ro" NO_BUILD='' run2 2>&1) || rc=$?
  [ "$rc" != 0 ] || fail "read-only PREFIX reported success"
  grep -q 'sidecar build failed' <<<"$RO_OUT" || fail "read-only PREFIX failure not reported: $RO_OUT"
fi
chmod 755 "$WORK/p-ro"

# Replacing a sidecar that is running works (no "Text file busy") and the new one is in place.
# A copied python3 needs PYTHONHOME pinned: a relocatable python3 (mise) derives
# its prefix from the executable's path, so the copy would fall back to /install.
mkdir -p "$WORK/p-running/bin"; cp "$(command -v python3)" "$WORK/p-running/bin/rex-composer"
PYTHONHOME="$(python3 -c 'import sys; print(sys.base_prefix)')" "$WORK/p-running/bin/rex-composer" -c 'import time; time.sleep(60)' & RUNNING_PID=$!
sleep 0.2
RUN_OUT=$(CARGO_LOG="$WORK/cargo-running.log" PATH="$CARGO_OK_PATH" REPO_URL="$SRC" REX_COMPOSER_DIR="$WORK/home/plug-running" PREFIX="$WORK/p-running" NO_BUILD='' run2 2>&1) || fail "install over a running sidecar failed: $RUN_OUT"
kill -0 "$RUNNING_PID" 2>/dev/null || fail "running-sidecar fixture exited early"
[ "$("$WORK/p-running/bin/rex-composer")" = stub-rex-composer ] || fail "running sidecar was not replaced"
kill "$RUNNING_PID" 2>/dev/null || true; wait "$RUNNING_PID" 2>/dev/null || true; RUNNING_PID=""

# Paths with spaces: clone, build, install, and a snippet and build hint that still work when pasted.
SP_PLUG="$WORK/home/my plugins/rex composer"; SP_PFX="$WORK/my prefix"
SP_OUT=$(CARGO_LOG="$WORK/cargo-space.log" PATH="$CARGO_OK_PATH" REPO_URL="$SRC" REX_COMPOSER_DIR="$SP_PLUG" PREFIX="$SP_PFX" NO_BUILD='' run2 2>&1) || fail "paths with spaces failed: $SP_OUT"
[ -x "$SP_PFX/bin/rex-composer" ] || fail "PREFIX with a space: binary not installed"
grep -qF 'dofile(os.getenv("HOME") .. "/my plugins/rex composer/lua/rex_composer.lua")' <<<"$SP_OUT" || fail "snippet wrong for a plugin dir with spaces: $SP_OUT"
SP_HINT=$(REPO_URL="$SRC" REX_COMPOSER_DIR="$SP_PLUG" run2 2>/dev/null)
grep -qF "cd \"$SP_PLUG\" && mise trust" <<<"$SP_HINT" || fail "build hint does not quote the plugin dir: $SP_HINT"

# The PATH warning is about the directory the binary actually went to.
WARN=$(PATH="$WORK/p/bin:$PATH" PREFIX="$WORK/p" run 2>&1 >/dev/null)
grep -q 'warning:' <<<"$WARN" && fail "warned although PREFIX/bin is on PATH: $WARN"
WARN=$(PREFIX="$WORK/p" run 2>&1 >/dev/null)
grep -qF "warning: $WORK/p/bin is not on PATH" <<<"$WARN" || fail "no warning for a PREFIX/bin that is not on PATH: $WARN"
WARN=$(run 2>&1 >/dev/null)
grep -qF 'warning: ~/.local/bin is not on PATH' <<<"$WARN" || fail "default-prefix PATH warning missing: $WARN"
WARN=$(PATH="$WORK/home/.local/bin:$PATH" run 2>&1 >/dev/null)
grep -q 'warning:' <<<"$WARN" && fail "warned although ~/.local/bin is on PATH: $WARN"

# No HOME (cron, some containers): one clear error before anything is cloned, even with every dir explicit.
for how in unset empty; do
  rc=0
  if [ "$how" = unset ]; then
    NOHOME_OUT=$(env -u HOME REPO_URL="$SRC" REX_COMPOSER_DIR="$WORK/nohome-plug" PREFIX="$WORK/nohome-pfx" REX_CONFIG_DIR="$CFG" NO_BUILD=1 bash "$ROOT/install.sh" 2>&1) || rc=$?
  else
    NOHOME_OUT=$(HOME='' REPO_URL="$SRC" REX_COMPOSER_DIR="$WORK/nohome-plug" PREFIX="$WORK/nohome-pfx" REX_CONFIG_DIR="$CFG" NO_BUILD=1 bash "$ROOT/install.sh" 2>&1) || rc=$?
  fi
  [ "$rc" = 1 ] || fail "HOME $how: exit $rc, want 1: $NOHOME_OUT"
  [ "$NOHOME_OUT" = 'HOME is not set; set it (or run as a user with a home directory)' ] || fail "HOME $how: unclear error: $NOHOME_OUT"
  [ ! -e "$WORK/nohome-plug" ] || fail "HOME $how: cloned before failing"
done
grep -q 'NO_BUILD' <<<"$(env -u HOME bash "$ROOT/install.sh" --help)" || fail "--help needs HOME"

# An existing directory that is not a clone is left alone and the run fails.
mkdir -p "$WORK/home/not-a-clone"; echo keep > "$WORK/home/not-a-clone/file"
REPO_URL="$SRC" REX_COMPOSER_DIR="$WORK/home/not-a-clone" run2 >/dev/null 2>&1 && fail "installed over a directory that is not a clone"
[ "$(cat "$WORK/home/not-a-clone/file")" = keep ] || fail "non-clone directory was modified"

# A download cut off at any line (curl | bash) runs nothing and exits nonzero. Lines before the
# opening brace are comments and `set`; from the brace on, the shell must refuse the script.
BRACE=$(awk '$0 == "{" { print NR; exit }' "$ROOT/install.sh")
[ -n "$BRACE" ] || fail "install.sh lost the brace group that guards against a truncated download"
TOTAL=$(wc -l < "$ROOT/install.sh")
[ "$(tail -n1 "$ROOT/install.sh")" = '}' ] || fail "install.sh must end with the closing brace"
k=$BRACE
while [ "$k" -lt "$TOTAL" ]; do
  rc=0
  head -n "$k" "$ROOT/install.sh" | HOME="$WORK/trunc-home" REPO_URL="$SRC" NO_BUILD=1 bash >/dev/null 2>&1 || rc=$?
  [ "$rc" != 0 ] || fail "install.sh cut off after line $k exited 0"
  [ ! -e "$WORK/trunc-home" ] || fail "install.sh cut off after line $k still ran"
  k=$((k + 1))
done
# The same script without its final newline is complete and runs.
PIPED2=$(printf '%s' "$(cat "$ROOT/install.sh")" | HOME="$WORK/home" REX_CONFIG_DIR="$CFG" REX_COMPOSER_DIR="$PLUG" REPO_URL="$SRC" NO_BUILD=1 bash 2>/dev/null)
grep -qx 'Next: rex config reload && rex config check' <<<"$PIPED2" || fail "piped run without a trailing newline failed"

echo INSTALL_SH_OK
