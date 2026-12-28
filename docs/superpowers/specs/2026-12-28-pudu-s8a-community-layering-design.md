# S8a: community fixups, snapshotted into the repository

## Intent

Fixups for well-known packages should not be rewritten in every repository.
S8a lets a repository name a shared fixup registry, take a copy of the
fixups that apply to its lockfile, and layer its own fixups on top. S8a
covers a registry that is a local directory; S8b adds fetching one from git.
The choices below were approved on 2026-12-28.

## Goals

- `[fixups] registry = "file:///abs/path"` takes effect.
- `pudu vendor` copies the registry's fixups for packages in the lockfile
  into `<third_party_dir>/community-fixups/`, to be committed.
- `pudu buckify` layers the snapshot under the local fixups and reads
  nothing outside the repository.
- `vendor --check` and `buckify` detect a stale snapshot without the
  registry being present.
- `replace_community = true` in a local fixup drops the community layer for
  that package.
- `allow_local_overrides = false` takes effect.
- `pudu fixups show` prints the community layer, the local layer and the
  result.
- Fixture `08-community-fixup` covers the layering under the CI-pinned
  buck2.

## Non-goals

- Fetching a registry from git, a cache, `pudu fixups update`, the seed
  repository (S8b). `registry = "github.com/owner/repo"` stays valid
  configuration; using it is exit 4 with a message that names S8b.
- A relative `file://` path. It stays a configuration error.
- Registry versioning: a registry file with a key this pudu does not know
  is an error, as for a local file.

## Anti-goals

- `buckify` reading the registry, the network or a home-directory cache.
- A community fixup naming a Buck target in the consuming repository.
- A hand-edited snapshot going unnoticed.
- Any change to generated output for a repository with `registry = "none"`.

## Constraints

- With `registry = "none"` and no `community-fixups` directory, every
  generated file and every command's output is byte-identical to before.
- All fixup errors are reported together, exit 3, before anything is
  written. Staleness is exit 5.
- Generated files, the snapshot included, are never hand-edited.
- pudu never runs lifecycle scripts and never shells out to pnpm in product
  code.
- Fixups never apply to workspace packages.
- Docs and fixtures name no private project and no path outside the
  repository.

## Approaches

1. **Snapshot into the repository (chosen).** `vendor` copies the
   applicable community fixups into the third-party directory; `buckify`
   reads only the repository. Community overlays work as Buck sources, CI
   needs no registry, and a registry update is a reviewable diff. Costs
   committed files and a staleness check.
2. **Read the registry in place.** Less to build, nothing committed. But an
   overlay outside the repository cannot be a Buck source, `buckify --check`
   needs the registry at the same path on every machine, and with a git
   registry `buckify` would need a cache or the network.
3. **Registry as a Buck cell with build rules.** The only way a shared
   fixup could build a package, and far more to build and maintain.
   Rejected with the decision that community fixups are data only.

## Design

### Registry layout

A registry is a directory with the same layout as the local fixups:
`<registry>/fixups/<name>/fixups.toml`, a scoped package under
`fixups/@scope/name/`, and the overlay directory beside the file. A registry
directory with no `fixups` directory is an error.

### What a community fixup may hold

`omit_deps`, `bin`, `overlay`, `labels`, and `runtime_env` whose values
contain no `$(`. These are rejected, each with an
error naming the file and the key, and help saying a community fixup cannot
name a target in your repository:

- `replace_with`
- `extra_deps`
- `visibility`
- a `runtime_env` value containing `$(location …)`
- `replace_community`
- `exclude_platforms`: platform names are chosen in each repository's
  `pudu.toml`, so a shared file cannot name them. (My call; a predicate-based
  exclusion is a TECH_DEBT row.)

A symbolic link anywhere in a registry fixup directory is an error. All
other validation is the same as for a local file (unknown keys, overlay
shape, bin names, predicates), except that an `overlay` value must be a plain
relative path: a `..` or `.` component is an error naming the registry file.

### The snapshot

`pudu vendor` (not `--check`) with a `file://` registry:

1. Reads the registry and validates the fixup of every package whose name
   is a non-workspace package in the lockfile. A fixup for a package not in
   the lockfile is not read. Any error stops `vendor` with exit 3 before
   anything is written.
2. Plans and downloads as today, with the new community layer in force
   (a community `omit_deps` can change the plan).
3. Only after the downloads succeed, replaces
   `<third_party_dir>/community-fixups/` with:
   - `<name>/fixups.toml` and the overlay directories that file names, for
     each applicable package. Nothing else in the registry directory is
     copied. File modes are not kept beyond the executable bit.
   - `snapshot.toml`: the manifest, written even when no package applies
     (`index` may then still list names; `[packages]` is empty).

   A failed run leaves the previous snapshot and table in place.

The manifest:

```toml
# Generated by pudu vendor. Do not edit.
registry = "file:///abs/path"
# rev = "…"            # S8b
index = ["esbuild", "sharp"]    # every package name the registry has, sorted

[packages."sharp"]
sha256 = "…"    # over the sorted relative paths, executable bits and contents of the copied directory
```

`index` lists every package the registry has a fixup for, whether or not the
lockfile uses it, so a later lockfile change can be checked without the
registry.

With `registry = "none"`, `vendor` removes a `community-fixups` directory
if one exists. `vendor --no-network` behaves the same: a `file://` registry
is not the network.

A `file://` registry is not pinned, so a change in the registry is picked up
only by the next `pudu vendor`. This is the S8a development and test mode;
S8b's `rev` makes the check complete. The unpinned-registry warning stays,
worded for a local directory; `registry_rev` with a `file://` registry is a
configuration error, since a directory has no revisions.

### Staleness, checked without the registry

`vendor --check`, `buckify` and `buckify --check` report a stale snapshot
(exit 5, each reason on its own line, help `run pudu vendor`) when:

- `registry` is not `none` and there is no `snapshot.toml`, or the reverse;
- the manifest's `registry` (and later `rev`) differs from `pudu.toml`;
- a lockfile package named in `index` has no snapshot directory;
- a snapshot directory belongs to a package not in the lockfile, or not in
  the manifest, or `community-fixups` holds any other stray entry;
- a snapshot directory's hash differs from the manifest.

Every reason is reported, not only the first. Staleness is checked before
fixups are loaded, so a stale snapshot is exit 5 even if its content would
also be a fixup error. When the snapshot is current, `buckify` still applies
the community restrictions to it while loading. A manifest and snapshot
edited together to agree are out of scope. Nothing here reads the registry
path: `pudu.toml` validation does not check that it exists.

### Layering

For a package with both layers, the effective fields for a version and
platform are the community file's effective fields, then the local file's
merged over them with `Fields::merge`, the rule sections within one file
already follow: the list fields (`omit_deps`, `labels`, and the local-only
lists) are unioned, community entries first; `bin`, `overlay` and
`runtime_env` set by the local layer replace the community value whole; a
field the local layer does not set is kept. A local fixup therefore cannot
remove one community list entry; `replace_community` drops the layer.

- The conflict and shape checks that today run on one file run on the
  merged result. A local `replace_with` on a package whose community layer
  contributes `overlay` or `labels` is an error naming both files, with help
  to set `replace_community = true`.
- `overlay` belongs to the layer that set the winning value and resolves
  against that layer's directory (`community-fixups/<name>/…` or
  `fixups/<name>/…` in the generated `BUCK`). One overlay applies, not
  both. The effective fields therefore carry which layer the overlay came
  from, through to the emitter.
- `omit_deps`, `bin`, `labels`, `runtime_env` take
  part in pruning, tree building and conflict detection exactly as local
  fields do.
- A package with only a community fixup behaves as if that file were local.
- Warnings about an unused fixup do not arise for the snapshot (it holds
  only lockfile packages). An `omit_deps` entry naming a dependency no
  version has stays a warning, worded for the community file.

### `replace_community`

`replace_community = true` at the top level of a local fixup (not in a
section) makes pudu ignore the community layer for that package. The
snapshot still holds the community fixup. `false` is the default and may be
written. With no community fixup for the package it is a warning.
`replace_community` leaves the list of keys pudu rejects as not supported.

### `allow_local_overrides = false`

A local fixup for a package that has a snapshot directory is an error
(exit 3) naming both files; so is `replace_community`. Local fixups for other packages are
unaffected. The default stays `true`.

### `pudu fixups show <package>`

When the package has a community layer, the output starts with the layers,
then the existing per-version, per-platform result:

```
# community: third-party/js/community-fixups/sharp/fixups.toml
<the file's text as it is on disk>

# local: third-party/js/fixups/sharp/fixups.toml
<the file's text as it is on disk>

# sharp@0.33.5 on linux-x64-gnu
…
```

Paths are relative to `pudu.toml`'s directory. A layer that is absent is
omitted, so a package with only a community fixup prints that block and the
result. With `replace_community = true` the community heading reads
`# community (replaced by the local fixup): …`, its text is still printed,
and the result is the local layer alone.
With no community layer the output is unchanged from S7b.

### Fixture and CI

`tests/fixtures/buck/08-community-fixup`: a registry directory inside the
fixture, a committed snapshot, and local fixups, covering a package with
only a community fixup, one with both layers (a local field replacing a
community one and a community field surviving), one with
`replace_community = true`, and a community overlay observable from the
running app. The committed `pudu.toml` names the placeholder
`file:///pudu-fixture-registry`; nothing run in CI on the fixture reads the
registry, and `buckify` ignores the fixture's `registry/` directory. A test
copies the fixture, points `registry` at the copy's `registry/`, runs
`vendor`, and fails if the resulting snapshot differs from the committed
one in anything but the manifest's `registry` line.

CI runs, under the pinned buck2: `vendor --check`, `buckify --check`, the
app (output proves the layering), and `fixups show` against expected files.

### Docs

`pudu init`'s comment on `registry` is brought up to date.

README "Fixups" gains a community section (configuration, snapshot, what a
community fixup may hold, layering, `replace_community`,
`allow_local_overrides`). Roadmap marks S8a done. TECH_DEBT gains rows for
what is left open.

## Left to the builder

- Module layout, error type names, exact wording of messages not quoted
  above.
- How the directory hash is framed, as long as it is deterministic across
  platforms and changes when a path, an executable bit or a byte changes.
- Whether the snapshot check lives with the table check or beside it.
