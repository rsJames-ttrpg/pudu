# Release Workflow Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A pushed `vX.Y.Z` tag publishes an immutable GitHub Release with prebuilt pudu binaries, and every push to `main` refreshes one rolling pre-release.

**Architecture:** One workflow, `.github/workflows/release.yml`: a `plan` job decides what kind of run this is and guards version tags; a `build` matrix compiles, checks and packages one archive per target; publishing differs by kind (all-or-nothing for a tag, per-target upload for `main`). The binary learns its build version from a compile-time environment variable.

**Tech Stack:** GitHub Actions, the `gh` CLI preinstalled on runners, Rust (edition 2024, MSRV 1.88), clap derive.

**Spec:** `docs/superpowers/specs/2026-12-26-pudu-release-workflow-design.md`

## Global Constraints

- Targets, exactly: `x86_64-unknown-linux-musl` on `ubuntu-latest`, `aarch64-unknown-linux-musl` on `ubuntu-24.04-arm`, `aarch64-apple-darwin` on `macos-latest`. No Intel macOS, no Windows.
- No crates.io publishing, signing, SBOM, install script or changelog tooling.
- Asset names: `pudu-<target>.tar.gz` (holding `pudu` and `LICENSE` at the archive's top level) and `SHA256SUMS` (`sha256sum` format, one line per archive). No version in any asset name.
- The rolling pre-release is titled `main` on the tag `main-latest`.
- A version tag publishes nothing unless all three targets built.
- Third-party actions limited to those `ci.yml` already uses (`actions/checkout@v4`, `dtolnay/rust-toolchain@stable`, `Swatinem/rust-cache@v2`) plus `actions/upload-artifact@v4` / `actions/download-artifact@v4`. Releases are made with `gh`.
- Workflow permissions default to `contents: read`; only jobs that publish get `contents: write`.
- Untrusted values (`github.ref_name`, `github.head_ref`, anything from the event) reach shell only through `env:`, never by `${{ }}` interpolation inside `run:`.
- Public repo: no private project names, no local paths.
- Before every commit: `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings` pass. Commit with `git commit -F <file>`; messages end with:
  ```
  Co-Authored-By: Claude Fable 5.2 <noreply@anthropic.com>
  Claude-Session: https://claude.ai/code/session_01HFnN128RxFhZr5diHViR7F
  ```

## Review Focus

1. A tag that does not match `Cargo.toml` (`v0.2.0` on a `0.1.0` crate, or `v0.1.0-rc1`) fails in `plan` before any build. (Task 2, guard script test)
2. A tag on a commit that is not on `main` fails in `plan`. (Task 2, guard script test)
3. A rolling run in which macOS never gets a runner still leaves the two Linux archives and a matching `SHA256SUMS` on the release, and no stale macOS archive from an earlier commit. (Task 2, by construction: assets are cleared before builds; reviewer checks)
4. A pull request from a fork cannot publish: publishing jobs run only on `push`. (Task 2, reviewer checks)
5. `pudu --version` in an ordinary `cargo build` is unchanged. (Task 1 test)

---

### Task 1: The binary reports its build version

**Files:**
- Modify: `src/cli/mod.rs` (the clap `version` attribute), `Cargo.toml` (`[profile.release]`)
- Test: `tests/help.rs`

**Interfaces:**
- Produces: `pudu --version` prints `pudu <V>`, where `<V>` is the compile-time environment variable `PUDU_BUILD_VERSION` if it was set when the crate was compiled, else `CARGO_PKG_VERSION`. `[profile.release]` gains `strip = true`.

- [ ] **Step 1: Write the failing test** in `tests/help.rs`:

```rust
#[test]
fn version_is_the_cargo_version_unless_the_build_overrides_it() {
    let out = common::pudu(std::path::Path::new(".")).arg("--version").output().unwrap();
    let expected = match option_env!("PUDU_BUILD_VERSION") {
        Some(v) => format!("pudu {v}\n"),
        None => format!("pudu {}\n", env!("CARGO_PKG_VERSION")),
    };
    assert_eq!(String::from_utf8(out.stdout).unwrap(), expected);
}
```

(Adapt the invocation to how `tests/help.rs` already runs the binary.)

- [ ] **Step 2: Run** `cargo test --test help version_is` — it passes already for the unset case; then run `PUDU_BUILD_VERSION=9.9.9+main.abc1234 cargo test --test help version_is` — it FAILS (binary prints the cargo version).
- [ ] **Step 3: Implement** a `const` in `src/cli/mod.rs` chosen with `option_env!("PUDU_BUILD_VERSION")` falling back to `env!("CARGO_PKG_VERSION")`, and pass it to clap's `version`. Add `[profile.release] strip = true`.
- [ ] **Step 4: Run** both commands from Step 2 — both pass. Run the full `cargo test` with the variable unset — passes, help snapshots unchanged.
- [ ] **Step 5: Commit** `feat(cli): report a build version set at compile time`.

---

### Task 2: The release workflow, and the docs that point at it

**Files:**
- Create: `.github/workflows/release.yml`, `.github/scripts/release-plan.sh`, `tests/release_plan_script.rs`
- Modify: `README.md` (Quickstart/install), `docs/superpowers/specs/2026-08-30-pudu-roadmap.md`

**Interfaces:**
- Consumes: `PUDU_BUILD_VERSION` (Task 1).
- Produces:
  - `.github/scripts/release-plan.sh` — pure decision logic, testable without GitHub. Inputs by environment: `EVENT_NAME` (`push` | `pull_request`), `REF_TYPE` (`branch` | `tag`), `REF_NAME`, `SHA`, `CARGO_VERSION`, `ON_MAIN` (`true` | `false`: whether `SHA` is an ancestor of `origin/main`). Prints `key=value` lines for `$GITHUB_OUTPUT`: `kind` (`tag` | `main` | `pr`), `expected_version` (what `pudu --version` must print after `pudu `), `build_version` (value for `PUDU_BUILD_VERSION`, empty for a tag), `release_tag` (`vX.Y.Z`, `main-latest`, or empty). Exits non-zero with a one-line reason on stderr when a tag is not exactly `v$CARGO_VERSION`, or `ON_MAIN` is not `true` for a tag.
    - tag `v0.1.0`, cargo `0.1.0`, on main → `kind=tag`, `expected_version=0.1.0`, `build_version=`, `release_tag=v0.1.0`
    - push to `main`, sha `0123456789abcdef…` → `kind=main`, `build_version=0.1.0+main.0123456`, `expected_version` the same, `release_tag=main-latest`
    - pull request → `kind=pr`, `build_version=0.1.0+pr.0123456`, `expected_version` the same, `release_tag=`
  - `release.yml`:
    - `on`: `push` to `main`; `push` of tags `v*`; `pull_request` with `paths` `.github/workflows/release.yml`, `.github/scripts/**`, `Cargo.toml`, `Cargo.lock`.
    - `concurrency`: one group per ref; `cancel-in-progress` only for the `main` branch.
    - job `plan`: checkout with full history, read `CARGO_VERSION` from `Cargo.toml`, compute `ON_MAIN` with `git merge-base --is-ancestor`, run the script, expose its outputs.
    - job `rolling-prepare` (`kind == main`, `contents: write`): make sure the pre-release exists (title `main`, `--prerelease`, notes naming the commit), delete every asset it holds, and move the tag `main-latest` to this commit. After this job the release holds no assets.
    - job `build` (needs `plan`, and `rolling-prepare` when it ran): matrix of the three targets; for `kind == pr` only the two Linux targets; `fail-fast: false`. Steps: install the target (and `musl-tools` on Linux), `cargo build --release --locked --target <t>` with `PUDU_BUILD_VERSION` from `plan`, check `pudu --version` prints `pudu <expected_version>`, on Linux check the binary is statically linked, package `pudu-<target>.tar.gz`, upload it as a workflow artifact; when `kind == main`, also `gh release upload main-latest --clobber` right away.
    - job `rolling-checksums` (`kind == main`, runs even if a build failed, `contents: write`): download the release's current `pudu-*.tar.gz` assets, write `SHA256SUMS` over them, upload with `--clobber`. If there are no archives, fail.
    - job `publish-tag` (`kind == tag`, needs every `build` to succeed, `contents: write`): download the three artifacts, write `SHA256SUMS`, `gh release create "$TAG" --verify-tag --generate-notes` with the four files.

- [ ] **Step 1: Write the failing script tests** in `tests/release_plan_script.rs` (run the script with `bash`, in the style of `tests/build_tree_script.rs`): `a_matching_tag_on_main_plans_a_tagged_release`, `a_push_to_main_plans_a_rolling_build`, `a_pull_request_plans_a_build_that_publishes_nothing` — asserting the exact output lines above — and `a_tag_that_does_not_match_the_cargo_version_is_refused` (`v0.2.0`, and `v0.1.0-rc1`, against `0.1.0`), `a_tag_off_main_is_refused`, `a_tag_without_the_v_prefix_is_refused` — asserting a non-zero exit and that nothing was printed to stdout.
- [ ] **Step 2: Run** `cargo test --test release_plan_script` — fails (no script).
- [ ] **Step 3: Write `.github/scripts/release-plan.sh`** (`set -euo pipefail`). Run the tests — pass.
- [ ] **Step 4: Write `release.yml`** to the interface above and the Global Constraints.
- [ ] **Step 5: Check it locally as far as possible.** Run `actionlint` on the workflow if it is installed (or via a downloaded release binary in a scratch directory); report what ran. Build the host's musl target with the exact commands the workflow uses (`PUDU_BUILD_VERSION=0.1.0+pr.test`), then run the workflow's version check, static-link check and packaging commands on the result and list the archive's contents. If the musl toolchain is not installed locally and cannot be installed without root, say so and rely on the pull request's run.
- [ ] **Step 6: Docs.** README Quickstart: replace `cargo install pudu` with an install section — download from the releases page, with one copy-pasteable example for a pinned tag and one for `main-latest` (`https://github.com/rsJames-ttrpg/pudu/releases/download/<tag>/pudu-<target>.tar.gz`), how to verify against `SHA256SUMS`, the three targets, and `cargo install --git https://github.com/rsJames-ttrpg/pudu` as the source route. Roadmap: note in the last stage that the release workflow and binaries landed early, and that crates.io publishing and the launch items remain there.
- [ ] **Step 7: Run** `cargo test`, fmt, clippy — pass.
- [ ] **Step 8: Commit** `ci: build release binaries and publish them to GitHub Releases`.
