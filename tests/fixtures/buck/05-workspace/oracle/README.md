# Workspace oracle

What a real pnpm install builds for this fixture's workspace when workspace
packages are injected, used by `tests/workspace_oracle.rs` to check the trees
pudu builds (spec §7 of the S5.6a workspaces design).

## Files

| file | what it is |
|---|---|
| `capture.sh` | regenerates the three files below |
| `pnpm-lock.injected.yaml` | the fixture's lockfile in the injected form: the same `package.json` files resolved with `injectWorkspacePackages: true` and `dedupeInjectedDeps: false` |
| `install-linux-x64.txt` | the `node_modules` of a real `pnpm install --frozen-lockfile` of that lockfile, pinned to linux/x64/glibc |
| `install-prod-linux-x64.txt` | the same with `--prod` |

The line format of the two listings is described at the top of `capture.sh`.
`linux-x64` is the fixture's one platform in `pudu.toml`.

## Provenance

Captured on 2026-12-26 with **pnpm 10.21.0** and node v24.6.0. Every
dependency is a public npm package. Installs ran with `--ignore-scripts`, so
no lifecycle script ran. The script fails unless pnpm is 10.21.0, unless pnpm
re-resolves the committed link-form `../pnpm-lock.yaml` byte for byte, and if
either install changes the injected lockfile.

The injected lockfile has the same registry packages, at the same versions
and integrity, as the link-form one; it adds only the `file:` entries for
`lib` and `ws-util` and the `injectWorkspacePackages` setting.

Why `dedupeInjectedDeps: false`: with pnpm's default, an injected workspace
package whose dependencies resolve exactly as they do for its own importer is
recorded as a `link:` again. Every workspace dependency in this fixture is
like that, so `injectWorkspacePackages: true` alone leaves the lockfile in the
link form apart from the setting itself, and there would be nothing to
compare.

## Regenerating

```sh
./tests/fixtures/buck/05-workspace/oracle/capture.sh
```

It works in a temporary directory (`$TMPDIR`), keeps pnpm's store and cache
there too, needs network access to the npm registry, and writes the three
files here only once every step has passed. Regenerate whenever the
fixture's `package.json` files or `pnpm-lock.yaml` change, and update the
versions above. A different pnpm version is refused, not silently recorded.
