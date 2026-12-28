# S7b Fixup Targets Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Fixups can replace a package with a Buck target (`replace_with`), set run-time environment variables (`runtime_env`) and keep Buck targets available at run time (`extra_deps`).

**Architecture:** The three keys join the S7a model in `src/fixup/`. A replaced package leaves the package table and is placed in trees through the existing workspace-copy path. Per-tree environment and extra targets are computed in `buckify`, emitted as attributes of `node_modules_tree`, returned in a provider, and read by `node_binary`, `node_test` and `node_run`.

**Tech Stack:** Rust; `toml`/`serde`; `thiserror` + `miette`; `insta`; Starlark and Node scripts embedded in `src/buck/bzl.rs`; Buck2 at the CI pin.

**Spec:** `docs/superpowers/specs/2026-12-28-pudu-s7b-fixup-targets-design.md` (binding; it holds the semantics and exact texts this plan does not repeat).

## Global Constraints

- With no fixup using `replace_with`, `runtime_env` or `extra_deps`, every generated `BUCK` file is byte-identical to before; only `pudu.bzl` snapshots (and the script-gate text) may change.
- A fixup key pudu does not act on is an error, never ignored. All fixup errors are reported together, exit code 3, before anything is written.
- Fixups never apply to workspace packages.
- pudu never shells out to pnpm and never runs a lifecycle script in product code. `packages.toml`'s schema is unchanged.
- Generated files are never hand-edited. Scripts embedded in `pudu.bzl` contain no `'''` and no backslash-escaped quote.
- Docs and fixtures name no private project and no path outside the repository.
- Tests must pass in a clean checkout: never rely on generated files left in a fixture directory.
- Pre-commit runs `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings`; commit with `git commit -F <unique file>`.
- Every commit message ends with:
  `Co-Authored-By: Claude Fable 5.2 <noreply@anthropic.com>` and
  `Claude-Session: https://claude.ai/code/session_01HFnN128RxFhZr5diHViR7F`

## Review Focus

- A package replaced at one version and not another (`cfg(version = …)`): only that version leaves the table and is placed from the label.
- A replaced package that also has a lifecycle script: `buckify` passes without an `allow` entry; `vendor --check` and `buckify --check` agree on the table.
- A `runtime_env` value with a space, a single quote, a double quote and a `$`: it reaches Node unchanged through `node_binary` and through `node_run`.
- Two packages setting one variable to different values, in a tree that holds both, on one platform only: the error names that tree and platform; other platforms are not blamed.
- A user-written `node_modules` dependency that is not a pudu tree (no provider): `node_binary` and `node_run` still work.

---

### Task 1: The three keys in the model

**Files:**
- Modify: `src/fixup/schema.rs`, `src/fixup/load.rs`, `src/error.rs`, `tests/fixups.rs`

**Interfaces (produced):**
- `Fields` gains `replace_with: Option<String>`, `runtime_env: Option<BTreeMap<String, String>>`, `extra_deps: Vec<String>`; `to_toml` prints them after `labels` in that order (`runtime_env` as an inline table with sorted keys).
- `FixupSet::replaced(&self, snapshot_key: &str) -> Option<&str>` (the label, from `effective(key, None)`; `None` for workspace packages).
- Reserved keys become: `prefer_tarball`, `scripts`, `replace_community` ("not supported yet"); `replace_deps` gets the spec's own message.

- [ ] **Step 1: Tests first.** Schema: `the_three_target_keys_parse`; `replace_with_in_a_platform_section_is_an_error` (and allowed under a `version` section); `runtime_env_and_extra_deps_may_vary_by_platform`; `runtime_env_is_replaced_whole_by_a_later_section`; `extra_deps_union_in_first_occurrence_order`; `replace_deps_is_an_error_naming_replace_with`; `a_bad_env_name_is_an_error` (`"1X"`, `"A-B"`, `""`); `a_control_character_in_an_env_value_is_an_error`; `to_toml_prints_the_target_keys_after_labels`. Load: `a_label_that_is_not_a_buck_label_is_an_error` (for `replace_with` and each `extra_deps` entry, using the crate's existing label check); `replace_with_and_a_package_target_field_is_an_error` (each of `overlay`, `visibility`, `labels`, including when one comes from the top level and the other from a matching `version` section for some lockfile version; not an error when the sections never match the same version); `replaced_is_none_for_a_workspace_package`. CLI: `fixups_show_prints_the_target_keys`.
- [ ] **Step 2: Run, see them fail. Step 3: Implement. Step 4: `cargo test` green; commit** (`feat: fixups parse replace_with, runtime_env and extra_deps`).

### Task 2: `replace_with`

**Files:**
- Modify: `src/cli/vendor.rs`, `src/cli/buckify.rs`, `src/buck/store.rs`, `src/buck/emit.rs`, `src/scripts.rs` or `src/error.rs` (the gate text), `tests/fixups.rs`, `tests/script_gate.rs`, `README.md` (the quoted error block only)

**Interfaces:**
- Consumes `FixupSet::replaced`.
- The expected package table (`build_plan`, shared by `vendor` and `buckify`) omits replaced package versions.
- A replaced package is placed in a tree as a workspace copy is: an entry of `workspace_copies` at its store destination with the fixup's label; its bins come from the fixup's `bin` (none without one); its dependency links are planned as for any package.
- The script-gate block gains the spec's final paragraph; every byte-exact test and the README's quoted block are updated to match.

- [ ] **Step 1: Tests first.** Library/store level: a replaced `b` in `a → b → c`: `b` is absent from `copies`, present in `workspace_copies` at the same store destination with the label, `b`'s link to `c` and `a`'s link to `b` are planned, a `bin` from the fixup gives `.bin` links and none without. CLI on a clean copy of `01-pure-js`: `a_replaced_package_makes_the_table_stale_then_leaves_it` (`vendor --check` exits 5 naming it; after `vendor --no-network` the row is gone and `buckify` succeeds); `a_replaced_package_has_no_npm_package_target_and_is_a_workspace_copy` (assert on `BUCK` text); `only_the_matching_version_is_replaced` (fixture with two versions of one package, `cfg(version = …)`); `a_replaced_script_package_passes_the_gate` (on a clean copy of `09-install-script-error` with `replace_with` on `esbuild` and no `allow`); `the_script_gate_text_ends_with_the_replace_with_paragraph` (byte-exact, singular and plural).
- [ ] **Step 2: Implement. Step 3: `cargo test` green; no `BUCK` snapshot changes; commit** (`feat: replace_with supplies a package from a Buck target`).

### Task 3: `runtime_env` and `extra_deps`

**Files:**
- Modify: `src/cli/buckify.rs`, `src/buck/emit.rs`, `src/buck/bzl.rs`, `src/buck/scripts/node_run.cjs` (if the env merge belongs there), `src/error.rs`, `tests/fixups.rs`, `tests/node_run_script.rs`, `pudu.bzl` snapshots

**Interfaces:**
- `buckify` computes per tree and platform: the merged `runtime_env` of the packages placed in it (conflict → one error per conflict naming the tree's importer, the platform, the variable, both packages and both values, reported together with exit 3 before any write) and the sorted union of `extra_deps`.
- `node_modules_tree` gains `runtime_env = {…}` (`attrs.dict(attrs.string(), attrs.arg(), default = {})`) and `extra_deps = […]` (`attrs.list(attrs.dep(), default = [])`), emitted only when non-empty, and returns a provider (name it `NodeModulesInfo`) with the resolved env and the extra outputs alongside `DefaultInfo`.
- `node_binary` / `node_test`: the launcher sets each variable only if the process environment does not already have it; extra outputs are hidden inputs and `other_outputs`. `node_run`: each variable is set for every step unless the target's own `env` names it; extra outputs are inputs of the action. A `node_modules` dependency without the provider behaves as today.

- [ ] **Step 1: Tests first.** Rust: merged env for a tree; `conflicting_values_are_an_error_naming_both_packages`; `equal_values_are_not_a_conflict`; `a_conflict_on_one_platform_names_that_platform_only`; emit tests that `runtime_env`/`extra_deps` appear on the right tree targets and that a tree without them renders as before; template tests pinning the new attributes and provider. Script tests for whatever `node_run.cjs` gains (target `env` wins; a value with space, quotes and `$` is passed unchanged).
- [ ] **Step 2: Implement.**
- [ ] **Step 3: Verify under the CI-pinned buck2** (your dispatch says where it is), on a scratch copy of `01-pure-js` with a fixup giving `ms` a `runtime_env` of `PUDU_PROBE = "a b'c\"d$e"` and `PUDU_FILE = "$(location //:probe.txt)"` with `extra_deps = ["//:probe.txt"]` (an `export_file`): a `node_binary` prints both and reads the file; setting `PUDU_PROBE=x` in the calling environment wins; a `node_run` step sees both; a `node_run` whose `env` sets `PUDU_PROBE` wins; a `node_binary` given a hand-written directory target as `node_modules` still runs. Record commands and outputs in the report.
- [ ] **Step 4: Accept the `pudu.bzl` snapshot changes after reading the diff; `cargo test` green; commit** (`feat: runtime_env and extra_deps travel with the tree`).

### Task 4: Fixture, CI and docs

**Files:**
- Modify: `tests/fixtures/buck/07-local-fixup/**`, `.github/workflows/ci.yml`, `README.md`, `docs/superpowers/specs/2026-08-30-pudu-roadmap.md`, `docs/superpowers/TECH_DEBT.md`

- [ ] **Step 1: Extend the fixture** per the spec's "Fixture and CI": one registry package replaced by a directory target defined in the fixture (use the generated `workspace_package` rule or another rule whose default output is the package root directory); one package with `runtime_env` locating an `extra_deps` file target; a `node_run` target with a step that prints the variable. Re-vendor so `packages.toml` loses the replaced row; update `fixups-show.expected` (or add a second expectation file) to cover the new keys.
- [ ] **Step 2: CI steps** for `07-local-fixup` (no pipefail in this workflow: capture into a variable first): the app prints the replaced package's marker and the located file's content; the `node_run` output holds the variable; `packages.toml` has no row for the replaced package; `fixups show` matches. Run every assertion locally under the pinned buck2 first.
- [ ] **Step 3: Docs.** README "Fixups": the three keys with an example, what a replaced package loses (download, table row, script gate, bins unless given), precedence of environment variables, `$(location …)`; remove them from "not supported yet". Roadmap: S7b done with spec and plan links; S7 complete. TECH_DEBT: close or update rows this branch settles; new `TD-S7b-*` rows for anything left open.
- [ ] **Step 4: `cargo test` green in a clean checkout; commit** (`test: 07-local-fixup covers replace_with, runtime_env and extra_deps; docs`).
