# S9a Tech-Debt Cleardown Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Fix 12 tech-debt rows and re-sort the rest of the ledger so no open row is parked on a stage.

**Architecture:** Six independent tasks, each a handful of small changes in one area of the code with its own tests. The last task edits only documents.

**Tech Stack:** Rust 1.88 (edition 2024), miette/thiserror errors, Starlark rules generated from `src/buck/bzl.rs`, buck2 + prelude pinned at `2026-08-22` in CI.

**Spec:** `docs/superpowers/specs/2027-01-01-pudu-s9a-tech-debt-design.md`

## Global Constraints

- This repository is public: no private project name and no path outside the repository in any committed file (no `/home/...`, no temp paths).
- Generated files (`third-party/js/BUCK`, `pudu.bzl`, `config/BUCK`, snapshots written by `cargo insta`) are never hand-edited: change the generator and regenerate.
- Product code never runs pnpm. Capture scripts and tests may.
- No check may start refusing a `pudu.toml`, fixup or label that works today, except exactly as a task states.
- Do not edit `docs/superpowers/TECH_DEBT.md` in Tasks 1–5; Task 6 owns it.
- Every commit passes `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings` (a pre-commit hook runs both). Commit with `git commit -F <file>`.
- Exit codes: 0 ok, 1 internal, 2 usage, 3 input invalid, 5 stale. A new error keeps the code of the error it replaces.
- Each task ends with the whole suite green: `cargo test`.

## Review Focus

- A `[registry]` with a valid `default` and valid scopes still loads with no error (Task 1 test).
- A label in use today (`//a:b`, `cell//a/b:c`, `//:root`, `//a:b.c-d_e`) still passes `is_buck_label` (Task 1 test).
- A package with an install script that is placed in only one platform's tree is still gated (Task 2 test).
- `buck2 run` from the project root still works and the app's `process.cwd()` is still the caller's directory (Task 4 CI step).
- A registry archive just under the size limit whose `fixups/` part is small still unpacks (Task 3 test).

---

### Task 1: Config messages and the Buck label check (TD-S0-01, TD-S0-04, TD-S7b-04)

**Files:**
- Modify: `src/error.rs` (`ConfigError::NoPlatforms`, `ConfigError::BadRegistryScope`)
- Modify: `src/config.rs` (`is_buck_label`, around line 709; tests in the same file)
- Test: unit tests in `src/config.rs` and `src/error.rs`; update any snapshot or `tests/config_check.rs` assertion that quotes the old text

- [ ] **Step 1: Write failing tests**
  - `no_platforms_names_the_file_and_table`: the error's `to_string()` is exactly `` `pudu.toml` has no `[platforms.<name>]` table ``.
  - `a_mistyped_registry_key_says_what_a_key_may_be`: for scope `defualt`, `to_string()` is `` `[registry]` key `defualt` is neither `default` nor a scope starting with `@` `` and the diagnostic help is `` a `[registry]` key is `default` or an npm scope such as `@myorg` ``.
  - `a_registry_with_default_and_scopes_loads`: `default` plus `"@myorg"` gives no error.
  - `buck_labels_in_use_today_pass`: `//a:b`, `cell//a/b:c`, `//:root`, `//a:b.c-d_e`, `@cell//a:b` are accepted.
  - `malformed_buck_labels_are_refused`: `//a b:c`, `//a:b c`, `//a:b:c`, `//a/../b:c`, `//a/./b:c`, `//a//b:c`, `//a/:c`, `//a:` and `a:b` are refused.
- [ ] **Step 2:** Run `cargo test --lib config` and see them fail.
- [ ] **Step 3:** Change the two `#[error]`/`#[diagnostic(help)]` texts. Rewrite `is_buck_label(s: &str) -> bool`: split once at `//` (cell before it, may be empty); the remainder must hold exactly one `:`; the target after it is non-empty; no character anywhere is whitespace; the path before the `:` is empty or is `/`-separated segments none of which is empty, `.` or `..`.
- [ ] **Step 4:** `cargo test`; update snapshots that quote the old messages with `cargo insta accept` after reading each diff.
- [ ] **Step 5:** Commit: `fix: clearer config errors and a stricter Buck label check`.

### Task 2: Fixup reporting (TD-S7a-04, TD-S7b-05, TD-S8a-09)

**Files:**
- Modify: `src/scripts.rs` (`gate`), `src/cli/buckify.rs` (its call site and the conflict collection near line 213), `src/error.rs` (`FixupError::RuntimeEnvConflict`), `src/cli/fixups.rs` (`show`)
- Test: `tests/script_gate.rs`, `tests/fixups.rs`, `tests/community.rs`, unit tests beside the code

**Interfaces:**
- `scripts::gate` gains the set of placed package keys: `pub fn gate(entries: &BTreeMap<String, Entry>, placed: &BTreeSet<String>, allow: &BTreeSet<String>) -> Result<GateReport, ScriptGateError>`. A key not in `placed` is skipped before anything else. `placed` is every package key that any tree on any configured platform holds after `omit_deps` and `replace_with`; if the gate runs before trees are built today, move the call after them (still before any file is written).
- `FixupError::RuntimeEnvConflict` gains `more: usize`; `tree` and `platform` are those of the first occurrence in iteration order.

- [ ] **Step 1: Failing tests**
  - `an_unplaced_script_package_is_not_gated` (unit, `scripts.rs`): an entry with `has_install_script` absent from `placed` yields `Ok`, and an allow entry naming only it is in `unused_allow`.
  - `a_script_package_placed_on_one_platform_is_gated` (unit): present in `placed` → refused as before.
  - In `tests/fixups.rs` or `tests/script_gate.rs`: a fixture where `omit_deps` removes the only path to a package with an install script; `pudu buckify` exits 0 with no `[scripts] allow` entry.
  - `one_conflict_in_several_trees_is_reported_once`: two packages with different `runtime_env` values for one name, in an importer that has a full and a production tree on two platforms; stderr contains the `pudu::fixup::runtime_env_conflict` message exactly once and it ends `(and in 3 more trees)`. With a single tree the suffix is absent.
  - `fixups_show_warns_when_the_snapshot_is_stale` (`tests/community.rs`): after editing a snapshotted file, `pudu fixups show <pkg>` exits 0, stdout is as for a fresh snapshot of those bytes, and stderr has one line starting `warning: the community snapshot is stale:` that ends with `` run `pudu vendor` ``. A fresh snapshot gives no warning; `registry = "none"` gives none.
- [ ] **Step 2:** Run them, see them fail.
- [ ] **Step 3:** Implement. Conflicts are deduplicated on `(name, first_package, first_value, second_package, second_value)`. Error text: the existing sentence, then `` (and in {more} more trees) `` when `more > 0` (`tree` for 1). The `show` warning uses `snapshot::staleness` and whatever `show` already loads; it must not require the registry pin (`fixups show` checks neither pin nor network).
- [ ] **Step 4:** `cargo test`.
- [ ] **Step 5:** Commit: `fix: gate only placed packages, report an env conflict once, warn on a stale snapshot in fixups show`.

### Task 3: Registry archive cap and symlinked pudu.toml (TD-S8b-05, TD-S8b-06)

**Files:**
- Modify: `src/fixup/registry.rs` (`unpack_fixups` and its limits), `src/cli/fixups_update.rs` (the pin write)
- Test: unit tests in `src/fixup/registry.rs`; `tests/registry_github.rs`

- [ ] **Step 1: Failing tests**
  - `bytes_outside_fixups_count_against_the_limit`: an archive whose only large entry is outside `fixups/` and whose decompressed size exceeds the limit is `RegistryError::BadArchive`. Make the limit a parameter of an inner function so the test uses a small one (for example 1 KiB) rather than writing 256 MiB.
  - `an_archive_under_the_limit_with_other_files_unpacks`: entries outside `fixups/` below the limit are still ignored and `fixups/` is written.
  - `a_symlinked_pudu_toml_stays_a_link` (`tests/registry_github.rs`, unix): `pudu.toml` is a symlink to `real/pudu.toml`; after `pudu fixups update`, `pudu.toml` is still a symlink and the file it points at holds the new `registry_rev`.
- [ ] **Step 2:** Run, see them fail.
- [ ] **Step 3:** Count every decompressed byte (skipped entries included) against `MAX_UNPACKED` by limiting the reader under the tar reader, and map the overrun to `BadArchive` with the existing "too large" wording. For the pin: resolve `pudu.toml` with `std::fs::canonicalize` before choosing the temp file's directory and the rename target; error paths shown to the user stay the path the user gave.
- [ ] **Step 4:** `cargo test`.
- [ ] **Step 5:** Commit: `fix: cap all decompressed registry bytes, keep a symlinked pudu.toml a link`.

### Task 4: `buck2 run` from a subdirectory (TD-S7b-01)

**Files:**
- Modify: `src/buck/bzl.rs` (`_node_launcher`, its callers, and the unit tests that quote it)
- Modify: `.github/workflows/ci.yml` (the three buck2 jobs), `README.md` ("Running your code")
- Regenerate: every committed `pudu.bzl` in `tests/fixtures/buck/*` and insta snapshots, by running pudu, never by hand

**What it must do:** the launcher `run.sh` resolves the app directory, the Node binary when the toolchain gives an artifact, and every `$(location ...)` value in `runtime_env` against the project root however it was started, and does not change the working directory. A toolchain whose `node` is a bare command name (found on `PATH`) or an absolute path must keep working unchanged. `node_run` is untouched.

**Approach:** the launcher already lives at a known depth under `buck-out`. Have the script compute the project root from its own location (`$0`), using a path from the script's directory to the root that Buck computes (`cmd_args(..., relative_to = ...)` against the declared `run.sh` output), and prefix relative paths with it. Verify under the pinned buck2, not a newer local one: download `buck2` `2026-08-22` and the matching prelude into a scratch directory outside the repository, exactly as the `buck2-build` job in `.github/workflows/ci.yml` does.

- [ ] **Step 1:** Reproduce: in a scratch copy of `tests/fixtures/buck/07-local-fixup` with the pinned buck2 and prelude, `buck2 run` an app target from the root (works) and from a subdirectory (fails with `Cannot find module`). Record both commands in the report.
- [ ] **Step 2:** Update the unit tests in `src/buck/bzl.rs` that quote the launcher to the new text; add `the_launcher_finds_the_project_root_from_its_own_path` asserting the generated Starlark derives the root from `$0` and contains no bare project-relative `exec` path.
- [ ] **Step 3:** Change the generator; `cargo test`; regenerate fixtures and snapshots.
- [ ] **Step 4:** In the scratch copy: from the root and from a subdirectory, the app runs, prints the same output, and `process.cwd()` is the directory `buck2 run` was started in. Do the same for a target whose tree has a `runtime_env` value with `$(location ...)` (07-local-fixup has one) and for `buck2 test` of a `node_test` if a fixture has one.
- [ ] **Step 5:** Add a CI step to `buck2-build` (and the arm64 and macOS jobs where they run an app) that runs one app from a subdirectory of the fixture and compares its output with the run from the root. Remove the "works only from the root" caveat from the README if there is one, or add one sentence saying it works from any directory.
- [ ] **Step 6:** Commit: `fix: node_binary runs from any directory in the project`.

If the pinned buck2 offers no way to do this without changing the working directory, stop and report BLOCKED with what was tried.

### Task 5: Tests that can drift or were never checked (TD-S5.6a-15, TD-S5.6a-11, TD-S5.6f-01)

**Files:**
- Modify: `src/cli/buckify.rs`, a new or existing module under `src/buck/`, `tests/workspace_oracle.rs`
- Modify: `tests/fixtures/buck/05-workspace/oracle/capture.sh`
- Create: a capture of bin locations beside an existing oracle capture, and a test that reads it

**Interfaces:**
- Produces: one `pub` library function under `pudu::buck` that builds the trees for one importer and platform the way `cli::buckify::run` does today (fold when the importer has `link:` roots, add the synthetic nodes to the platform's set, call `store::build`/`build_without`). `cli::buckify::run` and `tests/workspace_oracle.rs` both call it; the copy of that logic in the test is deleted. Behaviour of `pudu buckify` is byte-for-byte unchanged (the existing snapshot and fixture tests prove it).

- [ ] **Step 1:** Extract the function; switch `buckify` to it; `cargo test` with no snapshot change.
- [ ] **Step 2:** Switch `tests/workspace_oracle.rs` to it and delete the duplicated composition; `cargo test`.
- [ ] **Step 3:** In `05-workspace/oracle/capture.sh`, after both lockfiles exist, compare the sets of registry package keys (the `packages:` keys) of the link-form and injected lockfiles and exit non-zero naming the differences when they differ. Run the script with pnpm 10.21.0 (on `PATH` locally) and confirm the committed capture files come out unchanged.
- [ ] **Step 4:** Extend one capture script (prefer `tests/fixtures/lock/hoist-collide/oracle/capture.sh`, which already records bins) to record, for every package directory in `.pnpm/`, the names in `.pnpm/<dir>/node_modules/.bin/` and in `.pnpm/<dir>/node_modules/<name>/node_modules/.bin/`, one sorted line each, into a new committed text file. Run it with pnpm 10.21.0.
- [ ] **Step 5:** Add a test (beside `tests/hoist_collide_oracle.rs`) that builds pudu's tree for the same lockfile and asserts its per-package bin links equal the capture, location and names both.
- [ ] **Step 6:** If the test passes, done. If pudu differs from pnpm: fix it when the change is confined to where bin links are placed in `src/buck/store.rs`; otherwise mark the test `#[ignore]` with a one-line reason, and report DONE_WITH_CONCERNS with the exact difference.
- [ ] **Step 7:** Commit: `test: share tree composition with the oracle, check bin locations against pnpm`.

### Task 6: The ledger, roadmap and README

**Files:**
- Modify: `docs/superpowers/TECH_DEBT.md`, `docs/superpowers/specs/2026-08-30-pudu-roadmap.md`, `README.md`

- [ ] **Step 1:** Strike as `~~closed~~` the rows Tasks 1–5 fixed, each with one sentence saying what changed, in the ledger's existing style. For TD-S7b-04 say a leading `@` is still passed through. For TD-S8a-09 say `pudu debug` is unchanged. For TD-S5.6f-01 write what Task 5 actually found (read its report file, given in the dispatch).
- [ ] **Step 2:** Set `target` to `accepted` for the 26 rows the spec lists, adding a clause to each saying why no work is intended.
- [ ] **Step 3:** Retarget the kept rows to the trigger phrases in the spec's table, exactly as written there. Merge TD-S5.5-10 into TD-S4-02 (close TD-S5.5-10 pointing at TD-S4-02). Correct TD-S5.6a-14's wording as the spec says.
- [ ] **Step 4:** Add a dated paragraph to the ledger's preamble recording this audit: 64 open rows became 12 fixed, 26 accepted, 25 open by trigger. Check the counts against the file with `grep` and state them in the report.
- [ ] **Step 5:** In the roadmap, add an "S9a — tech-debt cleardown" entry marked done with links to the spec and plan, and note the remaining S9 launch items are unchanged. In the README, update any text the fixes made false (search for "subdirectory", "allow", "stale").
- [ ] **Step 6:** `grep -rn "/home/\|/tmp/" README.md docs/superpowers/TECH_DEBT.md docs/superpowers/specs/2027-01-01-pudu-s9a-tech-debt-design.md docs/superpowers/plans/2027-01-01-pudu-s9a-tech-debt.md` shows only rule statements, no real path. Commit: `docs: S9a tech-debt cleardown`.
