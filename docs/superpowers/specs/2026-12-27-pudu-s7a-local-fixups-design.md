# S7a: local fixups, first part

## Intent

A fixup is a small file that corrects how pudu handles one package. S7 is
split in two. S7a builds the machinery (file format, `cfg()` predicates,
merging, `pudu fixups show`) and the six fields whose meaning is clear in
today's store layout. S7b decides and builds `extra_deps`, `replace_deps` and
`runtime_env`, which take Buck labels or an environment and have no obvious
owner now that a package target is only an unpacked archive.

No project has needed a fixup yet, so S7a prefers a small, strict surface: a
key pudu does not act on is an error, never silently ignored.

## Goals

- `<third_party_dir>/fixups/<name>/fixups.toml` (and
  `fixups/@scope/name/fixups.toml`) is read by `pudu vendor`, `pudu buckify`
  and `pudu fixups show`.
- Fields: `omit_deps`, `exclude_platforms`, `bin`, `overlay`, `visibility`,
  `labels`.
- `cfg()` sections with `version`, `target_os`, `target_arch`, `target_env`,
  `all`, `any`, `not`.
- `pudu fixups show <pkg>` prints the effective fixup as TOML.
- Fixture `07-local-fixup`, built and run in the CI buck2 matrix.

## Non-goals

- `extra_deps`, `replace_deps`, `runtime_env` (S7b); `prefer_tarball`,
  `[scripts]`, `replace_community` and the community registry (S8 and later).
  Each of these keys is rejected with an error naming the key and saying it is
  not supported yet.
- A reachability sweep. A package only reachable through an omitted
  dependency stays in the table and the store (TD-S2-01).
- Naming `pudu fixups show` in the script-gate error. No S7a field settles a
  script; S7b's `replace_deps` does.

## Anti-goals

- A fixup that changes nothing without saying so.
- Generated output that depends on anything but `pudu.toml`, the lockfile,
  `packages.toml` and the fixup files.

## Approaches

1. **Fixups as an input of the existing passes (chosen).** A loaded fixup set
   is consulted at three points: the platform prune (`exclude_platforms`), the
   tree build (`omit_deps`, `bin`), and the emitter (`bin`, `overlay`,
   `visibility`, `labels`). Each pass keeps its shape.
2. **Rewrite the graph once, up front.** Simple, but `omit_deps` can vary by
   platform and the graph is shared by all platforms.
3. **Patch the generated `BUCK` after rendering.** Keeps the core untouched
   but cannot express a changed tree.

## Design

### Files

One file per package name, covering every version. Top-level keys apply
always; a table named `cfg(<predicate>)` applies when the predicate holds.
Unknown keys, and a `cfg` table whose predicate does not parse, are errors
that name the file. A `fixups/` directory entry for a package the lockfile
does not have gets a warning.

### Predicates

`version = "<req>"` uses the `semver` crate's `VersionReq` (the syntax
reindeer uses, for example `>=0.33, <1`); a package version that is not
semver matches no `version` predicate. Platform predicates use reindeer's
vocabulary and are mapped from the platform in `pudu.toml`:

| predicate | value | matches a platform with |
|---|---|---|
| `target_os` | `linux`, `macos`, `windows` | `os` = `linux`, `darwin`, `win32` |
| `target_arch` | `x86_64`, `aarch64` | `cpu` = `x64`, `arm64` |
| `target_env` | `gnu`, `musl` | `libc` = `glibc`, `musl` |

A platform with no `libc` matches no `target_env` value. Any other value is an
error. `all(...)`, `any(...)`, `not(...)` combine predicates; `all()` is true
and `any()` is false.

### Merging

The effective fixup for one package version on one platform is the top level,
then each matching section in file order. List fields (`omit_deps`,
`exclude_platforms`, `labels`, `visibility`) are the union, first occurrence
first. `bin` and `overlay` are replaced by the later section.

### Which fields may vary by platform

A package version is one Buck target shared by every platform, so `bin`,
`overlay`, `visibility` and `labels` in a section whose predicate mentions a
`target_*` key is an error. `omit_deps` and `exclude_platforms` may appear
anywhere.

### Fields

- **`exclude_platforms = ["<platform name>"]`.** The package does not survive
  the prune on those platforms, as if its `os`/`cpu` did not admit them. A
  name that is not a configured platform is an error. A required dependency
  dropped this way gives no warning, since it was asked for. Excluded
  everywhere, the package leaves `packages.toml`.
- **`omit_deps = ["<link name>"]`.** In every tree for that platform the
  dependency edge is removed: the package gets no sibling link for it, and a
  dependency reachable no other way is left out of that tree. A name the
  package version has no dependency for gets a warning. The dependency stays
  in `packages.toml`.
- **`bin = { name = "path" }`.** Replaces the package's bin map from
  `packages.toml` in the emitted target and in the trees' `.bin` links.
  `packages.toml` is unchanged.
- **`overlay = "<dir>"`.** A directory beside `fixups.toml` that mirrors the
  package root. Its files are written over the unpacked package by the same
  action that unpacks it, before modes are normalised, so an overlaid bin is
  executable. The path must be relative, stay inside the fixup's directory
  and name an existing directory, else an error. pudu does not re-read an
  overlaid `package.json`.
- **`visibility = [...]`.** Replaces `["PUBLIC"]` on the package target. Each
  entry must be `PUBLIC` or a Buck target pattern. The generated trees are in
  the same Buck package and are unaffected.
- **`labels = [...]`.** Set as `labels` on the package target.

### `pudu fixups show <pkg>`

For each version of `<pkg>` in the lockfile, in ascending semver order (versions
that are not semver come after, by string), prints the effective
fixup as TOML with keys in the order listed under Fields, set keys only. When
every configured platform gives the same result there is one block headed
`# <name>@<version>`; otherwise one block per platform headed
`# <name>@<version> on <platform>`. With no fixup file it prints
`# no fixup for <pkg>` and exits 0. A package the lockfile does not have is an
error, exit 3. `pudu fixups` with any other subcommand stays unimplemented.

### Errors

All fixup errors are reported together, each with the file path, exit code 3,
before anything is written.

### Fixture and CI

`tests/fixtures/buck/07-local-fixup` joins the `buck2-build` matrix. Its
fixups use every S7a field and both a `version` and a `target_os` section.
CI checks: the overlaid marker module is in the built tree and the app prints
it; the omitted link is absent; the overridden bin link exists; `buck2 uquery`
finds the label; `pudu fixups show` matches a committed expected output.

### Docs

README gains a "Fixups" section. The roadmap splits S7 into S7a (done) and
S7b. TECH_DEBT gains rows for anything left open.

## Left to the builder

- Module layout inside `src/fixup/`, and how the three passes receive the
  fixup set, so long as a run with no `fixups/` directory generates
  byte-identical output to today.
- How the overlay reaches the unpack action (a directory source or a file
  list), checked under the CI-pinned buck2.
- Which packages the fixture uses.
