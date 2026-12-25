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

# The braces make the shell read the whole script before running any of it, so a download cut off
# anywhere is a syntax error and not a silent exit 0 with main() defined and never called.
{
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

  # Every default below hangs off HOME; without it they would land in /.local and /.config.
  [ -n "${HOME:-}" ] || { echo "HOME is not set; set it (or run as a user with a home directory)" >&2; exit 1; }

  REPO_URL_GIVEN="${REPO_URL:-}"
  REPO_URL="${REPO_URL:-https://github.com/andrew-bierman/rex-composer}"
  PLUGIN_DIR="${REX_COMPOSER_DIR:-$HOME/.local/share/rex-plugins/rex-composer}"
  CONFIG_DIR="${REX_CONFIG_DIR:-${XDG_CONFIG_HOME:-$HOME/.config}/rex}"
  PREFIX="${PREFIX:-$HOME/.local}"
  # The build runs in PLUGIN_DIR and Rex reads the snippet from anywhere.
  case "$PLUGIN_DIR" in /*) ;; *) PLUGIN_DIR="$PWD/$PLUGIN_DIR" ;; esac
  case "$PREFIX" in /*) ;; *) PREFIX="$PWD/$PREFIX" ;; esac

  command -v git >/dev/null || { echo "git is required" >&2; exit 1; }

  mkdir -p "$(dirname "$PLUGIN_DIR")"
  # The revision an earlier run left, to go back to if this run's build fails.
  PREV=""
  if [ -d "$PLUGIN_DIR/.git" ]; then
    PREV="$(git -C "$PLUGIN_DIR" rev-parse -q --verify 'HEAD^{commit}' || true)"
    # An explicit REPO_URL wins over the remote an earlier run cloned from.
    if [ -n "$REPO_URL_GIVEN" ] && [ "$(git -C "$PLUGIN_DIR" remote get-url origin 2>/dev/null || true)" != "$REPO_URL" ]; then
      echo "==> pointing origin in $PLUGIN_DIR at $REPO_URL"
      git -C "$PLUGIN_DIR" remote set-url origin "$REPO_URL" 2>/dev/null || git -C "$PLUGIN_DIR" remote add origin "$REPO_URL"
    fi
    # --force: a tag moved upstream would otherwise be rejected ("would clobber existing tag"), and -q hides why.
    git -C "$PLUGIN_DIR" fetch -q --tags --force origin
  else
    git clone -q "$REPO_URL" "$PLUGIN_DIR"
  fi

  # Newest release tag first. A tag with a hyphen is a prerelease (the release workflow marks it so);
  # it is the default only when no other v* tag exists. REF=<tag> still installs one.
  TAGS="$(git -C "$PLUGIN_DIR" -c versionsort.suffix=- tag --list 'v*' --sort=-v:refname)"
  REF="${REF:-$(printf '%s\n' "$TAGS" | awk '!/-/ && !seen { print; seen = 1 }')}"
  [ -n "$REF" ] || REF="$(printf '%s\n' "$TAGS" | awk 'NR == 1')"
  [ -n "$REF" ] || REF="$(git -C "$PLUGIN_DIR" symbolic-ref --short -q refs/remotes/origin/HEAD | sed 's#^origin/##' || true)"
  [ -n "$REF" ] || { echo "cannot determine default branch" >&2; exit 1; }
  # A branch name resolves to the remote tip so re-runs pick up new commits.
  if git -C "$PLUGIN_DIR" rev-parse -q --verify "refs/remotes/origin/$REF" >/dev/null; then
    git -C "$PLUGIN_DIR" -c advice.detachedHead=false checkout -q --detach "origin/$REF"
  else
    git -C "$PLUGIN_DIR" -c advice.detachedHead=false checkout -q "$REF"
  fi
  echo "==> installed rex-composer $REF ($(git -C "$PLUGIN_DIR" rev-parse --short HEAD)) in $PLUGIN_DIR"

  # A failed build must not leave the new Lua next to the old sidecar: the two ship as one revision.
  build_failed() {
    echo "error: the sidecar build failed (exit $1); $PREFIX/bin/rex-composer was not replaced" >&2
    if [ -n "$PREV" ] && [ "$PREV" != "$(git -C "$PLUGIN_DIR" rev-parse HEAD)" ]; then
      git -C "$PLUGIN_DIR" -c advice.detachedHead=false checkout -q --detach "$PREV" &&
        echo "error: put $PLUGIN_DIR back on $(git -C "$PLUGIN_DIR" rev-parse --short HEAD), the revision it had before this run" >&2
    fi
    exit "$1"
  }

  if [ "${NO_BUILD:-}" = 1 ]; then
    echo "==> NO_BUILD=1: skipped the build. To build later:"
    echo "    cd \"$PLUGIN_DIR\" && mise trust && mise install && mise run install"
  elif command -v mise >/dev/null; then
    echo "==> building the sidecar (mise install && mise run install, PREFIX=$PREFIX)"
    (cd "$PLUGIN_DIR" && mise trust -q && mise install && PREFIX="$PREFIX" mise run install) </dev/null || build_failed "$?"
  elif command -v cargo >/dev/null; then
    echo "==> mise not found on PATH; building the sidecar with cargo (PREFIX=$PREFIX)"
    (
      cd "$PLUGIN_DIR" &&
      cargo build --release --locked -j 3 --target-dir "${CARGO_TARGET_DIR:-target}" &&
      mkdir -p "$PREFIX/bin" &&
      install -m 755 "${CARGO_TARGET_DIR:-target}/release/rex-composer" "$PREFIX/bin/rex-composer"
    ) </dev/null || build_failed "$?"
  else
    echo "==> neither mise nor cargo found on PATH; install mise (https://mise.jdx.dev) or Rust/cargo, then build the sidecar:"
    echo "    cd \"$PLUGIN_DIR\" && mise trust && mise install && mise run install"
    echo "    # or: cd \"$PLUGIN_DIR\" && cargo build --release --locked -j 3 --target-dir \"\${CARGO_TARGET_DIR:-target}\" && mkdir -p \"$PREFIX/bin\" && install -m 755 \"\${CARGO_TARGET_DIR:-target}/release/rex-composer\" \"$PREFIX/bin/rex-composer\""
  fi

  if [ "$PREFIX" != "$HOME/.local" ]; then
    echo "==> note: PREFIX is not ~/.local, so the binary is $PREFIX/bin/rex-composer."
    echo "    The plugin looks in ~/.local/bin; set bin = \"$PREFIX/bin/rex-composer\" in setup{} below."
  fi
  # shellcheck disable=SC2088  # a label for the message, never a path
  if [ "$PREFIX" = "$HOME/.local" ]; then BIN_LABEL='~/.local/bin'; else BIN_LABEL="$PREFIX/bin"; fi
  case ":$PATH:" in
    *":$PREFIX/bin:"*) ;;
    *) echo "warning: $BIN_LABEL is not on PATH (the plugin finds its binary by full path, but 'rex-composer --version' needs it)" >&2 ;;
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
}
