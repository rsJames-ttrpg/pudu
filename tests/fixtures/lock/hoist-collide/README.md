# Hoist-collide fixture

A small pnpm workspace of public registry packages, built so that pnpm's
private hoisted directory, `node_modules/.pnpm/node_modules/`, comes out
differently under each hoisting rule the `real` fixture cannot tell apart
(see "What the hoisting oracles cannot catch" in `../real/README.md`).
`tests/hoist_collide_oracle.rs` checks pudu against it.

## Provenance

Captured with **pnpm 10.21.0** and **node v24.6.0** by `oracle/capture.sh`,
which installs the committed lockfile frozen, with `--ignore-scripts`, in a
temporary directory, pinned to linux-x64-gnu, and aborts if the lockfile
drifts. The lockfile was generated from the `package.json` files here with
`pnpm install --lockfile-only --ignore-scripts`. No lifecycle script ran.
`capture.sh` installs with its own `pnpm-workspace.yaml`, the committed one
plus `supportedArchitectures` for linux, x64 and glibc, which is why the two
differ; the lockfile-drift check covers that difference.

| file | content |
|---|---|
| `oracle/hoist.txt` | `.pnpm/node_modules/`, one `<alias>\t<store dir>/node_modules/<name>` line per entry, in the `real` fixture's format; the workspace package is written `WORKSPACE` |
| `oracle/hoist-bin.txt` | `.pnpm/node_modules/.bin/`, one `<bin name>\t<store dir>/node_modules/<name>/<path>` line per bin, read from pnpm's shell shims as `capture.sh` describes |
| `oracle/pkg-bins.txt` | each package's own `.bin/` links, one path under `.pnpm/` per line, beside the package or inside it |
| `oracle/bins.txt` | the bin map of each installed package, from its installed `package.json`; it stands in for the `packages.toml` entries `pudu vendor` would write |

Regenerate all four together, and update the versions here.

## What each package is for

The root importer's own dependencies are pre-claimed, so none of them is
hoisted; what is hoisted is their dependencies.

| rule | packages | what pnpm does | a wrong port does |
|---|---|---|---|
| the walk order fixes a node's depth | `log-symbols` (a dev dependency, so walked first), `colorspace`, `chalk` | `log-symbols → chalk@2 → ansi-styles@3` reaches `color-convert@1.9.3` first, at depth 3. `chalk@4 → ansi-styles@4` puts `color-convert@2.0.1` at depth 2, so its `color-name@1.1.4` is hoisted | shortest distance puts `color-convert@1.9.3` at depth 2 too, through `colorspace → color@3`, where it sorts first: `color-name@1.1.3` |
| sort by package directory, not snapshot key | `node-fetch@3.0.0` and `node-fetch-beta` (`npm:node-fetch@3.0.0-beta.4`) | both are depth 0. The directory `node-fetch@3.0.0-beta.4/…` sorts before `node-fetch@3.0.0/…` (`-` < `/`), so the beta's `fetch-blob@1.0.6` is hoisted | the key `node-fetch@3.0.0` sorts first: `fetch-blob@3.2.0` |
| a skipped winner hands its alias on, among direct dependencies | `packages/skipped`, whose one dependency is `has-flag: npm:fsevents@2.3.3`, optional and darwin-only | another importer's direct dependencies claim their aliases first, but a skipped one claims nothing: `has-flag@4.0.0`, through `chalk@4 → supports-color@7`, is hoisted | the skipped package keeps `has-flag`, and nothing is hoisted under it |
| the same, among a node's children | `chokidar@3.6.0` and `chokidar-previous` (`npm:chokidar@3.5.3`), with the override `chokidar@3.6.0>fsevents: 0.1.6` | both are depth 0 and `chokidar@3.5.3` sorts first, but its darwin-only `fsevents@2.3.3` is skipped: `chokidar@3.6.0`'s `fsevents@0.1.6`, a version from before `fsevents` declared `os`, is hoisted | the skipped package keeps `fsevents` |
| which hoisted package's bin wins: between non-owners, the package name that collates last | `cson-parser@4.0.9` and `cson-parser-legacy` (`npm:cson-parser@1.3.5`) | they hoist `coffeescript` and `coffee-script`, which both expose `coffee` and `cake`. pnpm links `coffeescript`'s | the other package's |
| the same: the package named like the bin wins first | `grunt-contrib-clean@2.0.1`, whose peer `grunt` pnpm installs for it | `grunt@1.6.3` and its dependency `grunt-cli@1.5.0` are both hoisted and both expose `grunt`. pnpm links `grunt`'s, the bin's owner, though `grunt-cli` sorts after it | `grunt-cli`'s, by alias or by name order |

The override is the only way found to give one alias both a skipped and an
installed candidate among packages' own dependencies: no registry package
depends on an `fsevents` version without `os`.

`packages/skipped` installs nothing on linux, so it changes nothing in the
hoisted directory but the claim it does not make. That is what lets the bin
test compare pnpm's workspace-wide `.bin` with the root importer's tree.

## What the bin oracle pins, and what it does not

pnpm 10.21.0 settles two packages with one bin name in one `.bin`
directory with `compareCommandsInConflict` (`@pnpm/link-bins`, read in the
`dist/pnpm.cjs` of the `pnpm@10.21.0` package, the source the installed
executable is built from): the package named like the bin wins; then the
package name that sorts last by `localeCompare`; then the higher version by
`semver.compare`. `src/buck/store.rs` ports it as `compare_bin_claims`, for
all three `.bin` directories it emits.

`hoist-bin.txt` pins the first two tie-breaks: `grunt` (the owner wins
though it sorts first) and `coffee`/`cake` (between non-owners, the later
name wins). It does not pin:

- the version tie-break: nothing here hoists one package under two aliases;
- an alias that sorts apart from its package's name, where the comparison
  must look at the name;
- names that collate differently from their bytes (`_` against the other
  punctuation, or uppercase), where `localeCompare` matters;
- the importer's own `.bin/`, which the oracle does not capture;
- which package wins a conflict in a package's own `.bin/`, or what each
  link there points at: `pkg-bins.txt` records names only.

Those are covered by unit tests in `src/buck/store.rs` only.

Three differences from pnpm are known, not merely unpinned:

- pnpm 10.21.0 puts a package's dependencies' bins inside the package, at
  `<dir>/node_modules/<name>/node_modules/.bin/`; pudu puts them beside it,
  at `<dir>/node_modules/.bin/`. The names are the same.
- pnpm collates package names under the process's locale; pudu uses the
  root (English) order, which a few locales reorder.
- pnpm compares the `version` in each package's manifest; pudu compares the
  lockfile's version, which for a git or tarball dependency (a URL-like
  string) or a workspace package (`file:<importer>`) is not that version.
