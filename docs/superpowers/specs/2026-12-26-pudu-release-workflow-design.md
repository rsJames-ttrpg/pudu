# Pudu — prebuilt binaries and GitHub Releases

**Status:** draft v1 (2026-12-26)
**Companion to:** [`2026-08-30-pudu-roadmap.md`](./2026-08-30-pudu-roadmap.md) (pulls the release workflow forward from the last stage)

## Intent

pudu can be downloaded as a prebuilt binary from GitHub Releases, pinned by a
version tag, with the newest build of `main` always available as well. Today
the repo has no tags, no releases and no release workflow, and nothing builds
a release binary.

## Goals, non-goals

**Goals**

1. Pushing a tag `vX.Y.Z` publishes an immutable GitHub Release with binaries.
2. Every push to `main` refreshes one rolling pre-release holding the newest
   build.
3. Each release carries checksums, so a script or a Buck `http_archive` can
   pin by hash.

**Non-goals**

- crates.io publishing.
- Intel macOS, Windows.
- Signing, SBOMs, a Homebrew tap, an install script.
- Automated version bumps or changelogs. Release notes are GitHub's generated
  notes.

## Approaches

1. **Version tags plus a rolling `main` build (chosen by the user).** One
   workflow, two kinds of release.
2. Version tags only. Simplest, but an unreleased fix needs a tag or a source
   build.
3. Every merge to `main` is its own immutable release. Every commit pinnable,
   but the releases page fills up and versions mean nothing without a
   version-management tool.

## Design

One workflow, `.github/workflows/release.yml`.

**What is built**

| Target | Runner | Notes |
|---|---|---|
| `x86_64-unknown-linux-musl` | `ubuntu-latest` | static |
| `aarch64-unknown-linux-musl` | `ubuntu-24.04-arm` | static, built natively |
| `aarch64-apple-darwin` | `macos-latest` | |

- `cargo build --release --locked` for each target.
- Each job checks its binary before uploading: `pudu --version` runs and
  prints the expected version, and the Linux binaries are statically linked.
- Asset per target: `pudu-<target>.tar.gz`, holding `pudu` and `LICENSE`. The
  name carries no version, so a download URL differs between releases only in
  the tag.
- `SHA256SUMS`: one line per archive, in `sha256sum` format.

**Version tags**

- Trigger: a pushed tag matching `v*`.
- Guard: the tag must equal `v` + the `version` in `Cargo.toml`, and the
  tagged commit must be on `main`; otherwise the run fails before building.
- All three targets must build before anything is published. The release is
  created once, with all assets and GitHub's generated notes.

**Rolling build**

- Trigger: a push to `main`.
- One pre-release titled `main`, on a tag named `main-latest` (not `main`,
  which would be ambiguous with the branch). Each run moves the tag to the new
  commit and replaces the assets. Its notes name the commit.
- Each target uploads as soon as it is built, so a macOS runner that never
  arrives does not hold back the Linux binaries. `SHA256SUMS` is rewritten
  from whatever assets the release then holds.
- Runs are serialized, newest wins.
- A rolling build reports itself as `<version>+main.<short sha>` from
  `pudu --version`; a tagged build reports the plain version. (Set at compile
  time from an environment variable the workflow passes; a plain
  `cargo build` is unchanged.)

**Pull requests**

- A pull request that touches `release.yml`, `Cargo.toml` or `Cargo.lock`
  runs the build and checks for the two Linux targets and publishes nothing.

**macOS runners**

- GitHub cancels a job no runner picks up after about 15 minutes, and that is
  not something a workflow can lengthen (I said earlier it could be; I don't
  believe so). The mitigations are the per-target upload for rolling builds
  above, and re-running the failed job for a version tag.

**Docs**

- README: the install section points at the releases page, with a download
  example for a pinned tag and for `main-latest`, and `cargo install --git`
  as the source route. The `cargo install pudu` line goes, since the crate is
  not being published.
- Roadmap: note that the release workflow moved forward; the last stage keeps
  crates.io and the launch items.

## What this cannot test before merge

The publishing half (creating and updating releases) first runs for real on
the push to `main` that merges it, and the tag path when the first tag is
pushed. The build half runs on the pull request.

## Left to the builder

- Whether to use `gh release` commands or a release action.
- How the workflow passes the build version (an env var read with
  `option_env!` is the suggestion).
- Exact job layout, as long as the guard runs before any build.

## After merge

Cutting `v0.1.0` is the user's call: `git tag v0.1.0 && git push origin v0.1.0`
on `main`.
