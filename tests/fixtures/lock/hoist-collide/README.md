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

| file | content |
|---|---|
| `oracle/hoist.txt` | `.pnpm/node_modules/`, one `<alias>\t<store dir>/node_modules/<name>` line per entry, in the `real` fixture's format; the workspace package is written `WORKSPACE` |
| `oracle/hoist-bin.txt` | `.pnpm/node_modules/.bin/`, one `<bin name>\t<store dir>/node_modules/<name>/<path>` line per bin, read from pnpm's shell shims as `capture.sh` describes |
| `oracle/bins.txt` | the bin map of each installed package, from its installed `package.json`; it stands in for the `packages.toml` entries `pudu vendor` would write |

Regenerate all three together, and update the versions here.

## What each package is for

The root importer's own dependencies are pre-claimed, so none of them is
hoisted; what is hoisted is their dependencies.

| rule | packages | what pnpm does | a wrong port does |
|---|---|---|---|
| the walk order fixes a node's depth | `log-symbols` (a dev dependency, so walked first), `colorspace`, `chalk` | `log-symbols → chalk@2 → ansi-styles@3` reaches `color-convert@1.9.3` first, at depth 3. `chalk@4 → ansi-styles@4` puts `color-convert@2.0.1` at depth 2, so its `color-name@1.1.4` is hoisted | shortest distance puts `color-convert@1.9.3` at depth 2 too, through `colorspace → color@3`, where it sorts first: `color-name@1.1.3` |
| sort by package directory, not snapshot key | `node-fetch@3.0.0` and `node-fetch-beta` (`npm:node-fetch@3.0.0-beta.4`) | both are depth 0. The directory `node-fetch@3.0.0-beta.4/…` sorts before `node-fetch@3.0.0/…` (`-` < `/`), so the beta's `fetch-blob@1.0.6` is hoisted | the key `node-fetch@3.0.0` sorts first: `fetch-blob@3.2.0` |
| a skipped winner hands its alias on, among direct dependencies | `packages/skipped`, whose one dependency is `has-flag: npm:fsevents@2.3.3`, optional and darwin-only | another importer's direct dependencies claim their aliases first, but a skipped one claims nothing: `has-flag@4.0.0`, through `chalk@4 → supports-color@7`, is hoisted | the skipped package keeps `has-flag`, and nothing is hoisted under it |
| the same, among a node's children | `chokidar@3.6.0` and `chokidar-previous` (`npm:chokidar@3.5.3`), with the override `chokidar@3.6.0>fsevents: 0.1.6` | both are depth 0 and `chokidar@3.5.3` sorts first, but its darwin-only `fsevents@2.3.3` is skipped: `chokidar@3.6.0`'s `fsevents@0.1.6`, a version from before `fsevents` declared `os`, is hoisted | the skipped package keeps `fsevents` |
| which hoisted package's bin wins | `cson-parser@4.0.9` and `cson-parser-legacy` (`npm:cson-parser@1.3.5`) | they hoist `coffeescript` and `coffee-script`, which both expose `coffee` and `cake`. pnpm links `coffeescript`'s | the other package's |

The override is the only way found to give one alias both a skipped and an
installed candidate among packages' own dependencies: no registry package
depends on an `fsevents` version without `os`.

`packages/skipped` installs nothing on linux, so it changes nothing in the
hoisted directory but the claim it does not make. That is what lets the bin
test compare pnpm's workspace-wide `.bin` with the root importer's tree.

## What this fixture does not cover

For two hoisted packages that expose the same bin, pnpm's `@pnpm/link-bins`
(read in its 1000.3.8 source, not in the copy bundled with pnpm 10.21.0)
prefers the one whose name is the bin's name, then the package name that
sorts last by `localeCompare`, then the higher version. Pudu links the bin of
the alias that sorts last. The two agree here, where neither package owns the
bin and each is hoisted under its own name, but nothing here has a package
that owns the bin and sorts first, an alias that sorts apart from its
package's name, or one package hoisted under two aliases.
