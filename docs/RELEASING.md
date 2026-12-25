# Releasing Rex Composer

The current distribution path is a source install of the Lua plugin and Rust sidecar from the same Git revision. Cargo publication is disabled. The December 7, 2026 GitHub inventory returned zero releases, remote tags, and Actions workflows; since then each release is a `v<version>` tag with a GitHub release and no attached assets. There is no established binary artifact or Apple signing, notarization, or TestFlight step in this release path. The prior macOS source-install and smoke work is relevant to compatibility. [GitHub releases](https://github.com/andrew-bierman/rex-composer/releases) · [GitHub Actions](https://github.com/andrew-bierman/rex-composer/actions) · [macOS source install](https://github.com/andrew-bierman/rex-composer/pull/2)

## Verify the candidate

From the candidate checkout, use Python 3.9+, the Rust toolchain pinned by mise, and a Rex executable on PATH whose `server run --help` lists `--no-fs`. Record the exact outputs for each supported OS, architecture, and Rex version tested.

```sh
git rev-parse HEAD
uname -sm
python3 --version
rex version
mise exec -- rustc --version
mise run check
mise run build

scratch="$HOME/.cache/rex-composer/tmp"
mkdir -p "$scratch"
TMPDIR="$scratch" scripts/smoke.sh
env -u TMPDIR scripts/smoke.sh
```

When changing fixture paths, also try an existing SSD directory with a colon in its resolved path and one whose absolute socket pathname exceeds the platform limit. Expect an error asking for a short, existing SSD-backed `TMPDIR` whose resolved path contains no colon, or an error naming the socket byte limit and asking for a shorter `TMPDIR`. Confirm both errors occur before any Rex invocation.

## Verify the installed source distribution

Use a disposable SSD-backed install prefix. Run the installed executable and pass it to the private smoke fixture.

```sh
scratch="$HOME/.cache/rex-composer/tmp"
mkdir -p "$scratch"
prefix=$(mktemp -d "$scratch/install.XXXXXX")
PREFIX="$prefix" mise run install
"$prefix/bin/rex-composer" --version
TMPDIR="$scratch" REX_COMPOSER_BIN="$prefix/bin/rex-composer" scripts/smoke.sh
```

Check the reported Rex and API versions, smoke totals, and the empty session list and stopped socket at the end. Keep the revision with the results. The binary version alone cannot identify the Git revision. [User installation](../README.md#install)

## Decide go-live

Andrew Bierman owns the decision. Use the published candidate's latest-head results, required merges, and source-install proof. Resolve the hosted verification, attached-client, and agent-delivery gates against the intended launch support before naming a supported release revision. Verify the merged contents on `origin/main`, including the merge SHA after a squash, and rerun affected proof if the candidate changed. The person installing the checked revision applies the README's Lua setup to their own Rex configuration. [Roadmap and gate owners](ROADMAP.md)

## Publish

Bump the version in `Cargo.toml` and `Cargo.lock` in a PR and complete the checks on this page before merging it. Merging publishes: the [release workflow](../.github/workflows/release.yml) reruns CI on the merged commit, then creates the `v<version>` tag and a GitHub release with generated notes. A version containing a hyphen becomes a prerelease, and `install.sh` skips such a tag unless `REF` names it or no other `v*` tag exists. Pushes that leave the version alone release nothing. If a run fails, rerun it or merge a fix; the next push to `main` retries while the tag is missing. Pushing a matching `v*` tag by hand also publishes, after the same CI. Either way the macOS pixel binary is built afterwards and kept as the `rex-composer-pixel-darwin-arm64` run artifact, not as a release asset: the release workflow calls the pixel workflow for a tag it created, because a tag made with `GITHUB_TOKEN` starts no workflow of its own.
