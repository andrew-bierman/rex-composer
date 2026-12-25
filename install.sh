#!/usr/bin/env bash
# Install or update rex-composer: clone the plugin, build the sidecar, print the init.lua snippet.
# Idempotent. Never edits init.lua (the README promises that); it prints the snippet instead.
#   bash install.sh                  # latest v* tag, else the default branch
#   REF=v0.1.0 bash install.sh       # a specific tag/branch/commit
#   NO_BUILD=1 bash install.sh       # skip `mise install && mise run install`
# Env: REPO_URL (GitHub repo), REF, REX_COMPOSER_DIR (default ~/.local/share/rex-plugins/rex-composer),
#      PREFIX (binary goes to $PREFIX/bin, default ~/.local), NO_BUILD, REX_CONFIG_DIR (default
#      $XDG_CONFIG_HOME/rex, else ~/.config/rex).
set -euo pipefail

main() {

  case "${1:-}" in
    -h|--help)
    cat <<'USAGE'
Usage: bash install.sh [--help]
Install or update rex-composer: clone the plugin, build the sidecar, print the init.lua snippet.
Idempotent; never edits init.lua. Env: REPO_URL, REF (default latest v* tag, else default branch),
REX_COMPOSER_DIR (default ~/.local/share/rex-plugins/rex-composer), PREFIX (default ~/.local),
NO_BUILD=1 (skip mise build), REX_CONFIG_DIR (default ~/.config/rex).
USAGE
      exit 0 ;;
    "") ;;
    *) echo "unknown argument: $1 (try --help)" >&2; exit 2 ;;
  esac

  REPO_URL="${REPO_URL:-https://github.com/andrew-bierman/rex-composer}"
  PLUGIN_DIR="${REX_COMPOSER_DIR:-$HOME/.local/share/rex-plugins/rex-composer}"
  CONFIG_DIR="${REX_CONFIG_DIR:-${XDG_CONFIG_HOME:-$HOME/.config}/rex}"
  PREFIX="${PREFIX:-$HOME/.local}"
  # The build runs in PLUGIN_DIR and Rex reads the snippet from anywhere.
  case "$PLUGIN_DIR" in /*) ;; *) PLUGIN_DIR="$PWD/$PLUGIN_DIR" ;; esac
  case "$PREFIX" in /*) ;; *) PREFIX="$PWD/$PREFIX" ;; esac

  command -v git >/dev/null || { echo "git is required" >&2; exit 1; }

  mkdir -p "$(dirname "$PLUGIN_DIR")"
  if [ -d "$PLUGIN_DIR/.git" ]; then
    git -C "$PLUGIN_DIR" fetch -q --tags origin
  else
    git clone -q "$REPO_URL" "$PLUGIN_DIR"
  fi

  REF="${REF:-$(git -C "$PLUGIN_DIR" -c versionsort.suffix=- tag --list 'v*' --sort=-v:refname | head -n1)}"
  [ -n "$REF" ] || REF="$(git -C "$PLUGIN_DIR" symbolic-ref --short -q refs/remotes/origin/HEAD | sed 's#^origin/##' || true)"
  [ -n "$REF" ] || { echo "cannot determine default branch" >&2; exit 1; }
  # A branch name resolves to the remote tip so re-runs pick up new commits.
  if git -C "$PLUGIN_DIR" rev-parse -q --verify "refs/remotes/origin/$REF" >/dev/null; then
    git -C "$PLUGIN_DIR" -c advice.detachedHead=false checkout -q --detach "origin/$REF"
  else
    git -C "$PLUGIN_DIR" -c advice.detachedHead=false checkout -q "$REF"
  fi
  echo "==> installed rex-composer $REF ($(git -C "$PLUGIN_DIR" rev-parse --short HEAD)) in $PLUGIN_DIR"

  if [ "${NO_BUILD:-}" = 1 ]; then
    echo "==> NO_BUILD=1: skipped the build. To build later:"
    echo "    cd $PLUGIN_DIR && mise trust && mise install && mise run install"
  elif command -v mise >/dev/null; then
    echo "==> building the sidecar (mise install && mise run install, PREFIX=$PREFIX)"
    (cd "$PLUGIN_DIR" && mise trust -q && mise install && PREFIX="$PREFIX" mise run install) </dev/null
  elif command -v cargo >/dev/null; then
    echo "==> mise not found on PATH; building the sidecar with cargo (PREFIX=$PREFIX)"
    (
      cd "$PLUGIN_DIR" &&
      cargo build --release --locked -j 3 --target-dir "${CARGO_TARGET_DIR:-target}" &&
      mkdir -p "$PREFIX/bin" &&
      install -m 755 "${CARGO_TARGET_DIR:-target}/release/rex-composer" "$PREFIX/bin/rex-composer"
    ) </dev/null
  else
    echo "==> neither mise nor cargo found on PATH; install mise (https://mise.jdx.dev) or Rust/cargo, then build the sidecar:"
    echo "    cd $PLUGIN_DIR && mise trust && mise install && mise run install"
    echo "    # or: cd $PLUGIN_DIR && cargo build --release --locked -j 3 --target-dir \"\${CARGO_TARGET_DIR:-target}\" && mkdir -p \"$PREFIX/bin\" && install -m 755 \"\${CARGO_TARGET_DIR:-target}/release/rex-composer\" \"$PREFIX/bin/rex-composer\""
  fi

  if [ "$PREFIX" != "$HOME/.local" ]; then
    echo "==> note: PREFIX is not ~/.local, so the binary is $PREFIX/bin/rex-composer."
    echo "    The plugin looks in ~/.local/bin; set bin = \"$PREFIX/bin/rex-composer\" in setup{} below."
  fi
  case ":$PATH:" in
    *":$HOME/.local/bin:"*) ;;
    *) echo "warning: ~/.local/bin is not on PATH (the plugin finds its binary by full path, but 'rex-composer --version' needs it)" >&2 ;;
  esac

  case "$PLUGIN_DIR" in
    "$HOME"/*) LUA_PATH_EXPR="os.getenv(\"HOME\") .. \"${PLUGIN_DIR#"$HOME"}/lua/rex_composer.lua\"" ;;
    *) LUA_PATH_EXPR="\"$PLUGIN_DIR/lua/rex_composer.lua\"" ;;
  esac
  echo "==> add this to $CONFIG_DIR/init.lua (the installer does not edit it):"
  printf '\n    dofile(%s)\n      .setup{ key = "ctrl+alt+e" }   -- key is optional\n\n' "$LUA_PATH_EXPR"

  # Checking the config here would check it before the snippet is added. Print the order instead.
  echo "Next: rex config reload && rex config check"
}

main "$@"
