# S6 Lifecycle-Script Gate Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `pudu buckify` fails for a package with a lifecycle script until `pudu.toml` lists it under `[scripts] allow`.

**Architecture:** A pure gate function in a new `src/scripts.rs` takes the package table's entries and the allow list and returns a report or an error. `src/cli/buckify.rs` calls it after the staleness check and before anything is written. `pudu init` learns the root cell's name from `.buckconfig`.

**Tech Stack:** Rust, `thiserror` + `miette` diagnostics, `insta` snapshots, `assert_cmd`-style CLI tests already used in `tests/`.

**Spec:** `docs/superpowers/specs/2026-12-27-pudu-s6-script-gate-design.md`

## Global Constraints

- pudu never runs a lifecycle script and never shells out to pnpm in product code.
- `packages.toml`'s schema does not change.
- Generated files are never hand-edited; regenerate fixture output with `pudu buckify`.
- Docs name no private project and no path outside the repository.
- The error text in Task 1 is exact, byte for byte.
- Pre-commit runs `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings`; commit with `git commit -F <file>`.
- Every commit message ends with:
  `Co-Authored-By: Claude Fable 5.2 <noreply@anthropic.com>` and
  `Claude-Session: https://claude.ai/code/session_01HFnN128RxFhZr5diHViR7F`

## Review Focus

- A table with the same script package at two versions: both versions are listed, the name appears once in the `allow` line.
- A scoped name (`@prisma/client`) in the list and in the `allow` line, quoted correctly.
- `allow` already holds other names: the printed line is the sorted union, so pasting it loses nothing.
- `buckify --check` on an unlisted package exits 3, not 5, and writes nothing.
- An `allow` entry for a package that is present but has no script warns; `buckify` still succeeds.

---

### Task 1: The gate

**Files:**
- Create: `src/scripts.rs`, `tests/script_gate.rs`, `tests/fixtures/buck/09-install-script-error/` (`package.json`, `pnpm-lock.yaml`, `pudu.toml`, `third-party/js/packages.toml`, `README.md`)
- Modify: `src/lib.rs`, `src/error.rs`, `src/cli/buckify.rs`, `src/cli/mod.rs`, `tests/fixtures/buck/02-platform-optional/pudu.toml`, any other test fixture or test config that `cargo test` shows now fails the gate

**Interfaces:**
- Produces, in `src/scripts.rs`:
  - `pub struct GateReport { pub allowed: Vec<String>, pub unused_allow: Vec<String> }` (`allowed`: sorted `name@version` keys with a script whose name is allowed; `unused_allow`: sorted allow entries matching no entry with a script).
  - `pub fn gate(entries: &BTreeMap<String, Entry>, allow: &BTreeSet<String>) -> Result<GateReport, ScriptGateError>` (use the allow list's existing collection type from `Config::scripts.allow` if it differs).
  - `ScriptGateError` (in `src/error.rs` beside the other diagnostics): fields `packages: Vec<String>` (sorted `name@version`) and `allow_line: Vec<String>` (sorted union of names); diagnostic code `pudu::scripts::not_allowed`; exit code `ExitCode::InputInvalid`.
- A table key is `name@version` with any peer suffix the table uses; take the package name the way the rest of the crate does for a table key (find the existing helper; do not write a second parser).

**Exact text.** With the graphical theme off (the way existing byte-exact CLI tests render), stderr for two packages and an empty allow list is:

```
error: 2 packages have a lifecycle script and are not in `[scripts] allow`:

  esbuild@0.23.0
  sharp@0.33.5

  pudu never runs lifecycle scripts. Most native packages get their binary
  from a platform optionalDependency (@esbuild/linux-x64, @img/sharp-linux-x64),
  which pudu installs, so the script is not needed.

  Check each package, then acknowledge them in pudu.toml:

  [scripts]
  allow = ["esbuild", "sharp"]
```

For one package the first line is ``error: 1 package has a lifecycle script and is not in `[scripts] allow`:``. If the crate's renderer cannot produce this layout through `miette`'s `help`, print the block from the error's `Display` and keep the diagnostic code; the bytes above are the contract, how they are produced is yours. Record in your report exactly how stderr begins and ends (any code line miette adds) and make the test assert the whole of stderr.

With `-v`, one stderr line per `GateReport::allowed` key: `note: esbuild@0.23.0: lifecycle script not run (allowed in pudu.toml)`.
Always, one stderr line per `unused_allow` name: ``warning: `[scripts] allow` entry `left-pad` matches no package with a lifecycle script``.

- [ ] **Step 1: Unit tests in `src/scripts.rs`** (failing first). Names and assertions:
  - `no_script_packages_pass_with_an_empty_report`
  - `an_unlisted_script_package_is_an_error_naming_it`: packages `["esbuild@0.23.0"]`, allow_line `["esbuild"]`.
  - `two_versions_of_one_package_are_both_listed_and_named_once`: packages `["esbuild@0.21.5","esbuild@0.23.0"]`, allow_line `["esbuild"]`.
  - `a_scoped_package_is_named_whole`: `@prisma/client@6.0.0` gives allow_line `["@prisma/client"]`.
  - `the_allow_line_keeps_names_already_allowed`: allow `{"zzz","esbuild"}`, unlisted `sharp@0.33.5` gives packages `["sharp@0.33.5"]`, allow_line `["esbuild","sharp","zzz"]`.
  - `an_allowed_package_is_reported_not_refused`: `allowed == ["esbuild@0.23.0"]`.
  - `an_allow_entry_with_no_script_package_is_unused`: covers a name absent from the table and a name present with `has_install_script = false`.
  - `a_package_without_a_script_is_never_listed`.
- [ ] **Step 2: Run them, see them fail** (`cargo test --lib scripts::`).
- [ ] **Step 3: Implement `gate` and `ScriptGateError`**; register `pub mod scripts;` in `src/lib.rs`; map the error to exit code 3 wherever `main` maps the other typed errors.
- [ ] **Step 4: Wire into `buckify`.** `buckify::run(check: bool, verbose: bool)`; `src/cli/mod.rs` passes `verbose`. Call `gate(entries, &config.scripts.allow)` straight after `entries` is bound (after the staleness check), in both modes, before any write. Print warnings and, when verbose, notes.
- [ ] **Step 5: Fixture `09-install-script-error`.** The smallest real lockfile with one script package: copy `02-platform-optional`'s `esbuild` dependency (same version, so its `packages.toml` rows can be taken from that fixture's committed table rather than re-vendored; if you do re-vendor, tests-only network use is allowed). One platform (`linux-x64`), no `[scripts]` section, no `BUCK`/toolchain files. A short `README.md` says what it pins.
- [ ] **Step 6: CLI tests in `tests/script_gate.rs`**, following the temp-copy pattern of `tests/buckify.rs`:
  - `an_unlisted_script_package_fails_with_the_exact_message`: on a copy of `09`, `pudu buckify` exits 3, stderr equals the singular form for `esbuild@0.23.0` with `allow = ["esbuild"]`, and no `BUCK` or `pudu.bzl` exists under `third-party/js`.
  - `check_mode_fails_the_same_way`: `buckify --check` exits 3 with the same stderr.
  - `allowing_the_package_lets_buckify_succeed`: append `[scripts]\nallow = ["esbuild"]\n`; exit 0, `BUCK` written, stderr has no `note:` line.
  - `verbose_reports_the_allowed_package`: with `-v`, stderr contains `note: esbuild@0.23.0: lifecycle script not run (allowed in pudu.toml)`.
  - `an_unused_allow_entry_warns_and_succeeds`: allow `["esbuild", "left-pad"]`; exit 0; stderr contains the warning for `left-pad` and none for `esbuild`.
- [ ] **Step 7: Fix what the gate breaks.** Add `[scripts]\nallow = ["esbuild"]` to `02-platform-optional/pudu.toml`. Run `cargo test`; for any other fixture or inline test config that now fails the gate, add the allow entry there (do not weaken the gate). No snapshot of generated output may change; if one does, stop and report.
- [ ] **Step 8: `cargo test` green, fmt and clippy clean. Commit** (`feat: buckify refuses a package with a lifecycle script until it is allowed`).

### Task 2: `pudu init` uses the root cell's name (TD-S5-07)

**Files:**
- Modify: `src/cli/init.rs` (label built near line 506), `tests/init.rs`

**Interfaces:**
- Produces: `fn root_cell_name(buckconfig: &str) -> Option<String>` in `src/cli/init.rs`: the alias in `[cells]` (or, when `[cells]` has none, `[repositories]`) whose value is `.`; `None` when there is none. Section and key matching follows buckconfig syntax: `[section]` headers, `key = value`, `#` and `;` comment lines, surrounding whitespace trimmed. Include directives (`<file:…>`) are ignored.
- The toolchain load label becomes `@<cell>//…:toolchains.bzl`, with `root` when there is no `.buckconfig` or `root_cell_name` is `None`.

- [ ] **Step 1: Unit tests** (failing first): `the_cell_whose_path_is_dot_is_the_root_cell` (`[cells]\n  root = .\n  prelude = prelude` gives `root`; `[cells]\nmono = .\ntoolchains = toolchains` gives `mono`); `repositories_is_read_when_cells_is_absent`; `no_dot_cell_gives_none`; `comments_and_other_sections_are_ignored`; `a_key_outside_the_cells_section_is_not_a_cell` (`[alias]\nx = .`).
- [ ] **Step 2: CLI test in `tests/init.rs`**: `init_names_the_root_cell_from_buckconfig`: a workspace whose `.buckconfig` has `[cells]\nmono = .`; the load line `pudu init` prints or writes uses `@mono//`. Follow the existing test that asserts `@root//`, which must keep passing for a `.buckconfig` with `root = .` and for none.
- [ ] **Step 3: Implement; run `cargo test`; commit** (`fix: init names the root cell from .buckconfig`).

### Task 3: Docs

**Files:**
- Modify: `README.md` ("Lifecycle scripts" section, the `[scripts]` comment in the config example, the "Not in v1" line if it needs it), `docs/superpowers/specs/2026-08-30-pudu-roadmap.md`, `docs/superpowers/TECH_DEBT.md`, the `[scripts]` comment `pudu init` writes in `src/cli/init.rs` if it no longer describes the behaviour

- [ ] **Step 1: README.** "Lifecycle scripts" says: `buckify` fails for a package with a `preinstall`, `install` or `postinstall` script (or a root `binding.gyp`) that is not in `[scripts] allow`; shows the error block for one package; says a listed package is emitted with its script not run, that an entry covers every version, that `-v` lists them, and that an unused entry warns. Add a line for people upgrading: list your script packages once. Remove the sentence that points at fixups as the escape hatch, or mark it as planned.
- [ ] **Step 2: Roadmap.** S5.6: say it was split into six pieces and all are done (add S5.6e build cost and S5.6f cleanup with their spec and plan links; fix the "first of five" wording in the specs index and add rows for S5.6e, S5.6f and S6). S6: third exit criterion becomes "The error prints the `allow` line to paste; it names `pudu fixups show <pkg>` once S7 adds the command." Mark S6 done.
- [ ] **Step 3: TECH_DEBT.** TD-S5-07 closed in S6. TD-S5-02: target `unscheduled`, with a note that S6's gate is in place and the remaining part is TD-S5.5-02. TD-S5-01 and TD-S5.6a-02, -03, -04, -05, -07, -08, -09, -10, -11, -13, -14, -15, -16, -17, -18: target `unscheduled` (check each row still reads S5.6 first; change the target column only).
- [ ] **Step 4: `cargo test` (the init template test must still pass); commit** (`docs: the lifecycle-script gate, and S5.6 closed out`).
