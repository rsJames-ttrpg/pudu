# S6: the lifecycle-script gate

## Intent

Today pudu silently skips every `preinstall`, `install` and `postinstall`
script. A skipped script that mattered shows up later as a confusing runtime
failure. S6 makes a person look once: `pudu buckify` fails for a package that
has a lifecycle script until `pudu.toml` acknowledges it. pudu still never
runs a script.

## Goals

- `pudu buckify` and `pudu buckify --check` fail when a package in
  `packages.toml` has `has_install_script = true` and its name is not in
  `[scripts] allow`.
- One error names every such package and prints a ready-to-paste `allow`
  line, so an upgrade costs one edit.
- A package on the list is emitted exactly as today.
- `pudu init` writes the right cell name in the toolchain load label
  (TD-S5-07, targeted at this stage).

## Non-goals

- Running a script (design §13).
- Fixups, and the `pudu fixups show` command (S7). The error does not mention
  them; S7 extends the message when the command exists. This departs from the
  roadmap's third exit criterion, which is amended.
- Saying which script a package has, or printing its command. `packages.toml`
  records one boolean; changing its schema would make every existing table
  stale.
- Reading pnpm's `onlyBuiltDependencies` or `ignoredBuiltDependencies`.

## Anti-goals

- A gate that can be passed without a person having seen the package name.
- A failure that names one package per run.

## What is already there

- `src/tarball.rs` `has_install_script` applies pnpm's rule (a non-empty
  `preinstall`, `install` or `postinstall`, a root `binding.gyp`, or anything
  under `.hooks/`); `pudu vendor` records it per package in `packages.toml`.
- `[scripts] allow` is parsed into `Config::scripts.allow` and each entry is
  validated as an npm package name.
- Nothing reads either. `esbuild@0.23.0` in `02-platform-optional` is the only
  fixture package with the flag set.

## Approaches

1. **Gate in `buckify`, from `packages.toml` (chosen).** `buckify` already
   loads the table and refuses a stale one, so the flag is trustworthy and no
   network is needed. `--check` in CI catches a new script package in a
   lockfile bump.
2. **Gate in `vendor`.** `vendor` is where the flag is computed, but editing
   `allow` would then need a re-vendor, and a CI that runs only
   `buckify --check` would not see the gate.
3. **Gate in Buck**, as a target that fails when built. Only builds that reach
   the package fail, but the failure arrives late, once per target, and through
   Buck's error output.

## Design

**Where.** A new `src/scripts.rs` holds a pure function from the table's
entries and the allow list to either a report or an error. `buckify` calls it
after the staleness check and before anything is written, in both modes.
Nothing is written when it fails.

**Which packages.** Every entry of `packages.toml`, that is, every package
that survives on at least one configured platform. Workspace packages are not
in the table and are not gated. Matching is by package name; an entry covers
every version.

**The error.** One diagnostic, code `pudu::scripts::not_allowed`, exit code 3
(`InputInvalid`). Packages are listed as `name@version`, sorted, one per line.
The `allow` line holds the union of the names already allowed and the missing
ones, sorted, so it can replace the existing line. Text, for two packages with
nothing allowed yet:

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

The singular form says `1 package has a lifecycle script and is not in`. A
test asserts the text byte for byte, with the graphical theme off.

**Allowed packages.** With `-v`, `buckify` prints one line per allowed
package version that has a script: `note: esbuild@0.23.0: lifecycle script
not run (allowed in pudu.toml)`. `buckify` gains the verbose flag.

**Stale entries.** An `allow` entry that matches no package with a script
(the package is gone, or has no script) gets a `buckify` warning naming it.
It is not an error: removing a dependency should not break the build.

**Fixtures.** `02-platform-optional/pudu.toml` gains `allow = ["esbuild"]`.
A new `tests/fixtures/buck/09-install-script-error` is the smallest lockfile
with one script package and a committed `packages.toml`; a test asserts the
error and exit code, then adds the entry and asserts `buckify` succeeds. It is
not added to the CI buck2 matrix.

**TD-S5-07.** `pudu init` reads the name of the cell whose path is the cell
root from `.buckconfig` (`[cells]`, and the older `[repositories]`) and uses
it in the `@<cell>//…:toolchains.bzl` label. With no `.buckconfig`, or no
matching entry, it keeps `root`.

**Docs.** README "Lifecycle scripts" and the `[scripts]` comment describe the
gate, the error and the allow list. The roadmap marks S5.6 and S6 done and
amends S6's third exit criterion. TECH_DEBT: TD-S5-07 closed; TD-S5-02
re-targeted (its remaining part is TD-S5.5-02's); the fifteen `TD-S5.6a-*`
rows still tagged S5.6 become `unscheduled`; TD-S5-01 becomes `unscheduled`.

## Left to the builder

- The types in `src/scripts.rs` and how `buckify` threads the verbose flag.
- Which package the new fixture uses, so long as its tarball metadata is real.
- How `.buckconfig` is parsed, so long as includes it cannot follow fall back
  to `root`.

## Behaviour change

A project with a script package fails `buckify` after upgrading until the
packages are listed. The release notes say so.
