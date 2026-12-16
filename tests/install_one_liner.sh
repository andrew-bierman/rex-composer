#!/usr/bin/env bash
# Real E2E test for install.sh piped execution (curl | bash style) without mise on PATH.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd -P)"
SCRATCH_BASE="${TMPDIR:-$HOME/.cache/rex-hygiene/tmp}"
mkdir -p "$SCRATCH_BASE"
WORK="$(mktemp -d "$SCRATCH_BASE/install-one-liner.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT

fail() { echo "install_one_liner: $*" >&2; exit 1; }

# Ensure cargo is discoverable before stripping mise from PATH.
SEARCH_PATH="$PATH"
if ! PATH="$SEARCH_PATH" command -v cargo >/dev/null 2>&1; then
  if [ -x "$HOME/.cargo/bin/cargo" ]; then
    SEARCH_PATH="$HOME/.cargo/bin:$SEARCH_PATH"
  elif command -v mise >/dev/null 2>&1 && mise which cargo >/dev/null 2>&1; then
    SEARCH_PATH="$(dirname "$(mise which cargo)"):$SEARCH_PATH"
  else
    for tc in "$HOME/.rustup/toolchains"/*/bin; do
      if [ -x "$tc/cargo" ]; then
        SEARCH_PATH="$tc:$SEARCH_PATH"
        break
      fi
    done
  fi
fi

# Build a clean PATH with mise excluded (shadowing directories like /usr/bin if needed).
CLEAN_PATH=""
idx=0
IFS=: read -ra _dirs <<< "$SEARCH_PATH"
for d in "${_dirs[@]}"; do
  [ -d "$d" ] || continue
  if [ -e "$d/mise" ]; then
    shadow="$WORK/no-mise-$idx"
    mkdir -p "$shadow"
    for f in "$d"/*; do
      [ -e "$f" ] || continue
      base="$(basename "$f")"
      [ "$base" = "mise" ] && continue
      ln -s "$f" "$shadow/$base"
    done
    CLEAN_PATH="${CLEAN_PATH:+$CLEAN_PATH:}$shadow"
    idx=$((idx + 1))
  else
    CLEAN_PATH="${CLEAN_PATH:+$CLEAN_PATH:}$d"
  fi
done

if PATH="$CLEAN_PATH" command -v mise >/dev/null 2>&1; then
  fail "mise is still on CLEAN_PATH: $(PATH="$CLEAN_PATH" command -v mise)"
fi
PATH="$CLEAN_PATH" command -v cargo >/dev/null 2>&1 || fail "cargo not found on CLEAN_PATH"
PATH="$CLEAN_PATH" command -v git >/dev/null 2>&1 || fail "git not found on CLEAN_PATH"

HOME_DIR="$WORK/home"
PLUG_DIR="$WORK/plugins/rex-composer"
CFG_DIR="$WORK/config/rex"
PREFIX_DIR="$WORK/prefix"
mkdir -p "$HOME_DIR" "$CFG_DIR"

REF_SHA="$(git -C "$ROOT" rev-parse HEAD)"
REAL_RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
REAL_CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}"

OUT="$(
  cat "$ROOT/install.sh" | env -i \
    HOME="$HOME_DIR" \
    PATH="$CLEAN_PATH" \
    TMPDIR="$SCRATCH_BASE" \
    RUSTUP_HOME="$REAL_RUSTUP_HOME" \
    CARGO_HOME="$REAL_CARGO_HOME" \
    REX_COMPOSER_DIR="$PLUG_DIR" \
    REX_CONFIG_DIR="$CFG_DIR" \
    PREFIX="$PREFIX_DIR" \
    REPO_URL="$ROOT" \
    REF="$REF_SHA" \
    bash 2>&1
)" || {
  echo "$OUT" >&2
  fail "piped install.sh failed"
}

grep -q 'mise not found on PATH; building the sidecar with cargo' <<<"$OUT" || {
  echo "$OUT" >&2
  fail "expected cargo fallback message not found"
}

[ -x "$PREFIX_DIR/bin/rex-composer" ] || fail "rex-composer binary not installed at $PREFIX_DIR/bin/rex-composer"

VER="$(PATH="$CLEAN_PATH" "$PREFIX_DIR/bin/rex-composer" --version)" || fail "rex-composer --version failed"
echo "Installed binary version: $VER"
echo "INSTALL_ONE_LINER_E2E_OK"
