#!/usr/bin/env bash
# Fail when the Rust version pinned in rust-toolchain.toml, mise.toml and CI drift apart.
set -euo pipefail
cd "$(dirname "$0")/.."
file=$(sed -n 's/^channel = "\(.*\)"/\1/p' rust-toolchain.toml)
mise=$(sed -n 's/^rust = \(.*\)/\1/p' mise.toml | grep -o '[0-9][0-9.]*' | head -1)
ci=$(sed -n 's/.*dtolnay\/rust-toolchain@\([0-9.]*\).*/\1/p' .github/workflows/ci.yml | sort -u)
echo "rust-toolchain.toml=$file mise.toml=$mise ci.yml=$ci"
[ -n "$file" ] && [ "$file" = "$mise" ] && [ "$file" = "$ci" ] || { echo "Rust toolchain pins disagree" >&2; exit 1; }
