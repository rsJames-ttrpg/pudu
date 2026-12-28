# S7b: fixups that bring Buck targets

## Intent

S7a left three fixup fields undecided because a package target is only an
unpacked archive. S7b gives each a meaning in the tree model, so a package
that needs a build step, a native library or an environment variable has a
supported path. The meanings below were approved on 2026-12-28.

## Goals

- `replace_with`: a package is supplied by a Buck target instead of its
  registry tarball.
- `runtime_env`: environment variables for anything Node runs with the
  package in its tree.
- `extra_deps`: Buck targets kept available at run time with the package.
- The lifecycle-script error names `replace_with` and `pudu fixups show`.
- `07-local-fixup` exercises all three under the CI-pinned buck2.

## Non-goals

- Running a lifecycle script. `[scripts]` in a fixup stays "not supported yet".
- `prefer_tarball`, `replace_community`, the community registry (S8).
- A per-dependent replacement. The design's `replace_deps` put the
  replacement on each dependent; in a pnpm-style store one copy of a package
  is shared by all dependents, so the replacement is set once, on the
  package. `replace_deps` gets an error that names `replace_with`.

## Anti-goals

- A replaced package that is still downloaded or still trips the script gate.
- An environment variable that silently differs between two packages.

## Approaches

1. **Reuse the workspace-package path (chosen).** A replaced package is
   placed in each tree from a Buck label, exactly as a workspace package is
   (`workspace_copies`, an ordinary dependency in the target configuration).
   `runtime_env` and `extra_deps` are collected per tree and carried by a
   provider the tree returns; `node_binary`, `node_test` and `node_run` read it.
2. **A wrapper target per package** that swaps the archive for a label. Keeps
   trees untouched but an `npm_package` is an execution dependency, so a
   platform-dependent build result would be built for the wrong platform.
3. **Env and extra targets on each consumer**, written by the user. No
   generated support, and every consumer must repeat what the package needs.

## Design

### Schema

Three new keys, printed by `fixups show` after `labels` in this order:

```toml
replace_with = "//third-party/sharp:built"
runtime_env  = { SHARP_LIB = "$(location //third-party/c:libvips)" }
extra_deps   = ["//third-party/c:libvips"]
```

- `replace_with`: one Buck label. Later section replaces. Not allowed in a
  section whose predicate mentions `target_*` (the target can `select()`).
  An effective fixup with `replace_with` and any of `overlay`, `visibility`
  or `labels` is an error: those describe the generated package target, which
  no longer exists.
- `runtime_env`: a table of strings. A later section replaces the whole
  table, as `bin` does. May vary by platform. Names must match
  `[A-Za-z_][A-Za-z0-9_]*`; values may not contain control characters.
  A `$(` in a value must open `$(location <label>)` with a Buck label,
  closed by `)`; any other `$(` is an error (a bare `$` is plain text).
  `runtime_env` cannot set `PATH`, and a value may not contain the
  reserved text `%PUDU_ROOT%`.
- `extra_deps`: a list of Buck labels, merged as the other lists are. May
  vary by platform.
- `replace_deps` is an error: "`replace_deps` is not supported; set
  `replace_with` in the fixup of the package to replace".

### `replace_with`

- The package version is not in the expected package table: `vendor` does not
  download it, `packages.toml` has no row, no `npm_package` target is
  generated, and the script gate does not see it.
- In every tree that holds it, its store directory is filled from the label's
  default output, which must be a directory that is the package root. Its
  dependency links are planned from the lockfile as before.
- Its bins are the fixup's `bin` map; with none it has no bins. pudu does not
  read the target's `package.json`.
- `omit_deps` and `exclude_platforms` apply as for any package.

### `runtime_env`

- For each tree, pudu takes the effective `runtime_env` of every package
  placed in it on that platform. Two packages giving one name different
  values in one tree is a `buckify` error naming the tree, the variable and
  both packages. Equal values are fine.
- The tree target carries the merged table. `node_binary` and `node_test`
  set each variable unless it is already set in the process environment.
  `node_run` sets each for every step unless the target's own `env` names it.
- A value may hold `$(location <label>)`, resolved by Buck to that target's
  output path.

### `extra_deps`

- For each tree, the union of the effective `extra_deps` of the packages
  placed in it, sorted. The tree target carries them; every target that runs
  Node with that tree has their outputs as inputs, so they are built and
  present at run time. They are not copied into `node_modules`.

### The lifecycle-script error

The block gains a final paragraph, after the `allow` line and a blank line:

```
  If a package really needs its script, build it with your own Buck target
  and set `replace_with` in its fixup: see `pudu fixups show <package>`.
```

### Unchanged output

With no fixup using these keys, every `BUCK` file is byte-identical to
before. `pudu.bzl` changes for everyone (new attributes and a provider).

### Fixture and CI

`07-local-fixup` gains: a package replaced by a directory target in the
fixture; a `runtime_env` whose value locates an `extra_deps` file target.
CI checks that the app prints the replaced package's marker and reads the
located file through the variable, that a `node_run` step sees the variable,
that the replaced package has no row in `packages.toml`, and that
`fixups show` matches the committed expectation.

## Left to the builder

- How the tree's provider is shaped and how the launcher sets variables, so
  long as a value with a space or a quote is safe and a tree without these
  fields behaves exactly as today.
- How a replaced package reuses the workspace placement internally.
