# S7a Local Fixups Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Per-package `fixups.toml` files change how pudu prunes, links and emits a package, and `pudu fixups show <pkg>` prints the effective result.

**Architecture:** A new `src/fixup/` module parses fixup files, evaluates `cfg()` predicates and merges sections into an effective fixup per package version and platform. The loaded set is consulted by the platform prune, the tree build and the emitter; each keeps its shape. With no `fixups/` directory nothing changes.

**Tech Stack:** Rust; `toml` + `serde`; new dependency `semver` (for `VersionReq`); `thiserror` + `miette`; `insta`; Node scripts embedded in `src/buck/bzl.rs`; Buck2 at the CI pin.

**Spec:** `docs/superpowers/specs/2026-12-27-pudu-s7a-local-fixups-design.md` (read it; it holds the field semantics, the vocabulary table and the merge rules, which this plan does not repeat).

## Global Constraints

- With no `fixups/` directory, every generated file and every existing snapshot is byte-identical to today.
- A fixup key pudu does not act on is an error naming the file and the key, never ignored. `extra_deps`, `replace_deps`, `runtime_env`, `prefer_tarball`, `scripts`, `replace_community` get the message "`<key>` is not supported yet".
- All fixup errors are reported together, exit code 3 (`InputInvalid`), before anything is written.
- pudu never shells out to pnpm and never runs a lifecycle script in product code. `packages.toml`'s schema is unchanged.
- Generated files are never hand-edited. Scripts embedded in `pudu.bzl` must not contain `'''` or a backslash-escaped quote (unit tests pin this).
- Docs and fixtures name no private project and no path outside the repository.
- Pre-commit runs `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings`; commit with `git commit -F <unique file>`.
- Every commit message ends with:
  `Co-Authored-By: Claude Fable 5.2 <noreply@anthropic.com>` and
  `Claude-Session: https://claude.ai/code/session_01HFnN128RxFhZr5diHViR7F`

## Review Focus

- A scoped package's fixup (`fixups/@scope/name/fixups.toml`) is found and applied; a stray file directly under `fixups/@scope/` is not mistaken for a package.
- An `overlay` path of `../x`, an absolute path, or a symlink out of the fixup directory is refused.
- `omit_deps` on a platform section removes the link on that platform's trees only; the other platforms' trees are unchanged.
- `exclude_platforms` covering every platform removes the package from the expected table, so `vendor --check` and `buckify` agree.
- A `version` predicate against a non-semver version (a git or tarball dependency) is false, and `not(version = …)` is then true, without a panic.

---

### Task 1: The fixup model (pure)

**Files:**
- Create: `src/fixup/mod.rs`, `src/fixup/cfg.rs`, `src/fixup/schema.rs`
- Modify: `Cargo.toml` (add `semver = "1"`), `src/lib.rs`, `src/error.rs` (a `FixupError` enum beside the other diagnostics, codes `pudu::fixup::*`, exit code 3)

**Interfaces (produced; later tasks use these names):**
- `fixup::cfg::Predicate` with `pub fn parse(s: &str) -> Result<Predicate, String>` (input is the text inside `cfg(` … `)`), `pub fn eval(&self, version: &str, platform: Option<&Platform>) -> bool`, `pub fn mentions_platform(&self) -> bool`. With `platform = None` every `target_*` leaf is false.
- `fixup::schema::Fields { omit_deps: Vec<String>, exclude_platforms: Vec<String>, bin: Option<BTreeMap<String, String>>, overlay: Option<String>, visibility: Vec<String>, labels: Vec<String> }` (`Default`, `PartialEq`), with `pub fn to_toml(&self) -> String` printing set keys only, in that order, one `key = value` per line, `bin` as an inline table with sorted keys; empty fields print nothing.
- `fixup::schema::FixupFile { top: Fields, sections: Vec<(Predicate, Fields)> }` with `pub fn parse(text: &str) -> Result<FixupFile, Vec<FixupProblem>>` where `FixupProblem` is a plain enum the loader turns into `FixupError` with the file path (unknown key, unsupported-yet key, bad predicate, platform-varying package field, wrong value type).
- `FixupFile::effective(&self, version: &str, platform: Option<&Platform>) -> Fields` applying the spec's merge rules.

- [ ] **Step 1: Tests first**, in each module. Predicates: `version_req_matches` (`version = ">=0.33, <1"` true for `0.33.5`, false for `1.0.0` and `0.32.9`); `a_non_semver_version_matches_no_version_predicate` (version `https://x/y.tgz`: `version = "*"` false, `not(version = "*")` true); `target_os_macos_matches_darwin`; `target_arch_aarch64_matches_arm64`; `target_env_musl_matches_libc_musl_and_nothing_without_libc`; `all_any_not_combine` (including `all()` true, `any()` false, nesting `all(target_os = "linux", not(target_env = "musl"))`); `an_unknown_key_or_value_is_an_error` (`target_os = "darwin"`, `os = "linux"`, `target_arch = "x64"`); `trailing_text_and_unbalanced_parens_are_errors`; `whitespace_is_free`. Schema: `top_level_fields_parse`; `a_cfg_section_parses_with_its_predicate` (table key `cfg(target_os = "linux")`); `an_unknown_key_is_reported_with_its_name`; `each_reserved_key_is_reported_as_not_supported_yet` (all six); `a_package_field_in_a_platform_section_is_an_error` (each of `bin`, `overlay`, `visibility`, `labels`; and not an error under a `version`-only section); `every_problem_in_a_file_is_reported` (two problems in, two out). Merge: `lists_union_in_first_occurrence_order`; `bin_and_overlay_are_replaced_by_a_later_section`; `a_section_that_does_not_match_adds_nothing`; `to_toml_prints_set_keys_only_in_schema_order`; `to_toml_of_default_is_empty`.
- [ ] **Step 2: Run, see them fail.**
- [ ] **Step 3: Implement.** The predicate parser is hand-written recursive descent over: `key = "string"`, `all(p, …)`, `any(p, …)`, `not(p)`; trailing commas allowed in lists.
- [ ] **Step 4: `cargo test` green; commit** (`feat: the fixup file model, cfg predicates and merging`).

### Task 2: Loading, and the prune and tree passes

**Files:**
- Create: `src/fixup/load.rs`, `tests/fixups.rs`
- Modify: `src/fixup/mod.rs`, `src/platform/prune.rs`, `src/cli/vendor.rs`, `src/cli/buckify.rs`, `src/cli/debug.rs` (if it should show the same view as `vendor`), `src/error.rs`

**Interfaces:**
- Consumes Task 1's `FixupFile`, `Fields`, `Predicate`.
- Produces `fixup::FixupSet` with: `pub fn load(third_party_dir: &Path, config: &Config, graph: &Graph) -> Result<(FixupSet, Vec<FixupWarning>), Vec<FixupError>>`; `pub fn is_empty(&self) -> bool`; `pub fn effective(&self, snapshot_key: &str, platform: Option<(&str, &Platform)>) -> Fields` (default `Fields` for a package with no file); `pub fn excludes(&self, snapshot_key: &str, platform_name: &str, platform: &Platform) -> bool`; `pub fn fixup_dir(&self, name: &str) -> Option<&Path>`.
- `prune` gains the exclusion: add `pub fn prune_with(graph, platforms, excluded: &dyn Fn(&str, &str, &Platform) -> bool)` and keep `prune(graph, platforms)` as the wrapper that excludes nothing, so existing callers and tests are untouched. A required edge dropped because of a fixup exclusion pushes no `RequiredDependencyExcluded` warning.
- `load` validates against the lockfile and config: `exclude_platforms` names must be configured platforms (error); an `overlay` must be a relative path that stays inside the fixup directory after resolving symlinks and names an existing directory (error); `visibility` entries are `PUBLIC` or pass the crate's existing Buck target-pattern check (error); a fixup directory for a name no lockfile package has (warning); an `omit_deps` name that no version of the package has an edge for (warning).

- [ ] **Step 1: Unit tests for `load`** on temp directories: finds `fixups/a/fixups.toml` and `fixups/@s/b/fixups.toml`; ignores a plain file under `fixups/` and under `fixups/@s/`; reports errors from two files together, each with its path; each validation above.
- [ ] **Step 2: Unit tests for `prune_with`**: an excluded node is in `pruned` for that platform only; excluded everywhere it is absent from `platforms_by_node`; no warning for the dropped required edge; `prune` output is unchanged for an existing test graph.
- [ ] **Step 3: Tree tests** (beside the existing `store` tests or in `tests/fixups.rs` at the library level): with `omit_deps = ["b"]` on `a`, `a`'s sibling link to `b` is absent and `b` is still copied; under `cfg(target_os = "linux")` it is absent on the linux platform's tree and present on darwin's; a `bin` override changes the tree's `.bin` link target and removes a bin the override no longer lists.
- [ ] **Step 4: Implement and wire.** `vendor` and `buckify` call `FixupSet::load` after the graph is built and use `prune_with`. `buckify` applies `omit_deps` per platform and the `bin` override before `store::build` (a per-platform edge filter or a filtered copy of the graph; the `entries` map `store::build` and the emitter see carries the overridden `bin`). When `FixupSet::is_empty()`, no copy is made.
- [ ] **Step 5: CLI tests in `tests/fixups.rs`**, on temp copies of `tests/fixtures/buck/01-pure-js` (`debug` depends on `ms`): `no_fixups_directory_changes_nothing` (generated files byte-equal to a run on the pristine copy); `an_unknown_key_fails_buckify_with_exit_3_and_writes_nothing`; `omit_deps_removes_the_sibling_link_from_the_generated_tree` (assert on the generated `BUCK` text for `debug`'s link to `ms`); `exclude_platforms_everywhere_makes_the_table_stale` (`vendor --check` exits 5 naming the package, and after removing its rows by re-running `vendor --no-network` if the cache allows, or otherwise assert only the stale report); `a_fixup_for_an_absent_package_warns`.
- [ ] **Step 6: `cargo test` green, no existing snapshot changed; commit** (`feat: fixups exclude platforms, omit dependencies and override bins`).

### Task 3: The emitter fields and the overlay

**Files:**
- Modify: `src/buck/emit.rs`, `src/buck/bzl.rs`, `src/buck/scripts/extract.cjs`, `src/cli/buckify.rs`, `tests/extractor.rs`, `tests/fixups.rs`; snapshots of `pudu.bzl` (the template changes for every fixture; that is expected and is the only allowed snapshot change)

**Interfaces:**
- Consumes `FixupSet::effective(key, None)` for the package-level fields and `FixupSet::fixup_dir`.
- `emit::render` takes the per-package emit overrides (your choice of a small struct map keyed by table key); a package with none renders exactly as today.
- `npm_package(name, url, sha256, size, bin = {}, visibility = None, labels = [], overlay = None)` in `pudu.bzl`; `labels` is passed to the directory target; `overlay` reaches `_npm_package_dir` and the unpack action.
- `extract.cjs` takes the overlay through its manifest (it reads `[manifestPath, outDir]` today): after unpacking, each overlay file is written over the package at the same relative path, creating directories, as a regular file; then modes are normalised as now, so an overlaid file named by `bin` is `0755`. A symlink inside the overlay is refused with an error naming it.

- [ ] **Step 1: Emit unit tests**: `a_visibility_fixup_replaces_public`; `labels_are_emitted_sorted_as_given` (order as merged, not re-sorted); `an_overlay_is_emitted_as_a_path_under_the_third_party_dir` (`fixups/<name>/<overlay>` relative to the generated `BUCK`); `a_package_without_a_fixup_renders_as_before`.
- [ ] **Step 2: Extractor tests in `tests/extractor.rs`**: `an_overlay_file_replaces_the_packaged_one`; `an_overlay_adds_a_new_file_in_a_new_directory`; `an_overlaid_bin_is_executable`; `a_symlink_in_the_overlay_is_refused`.
- [ ] **Step 3: Implement.** For the overlay input prefer a directory source (`attrs.option(attrs.source(allow_directory = True))`); if the pinned buck2 refuses it, emit a `glob` of the overlay's files and pass the prefix. Verify under the CI-pinned buck2 (your dispatch says where it is) on a scratch copy of `01-pure-js` with an overlay that adds `marker.js` to `ms`: the built package directory holds it, and editing the marker rebuilds the package.
- [ ] **Step 4: Accept the `pudu.bzl` snapshot changes after reading the diff; `cargo test` green; commit** (`feat: fixups set visibility and labels and overlay files onto a package`).

### Task 4: `pudu fixups show`

**Files:**
- Create: `src/cli/fixups.rs`
- Modify: `src/cli/mod.rs` (the `Fixups` command becomes `Fixups { command }` with `Show { package }`; any other use stays the `unimplemented` stub for S8), `tests/fixups.rs`, `tests/help.rs` snapshots if the help text is pinned

**Interfaces:** consumes `FixupSet::load`, `FixupSet::effective`, `Fields::to_toml`.

- [ ] **Step 1: CLI tests** with the output format from the spec: `show_prints_one_block_when_platforms_agree` (header `# debug@4.3.7`, then the TOML); `show_splits_by_platform_when_they_differ` (headers `# debug@4.3.7 on <platform>` in platform-name order); `show_prints_each_version` (two versions, lockfile order, blank line between blocks); `show_without_a_fixup_says_so` (`# no fixup for ms`, exit 0); `show_for_a_package_not_in_the_lockfile_is_an_error` (exit 3); `show_reports_fixup_errors` (a bad file gives exit 3). Use the actual versions in the fixture's lockfile.
- [ ] **Step 2: Implement; `cargo test`; commit** (`feat: pudu fixups show prints a package's effective fixup`).

### Task 5: Fixture, CI and docs

**Files:**
- Create: `tests/fixtures/buck/07-local-fixup/` (lockfile, `pudu.toml` with a linux and a darwin platform, `packages.toml`, `BUCK`, `.buckconfig`, toolchain and platform files copied from `01-pure-js`'s pattern, `src/`, `third-party/js/fixups/…`, `fixups-show.expected`, `README.md`)
- Modify: `.github/workflows/ci.yml`, `README.md`, `docs/superpowers/specs/2026-08-30-pudu-roadmap.md`, `docs/superpowers/TECH_DEBT.md`

- [ ] **Step 1: Build the fixture** from small pure-JS registry packages (pnpm may be used to produce the lockfile; `pudu vendor` to produce the table). Its fixups together use all six fields plus one `cfg(version = …)` and one `cfg(target_os = …)` section: an overlay adding a marker module that the app `require`s and prints; an `omit_deps` of a dependency the app's code path does not load; a `bin` override whose link the tree then holds; `labels`; `visibility` that still admits the fixture's own targets; `exclude_platforms` on a package for the darwin platform. `fixups-show.expected` is the committed output of `pudu fixups show` for the overlaid package.
- [ ] **Step 2: CI.** Add `07-local-fixup` to the `buck2-build` matrix and a step guarded by the fixture name (no `shell: bash`/pipefail in this workflow: capture with `out=$(…)` first): the app's output contains the marker line; the omitted link does not exist in the built tree and the overridden `.bin` link does; `buck2 uquery 'attrfilter(labels, <label>, //third-party/js/...)'` prints the package target; `pudu fixups show <pkg>` equals `fixups-show.expected`.
- [ ] **Step 3: Verify under the pinned buck2 locally** (scratch copy), every assertion of step 2.
- [ ] **Step 4: Docs.** README "Fixups": where files live, the six fields with one example file, predicates and the vocabulary table, what may vary by platform, `pudu fixups show`, and what is not supported yet. Roadmap: S7 split into S7a (done, with spec and plan links, exit criteria amended to the six fields) and S7b (`extra_deps`, `replace_deps`, `runtime_env`, and naming `pudu fixups show` in the script-gate error). TECH_DEBT: note on TD-S2-01 that `omit_deps` leaves an orphan; new `TD-S7a-*` rows for anything this branch left open.
- [ ] **Step 5: `cargo test` green; commit** (`test: 07-local-fixup in CI; docs: fixups`).
