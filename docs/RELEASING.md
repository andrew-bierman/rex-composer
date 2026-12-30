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

Nobody edits a version number. When a merge to `main` contains a fix or a feature, and the CI and Pixel UI workflows pass on that commit, [version.yml](../.github/workflows/version.yml) tags the next version. On that push the Pixel UI checks run on Linux only; the macOS build and tests run on pull requests that touch the pixel packages, and again on the tag. After tagging, `version.yml` starts the [release workflow](../.github/workflows/release.yml), which reruns CI on the tag and creates a GitHub release with generated notes, and the Pixel UI workflow, which keeps the macOS binary as the `rex-composer-pixel-darwin-arm64` run artifact, not as a release asset. `install.sh` picks up the new tag, so complete the checks on this page before merging.

- A feature or a breaking change raises the minor number, and any other change that ships raises the patch. Merges with only docs, tests or CI commits release nothing. The commit subjects decide: see the [table](https://github.com/andrew-bierman/.github#versionyml).
- The version in `Cargo.toml` and `Cargo.lock` reads `0.0.0` on branches, and the real number in the tag. A binary that reports `0.0.0` was built from a branch.
- To choose the next number yourself, raise `start` in [version.json](../.github/version.json) in a PR.
- If a workflow fails on `main`, rerun it and then rerun the Version job, or merge a fix: the next tag covers both merges.
