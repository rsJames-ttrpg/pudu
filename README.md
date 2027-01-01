# pudu

> Translate `pnpm-lock.yaml` into [Buck2](https://buck2.build/) build rules.

## What is pudu?

**Problem.** pnpm is the dependency manager JavaScript monorepos converge on — fast, strict, and correct about peer dependencies. But pnpm doesn't speak Buck. If your monorepo uses Buck2, you've had to either hand-write rules per dependency or shell out to `pnpm install` and give up hermeticity.

**Solution.** pudu reads `pnpm-lock.yaml` plus a small `pudu.toml` and emits `BUCK`, `pudu.bzl`, and `config/BUCK`. Peer-dependency instances, platform-specific `optionalDependencies`, scoped registries, and the pnpm virtual-store layout are all handled.

**Moat.** A community fixup registry, sharing its schema and `cfg()` grammar with [reindeer](https://github.com/facebookincubator/reindeer) and [muntjac](https://github.com/rsJames-ttrpg/muntjac) so fixup authors carry knowledge between all three.

pudu is the world's smallest deer. reindeer does Cargo, muntjac does uv, pudu does pnpm.

## Status

**S0–S5.6a and S7a have shipped: pudu emits BUCK for the package layer and the `node_modules` store, for several platforms, and builds against real projects.**

- **S0 — scaffolding.** `pudu init` detects a pnpm workspace, derives a platform matrix from `supportedArchitectures`, and writes `pudu.toml`, a `third-party/js/` skeleton, and a marker-delimited Node toolchain into `toolchains/BUCK`. `pudu config check` validates `pudu.toml`, in human or JSON output.
- **S1 — lockfile.** `pnpm-lock.yaml` v9 is parsed in full and turned into the instance graph, one node per snapshot key, with peer-dependency instances kept distinct.
- **S2 — platforms.** Every node is pruned per configured platform using npm's `os` / `cpu` / `libc` fields, reproducing pnpm's own matching rules.
- **S3 — vendor.** `pudu vendor` downloads the tarball for every package surviving on at least one configured platform, verifies each against the sha512 `pnpm-lock.yaml` records, inspects the archive for its bin map and install-script triggers, and writes a committed, deterministic `<third_party_dir>/packages.toml`. `pudu vendor --check` is an offline CI gate that exits 5 when the package table is stale.
- **S4 — first BUCK emitter.** `pudu buckify` reads `packages.toml` and writes `BUCK` (one `npm_package` per package), `pudu.bzl`, and `config/BUCK`. `pudu buckify --check` is an offline CI gate that exits 5 naming the first file that has drifted.
- **S5 — store layout.** One pnpm-shaped `node_modules_tree` per importer, built by a rule pudu writes, plus `node_binary` and `node_test` so `buck2 run` starts Node through it.
- **S5.5 — real projects, and arm64.** Peer-dependency instances build; packages are unpacked by pudu rather than the prelude's `http_archive`; pnpm's hoisted `.pnpm/node_modules` is reproduced; each importer gets one tree per platform behind a `select()` plus a production-only tree; `node_run` runs build steps against the build machine's tree, so an arm64 image can be built from an x86_64 machine.

- **S5.6a — workspace packages.** A package one importer depends on from the same workspace is placed in that importer's `node_modules` tree, from either lockfile form, and checked against a real pnpm install.

- **S7a — local fixups.** A `fixups.toml` per package under `<third_party_dir>/fixups/` corrects how pudu handles it: `omit_deps`, `exclude_platforms`, `bin`, `overlay`, `visibility`, `labels`, `cfg()` predicates, and `pudu fixups show`. See [Fixups](#fixups).

- **S8a — community fixups.** A shared fixup registry is copied by `pudu vendor` into `<third_party_dir>/community-fixups/`, and `pudu buckify` layers it under your own fixups. See [Community fixups](#community-fixups).

- **S8b — a GitHub fixup registry.** A registry can be a public GitHub repository, pinned to a commit; `pudu fixups update` moves the pin and shows what changed. See [Community fixups](#community-fixups).

- **S7b — fixups that bring Buck targets.** `replace_with` supplies a package from your own Buck target, `runtime_env` sets environment variables for anything Node runs with a package in its tree, and `extra_deps` keeps Buck targets built and present beside it. See [Fixups](#fixups).

- **S9a — tech-debt cleardown.** `node_binary` and `node_test` run from any directory in the project, a package's dependency bins are linked where pnpm links them, the lifecycle-script check asks only about packages some tree places, and several errors and warnings are clearer. See the [ledger](docs/superpowers/TECH_DEBT.md).

**Not yet.** `audit` and `unused` are listed in `--help` and exit with the stage that will implement them. `prefer_tarball` and a `[scripts]` section in a fixup are not supported yet, and a community registry can be a local directory or a public GitHub repository; other git hosts and private repositories are not. See the [design spec](docs/superpowers/specs/2026-08-30-pudu-design.md) and [roadmap](docs/superpowers/specs/2026-08-30-pudu-roadmap.md).

## Install

Prebuilt binaries are on the [releases page](https://github.com/rsJames-ttrpg/pudu/releases), one archive per target, each holding `pudu` and `LICENSE`:

| Target | Platform |
|---|---|
| `x86_64-unknown-linux-musl` | Linux x86_64, statically linked |
| `aarch64-unknown-linux-musl` | Linux arm64, statically linked |
| `aarch64-apple-darwin` | macOS on Apple silicon |

The Linux binaries are static, so they run in any container, distroless included. An archive's name carries no version, so download URLs differ only in the tag. A version tag `vX.Y.Z` is an immutable release. `main-latest` is a pre-release rebuilt on every push to `main`, and its binary reports `<version>+main.<commit>` from `pudu --version`. Its files are briefly absent while a new build runs, so pin a version tag for anything that must not fail.

A pinned version (set `tag` to the version you want from the releases page):

```sh
tag=v0.1.0
target=x86_64-unknown-linux-musl
curl -fsSLO "https://github.com/rsJames-ttrpg/pudu/releases/download/$tag/pudu-$target.tar.gz"
curl -fsSLO "https://github.com/rsJames-ttrpg/pudu/releases/download/$tag/SHA256SUMS"
grep "pudu-$target.tar.gz" SHA256SUMS | sha256sum -c
tar -xzf "pudu-$target.tar.gz" pudu
./pudu --version
```

The newest build of `main`:

```sh
target=x86_64-unknown-linux-musl
curl -fsSLO "https://github.com/rsJames-ttrpg/pudu/releases/download/main-latest/pudu-$target.tar.gz"
curl -fsSLO "https://github.com/rsJames-ttrpg/pudu/releases/download/main-latest/SHA256SUMS"
grep "pudu-$target.tar.gz" SHA256SUMS | sha256sum -c
tar -xzf "pudu-$target.tar.gz" pudu
```

Then move `pudu` to a directory on your `PATH`, such as `/usr/local/bin`.

`SHA256SUMS` holds one `sha256sum` line per archive, so a script or a Buck `http_archive` can pin an archive by its hash. On macOS, which has no `sha256sum`, use `shasum -a 256 -c` in its place.

From source (needs a Rust toolchain, 1.88 or newer):

```sh
cargo install --locked --git https://github.com/rsJames-ttrpg/pudu
```

## Quickstart

```sh
cd my-pnpm-repo           # contains pnpm-lock.yaml
pudu init                 # writes pudu.toml + third-party/js/ skeleton
pudu vendor               # fetch tarballs, verify integrity, write packages.toml
pudu buckify              # emit BUCK + pudu.bzl + config/BUCK
buck2 build //third-party/js/...
```

Re-run `pudu vendor && pudu buckify` whenever `pnpm-lock.yaml` changes. `pudu buckify` prints the number of `npm_package` targets it emitted. `packages.toml` can hold more rows, because a package no tree places (for example one pruned on every configured platform) gets no target.

## How it works

pudu never runs pnpm. pnpm has already done the hard part — resolution, peer-dependency disambiguation, integrity recording — and written the answer into the lockfile. pudu reimplements pnpm's *layout* rules offline:

1. **Parse** `pnpm-lock.yaml` (lockfileVersion `9.0`) — `importers`, `packages`, `snapshots`.
2. **Build the instance graph**, one node per snapshot key. pnpm encodes peer resolutions in the key itself (`react-dom@18.3.1(react@18.3.1)`), so the same package at one version can appear as several instances with different dependency sets. Each gets its own Buck target.
3. **Prune per platform** using npm's `os` / `cpu` / `libc` fields. This is the only axis of variance — pnpm resolves once, platform-independently. `esbuild` optionally depends on ~20 `@esbuild/*` packages; exactly one survives per platform.
4. **Fetch tarballs once** (`pudu vendor`) to record what the lockfile omits, into a committed `packages.toml` package table.
5. **Emit** a deterministic `BUCK`. Same inputs, byte-identical output.

### Why `pudu vendor` is mandatory

npm records integrity as `sha512-<base64>`. Buck2's `http_file` accepts `sha1` and `sha256` only. There's no path from one to the other, so pudu does a download pass and records a Buck-usable `sha256` — after verifying the lockfile's `sha512`, so the trust chain holds. That same pass picks up three other things the lockfile doesn't carry: the resolved tarball URL, the package's `bin` map, and whether it declares an install script.

The result is committed and reviewable: the exact hash your build consumes is visible in a diff.

### node_modules

pudu generates the pnpm virtual-store layout directly, as a `node_modules_tree` rule (one per importer) that takes two dicts: `copies`, which places each package's directory at its store path, and `links`, the relative symlinks between them:

```python
node_modules_tree(
    name = "root_node_modules",
    copies = {
        ".pnpm/ms@2.1.2/node_modules/ms": "//third-party/js:ms@2.1.2",
    },
    links = {
        "ms": ".pnpm/ms@2.1.2/node_modules/ms",
    },
    visibility = ["PUBLIC"],
)
```

Node's resolution algorithm then works unmodified, because the layout *is* pnpm's, including its hoisted `.pnpm/node_modules` directory, which is what lets a package import a dependency it never declared, as under pnpm. Hoisting follows pnpm's default rules and is on unless `[store] hoist = false`.

Bins are linked where pnpm links them: those of the importer's direct dependencies in `node_modules/.bin`, those of a package's own dependencies inside that package, at `.pnpm/<store dir>/node_modules/<name>/node_modules/.bin`, and those of hoisted packages in `.pnpm/node_modules/.bin`.

Each importer's public name is `<importer>_node_modules` (`root_node_modules` for the workspace root, `packages_app_node_modules` for `packages/app`), and a second target, `<importer>_node_modules_prod`, holds only what `pnpm install --prod` would install. When every platform's tree is identical (a pure-JS project) each public name is one plain target. Otherwise it is an `alias` over per-platform trees chosen by `select()` with **no default arm**: a build whose target platform matches none of the platforms in `pudu.toml` fails rather than getting another platform's tree.

Packages are fetched by `http_file` and unpacked by a small Node script pudu ships, which writes regular files only and normalises modes the way pnpm does. The prelude's `http_archive` is not used, and there is no `[root]` sub-target: a package's output is its root, and `//third-party/js:esbuild@0.23.0[bin/esbuild]` projects a declared bin. Packages are execution dependencies of the tree, so a package reached through trees is downloaded and unpacked once per execution platform, however many target platforms' trees are built; a package target built directly, or depended on by a rule of yours with a plain dep (for example through its `[bin/...]` sub-target or a `...` pattern), is unpacked again in the target configuration. Buck does the download and does not read `pudu vendor`'s cache, so a clean `buck-out` downloads again unless a remote cache is configured.

### Running your code

`node_binary` and `node_test` run first-party code against a tree (`buck2 run //packages/app:main`):

```python
load("//third-party/js:pudu.bzl", "node_binary")

node_binary(
    name = "main",
    main = "src/index.js",
    srcs = ["src/index.js", "src/greet.js"],
    node_modules = "//third-party/js:packages_app_node_modules",
    visibility = ["PUBLIC"],
)
```

The app's `node_modules` is a directory of links into the tree, so a tool that writes a new top-level entry (`node_modules/.cache`) keeps it in the app's output. A write inside a package directory still reaches the shared tree.

`buck2 run` works from any directory in the project, and the program's working directory is the one you ran it from. A copy of the launcher (`buck2 build --out`), or a symlink to it, must be run from the project root.

### Build steps with `node_run`

A bundler or type checker is a build step, not a program to run. Use `node_run`, which runs bins from the tree inside a scratch directory and returns the directory you name as `out`. This is the `BUCK` of `tests/fixtures/buck/02-platform-optional`, where esbuild is a dev dependency:

```python
load("//third-party/js:pudu.bzl", "node_run")

node_run(
    name = "bundle",
    srcs = ["src/index.js", "package.json"],
    node_modules = "//third-party/js:root_node_modules",
    steps = [["esbuild", "src/index.js", "--bundle", "--outfile=out/bundle.js"]],
    out = "out",
)
```

- Each step is a list: the first element names a bin in the tree's `.bin`, the rest are its arguments. Steps run in order in one action with no shell, and a non-zero exit fails the build. `env` adds environment variables.
- `node_modules` is an *execution* dependency, so the tools come from the tree for the machine running the build, whatever platform the result is configured for (see the next section). This relies on the project's execution platform being the build machine's: `.buckconfig` needs `[build] execution_platforms = prelude//platforms:default`, as the fixtures other than `04-musl` have (that one needs its own execution platform and default target platform; see its README). `out` must be a relative path inside the working directory (not empty, `.`, absolute, or containing `..`).
- The steps see a `node_modules` that is a directory of links into the tree. A tool that writes a new entry at the top level of `node_modules` (`node_modules/.cache`, `node_modules/.vite-temp`) writes into scratch, and the cached tree stays untouched.
- A step that writes anywhere else in the tree (under `node_modules/.bin/` or `node_modules/.pnpm/`, or inside a package directory) fails the build. The tree is shared by every target that uses it, so `node_run` compares it with a snapshot taken before the steps ran. The message begins `node_run: the steps wrote into the node_modules tree, which every target using it shares:` and ends with the line ``A tool's output belongs outside node_modules, in the directory `out` names. See "Code generators" in pudu's README.`` Entries the steps created are removed; one that cannot be removed is listed as such, and the tree is then damaged too. A file the steps modified or removed cannot be restored: the message then says the tree is damaged, and `buck2 clean` rebuilds it. Detection is after the fact, and two `node_run` actions running at once on one tree can each report the other's write.
- `PATH` for the steps is the tree's `node_modules/.bin`, then the directory of the toolchain's Node, then the `PATH` the build inherited, so a tool can start another bin, or `node`, by name. A `PATH` in `env` replaces all of that.
- A bin may be a Node script, a shell script or a native executable. A Node script (a `node` shebang, or no shebang and not a native executable) is run by the toolchain's Node and needs no execute bit; a shell script or native executable is executed directly and needs its execute bit.

### Code generators

A code generator (Prisma, GraphQL codegen) is a `node_run` step whose output goes to a path outside `node_modules`, the one `out` names. For Prisma 7 the schema names that path:

```prisma
generator client {
  provider = "prisma-client"
  output   = "../src/generated/prisma"
}
```

```python
node_run(
    name = "client",
    srcs = ["prisma/schema.prisma", "package.json"],
    node_modules = "//third-party/js:root_node_modules",
    steps = [["prisma", "generate"]],
    out = "src/generated/prisma",
)
```

The application imports the client from that path, not from `@prisma/client`. A generator that writes to a default location inside `node_modules` is not supported, because its output is either caught as a tree write (the build fails) or lands in the scratch directory and is discarded (the build succeeds and the output is lost). Prisma's legacy `prisma-client-js` generator with no `output` built without error and produced no client in the tree or in `out`. The `prisma-client` setup with an `output` path above was tried with Prisma 7.2.0, built under the CI-pinned buck2 with lifecycle scripts blocked, and the tree was untouched. It is not exercised in CI.

### Using your own Node

The generated rules take Node from one toolchain target, named by `[buck] node_toolchain` in `pudu.toml` (default `toolchains//:node`, the system-Node target `pudu init` writes). To build under a Node that Buck fetches and tracks, write a toolchain rule that returns `NodeToolchainInfo` and point the setting at it:

```python
# build/node/defs.bzl
load("@root//third-party/js:toolchains.bzl", "NodeToolchainInfo")

def _impl(ctx):
    return [DefaultInfo(), NodeToolchainInfo(node = RunInfo(args = [ctx.attrs.node]))]

hermetic_node_toolchain = rule(
    impl = _impl,
    attrs = {"node": attrs.source()},
    is_toolchain_rule = True,
)
```

```toml
# pudu.toml
[buck]
node_toolchain = "root//build/node:hermetic"
```

`root` here is the name of the cell at the repository root. `pudu init` reads it from `.buckconfig` and prints the `toolchains.bzl` load label with that name (`root` when `.buckconfig` names none); use your own cell's name in both places if it differs.

- `node` is the Node binary: a file in the repository or the output of a target that downloads one, chosen per build machine with a `select()`.
- Run `pudu buckify` after changing the setting; it is written into `pudu.bzl`.
- Keep the target outside the pudu-managed block in `toolchains/BUCK`, which `pudu init --force` rewrites.
- This is the Node that runs the build. `node_run` runs its steps under it, and so does the launcher `node_binary` writes for `buck2 run`.

To have several pudu trees share one Node toolchain, they must also share one `NodeToolchainInfo`. By default each tree loads it from its own `toolchains.bzl`, so two trees have two distinct provider types and no single toolchain target satisfies both. Name one file for all of them:

```toml
# pudu.toml, in each tree
[buck]
toolchain_bzl = "//build/node:toolchains.bzl"
```

`pudu.bzl` then loads `NodeToolchainInfo` from that label. `pudu init --toolchain-bzl <label>` records the option, writes no local `toolchains.bzl`, and leaves `toolchains/BUCK` alone: the toolchain target is yours, built on the shared provider.

### Workspace packages

In a pnpm workspace one importer can depend on another: `"lib": "workspace:*"`. pudu places that package in the depending importer's tree, as pnpm does when it injects workspace packages. For `packages/app` depending on `packages/lib`, the tree holds:

```
node_modules/
  lib -> .pnpm/lib@file+packages+lib/node_modules/lib
  .pnpm/
    lib@file+packages+lib/node_modules/
      lib/                 the package's files, copied from its Buck target
      ms -> ../../ms@2.1.3/node_modules/ms
    ms@2.1.3/node_modules/ms/
```

- The package sits in the virtual store like any other. It sees its own production and optional dependencies, and not the dependencies of `packages/app`. Its dev dependencies are not in the tree. A package reached through another is placed the same way, to any depth.
- There is one copy of each third-party package in a tree, shared by the importer and every workspace package in it. A bin the package declares in `package.json` is linked into `.bin` like any other.
- The package keeps its own tree as an importer. In `packages/app`'s `_prod` tree it appears only if `app` reaches it from a production or optional dependency.

**Where the files come from.** A workspace package's files come from a Buck target in the package's own directory, named `pkg` by default. The default label is `//<package_prefix>/<lockfile directory>/<importer>:<package_target>`, which is `//packages/lib:pkg` when `pudu.toml` and the lockfile are at the cell root. The target's default output is one directory laid out as the package would be published, with `package.json` at its top. `workspace_package` builds that directory from source files, at their paths relative to the package:

```python
# packages/lib/BUCK
load("//third-party/js:pudu.bzl", "workspace_package")

workspace_package(
    name = "pkg",
    srcs = ["package.json", "index.js", "bin/hello.js"],
    visibility = ["PUBLIC"],
)
```

Any other rule whose default output is such a directory works too, so a package can be a build result:

```python
# packages/gen/BUCK
genrule(
    name = "pkg",
    srcs = ["package.json"],
    out = "pkg",
    cmd = "mkdir -p $OUT && cp $SRCDIR/package.json $OUT/package.json && " +
          "echo 'module.exports = {};' > $OUT/index.js",
    visibility = ["PUBLIC"],
)
```

The two `[workspace]` keys in `pudu.toml` are optional. `package_target` renames the target for every package; it is a target name, so it cannot be empty or contain `/`, `:` or whitespace. `[workspace.targets]` names a full label for one importer, which a package with a different layout needs; the value must be a Buck target label (`//packages/lib:dist`, `cell//path:name`). The default label's path is normalized, so a `..` in `lockfile_path` or in an importer's path is resolved (`pudu.toml` in `tools/pudu/` with `lockfile_path = "../../pnpm-lock.yaml"` still gives `//packages/lib:pkg`). A package whose path is absolute or climbs above the cell root has no default label: `buckify` fails with `pudu::buckify::workspace_package_outside_cell` unless `[workspace.targets]` names its target:

```toml
[workspace]
package_target = "pkg"

[workspace.targets]
"packages/lib" = "//packages/lib:dist"
```

pudu cannot check that the target exists. If it does not, Buck reports an unknown target when it builds the tree. A `[workspace.targets]` key that names no importer is an error from `pudu buckify`.

**What pudu reads from the source.** `pudu buckify` reads each package's source `package.json` for `name`, `bin` and `peerDependencies`. A missing or invalid file, or a malformed `bin`, is an error that names the file. If the target is a build result that writes its own `package.json`, keep it in step with the source one: the source file is the one pudu trusts, and `pudu buckify --check` notices a change to it. If the package's target is itself built with a tree that contains the consumer, Buck reports a dependency cycle.

**Two lockfile forms.** pnpm writes a dependency between importers either as `link:../lib` or, with `injectWorkspacePackages: true`, as `file:packages/lib(...)`, a package of its own. pudu supports both, and a lockfile that mixes them: pnpm's default `dedupeInjectedDeps` writes `link:` again where injecting would change nothing, so setting `injectWorkspacePackages: true` alone does not always give the injected form. The injected form is exact, because the lockfile already describes the tree. For `link:`, pudu builds the same package itself. Each peer the package declares in `peerDependencies` is linked to what the package finds by looking up from where it is linked, as pnpm resolves a peer: the copy the linking package has (its own dependency, or its own resolved peer), and past a linking package that has none, up to the importer's own dependency of that name. With nothing found, the package's own production or optional dependency of that name stands.

Three things can go wrong, and `buckify` reports each:

- The package's own, different version of a peer would still be in the tree: `pudu::workspace::peer_disagreement`, and nothing is written.
- The package is linked from several places that provide different versions of a peer: `pudu::workspace::peer_providers_disagree`, and nothing is written. pnpm would place the package once per version; pudu places it once per tree.
- Nothing provides the peer: `warning: importer <importer>: workspace package <package> declares peer <name>, which nothing in this tree provides; it gets no link`. The tree is still written. A peer marked optional in `peerDependenciesMeta` is not reported.

For the two errors, either make the versions agree, or set `injectWorkspacePackages: true` and run `pnpm install` again.

A `link:` to a directory that is not an importer in the lockfile is left out of the tree, and `buckify` warns.

### Several lockfiles in one Buck cell

`pudu.toml` does not have to sit at the cell root. A repository with a lockfile in `apps/web/` and another in `apps/admin/` runs pudu once in each directory, and needs no Buck cell per lockfile:

```toml
# apps/web/pudu.toml
[buck]
package_prefix = "apps/web"   # path from the cell root to this file's directory
```

- Every label pudu emits becomes `//apps/web/third-party/js:…`: the `load` at the top of the generated `BUCK`, the package labels inside each tree, and the platform settings a split tree selects on. Your own `BUCK` files name the tree the same way, e.g. `//apps/web/third-party/js:root_node_modules`.
- Files are written where they always were, relative to `pudu.toml`.
- Leave the option out and pudu works it out: the cell root is the nearest directory, from `pudu.toml` upward, that holds a `.buckconfig`. With none in sight the prefix is empty. Set `package_prefix = ""` to say "this directory is the cell root" regardless.
- `pudu init` in such a directory records the prefix it found and puts the Node toolchain block in the cell root's `toolchains/BUCK`.
- The examples in this README are written for a `pudu.toml` at the cell root; below it, put the prefix in front of `third-party/js` in each label.

### Building for another architecture

A tree is chosen by the target platform, and a build step has to run on the build machine, so an arm64 build on an x86_64 machine needs both at once. Declare a platform target over the same prelude constraints pudu selects on, and point a `configured_alias` at it. From `tests/fixtures/buck/02-platform-optional`:

```python
# platforms/BUCK
platform(
    name = "linux-arm64",
    constraint_values = [
        "prelude//cpu/constraints:arm64",
        "prelude//os/constraints:linux",
    ],
    visibility = ["PUBLIC"],
)
```

```python
# BUCK
configured_alias(
    name = "bundle-arm64",
    actual = ":bundle",
    platform = "//platforms:linux-arm64",
)

configured_alias(
    name = "prod-tree-arm64",
    actual = "//third-party/js:root_node_modules_prod",
    platform = "//platforms:linux-arm64",
)
```

`buck2 build //:prod-tree-arm64` builds the arm64 production tree on any host; `//:bundle-arm64` runs the x86_64 esbuild on an x86_64 machine to produce the same JavaScript. For ordinary host builds no flag is needed, provided `.buckconfig` names a default target platform: `[parser] target_platform_detector_spec = target:root//...->prelude//platforms:default` (next to `[build] execution_platforms = prelude//platforms:default`, as the fixtures other than `04-musl` have). That platform carries the host's `os` and `cpu`, which is what each tree's `select()` tests; without it a build has no configured target platform and the no-default `select()` fails.

The default platform carries no libc (`abi`) constraint. If the platforms in `pudu.toml` declare `libc` and their trees differ, the build needs a target platform that also carries the matching `prelude//abi/constraints:...` value (pass `--target-platforms`, or use a `configured_alias` as above). That fixes the target-configured tree only: `node_run` resolves its tree for the execution platform, which must also carry constraints matching one arm, so it needs a project-defined execution platform with the host's `os`, `cpu` and the matching `abi` constraint named in `[build] execution_platforms` in place of `prelude//platforms:default`, which carries no `abi` value (TD-S5.5-15). Two platforms in `pudu.toml` that pudu cannot tell apart in `select()` are rejected by `pudu config check`.

For a glibc build machine, the execution platform and the line that names it look like this (the full working setup is `tests/fixtures/buck/04-musl`):

```python
# platforms/BUCK
load("@prelude//platforms:defs.bzl", "execution_platform", "host_configuration")

config_setting(
    name = "linux-gnu",
    constraint_values = [
        "prelude//abi/constraints:gnu",
        "prelude//os/constraints:linux",
    ],
)

execution_platform(
    name = "host-gnu",
    cpu_configuration = host_configuration.cpu,
    os_configuration = ":linux-gnu",
    use_windows_path_separators = False,
    visibility = ["PUBLIC"],
)
```

```ini
# .buckconfig
[build]
execution_platforms = root//platforms:host-gnu
```

pnpm run against the public registry records no `libc` for the gnu and musl variants of a package, so with such a lockfile a glibc and a musl platform share one tree holding both variants, and need none of this wiring. The split by libc arises only when the lockfile carries `libc`, as it does when a registry serves full package metadata.

### Platforms

npm's three platform fields map 1:1 onto constraint settings that already ship in the Buck2 prelude:

| npm field | Prelude constraint |
|---|---|
| `os` | `prelude//os/constraints:os` |
| `cpu` | `prelude//cpu/constraints:cpu` |
| `libc` | `prelude//abi/constraints:abi` |

So pudu selects on the prelude's own constraints and generates the `config_setting` targets that combine them — no invented constraint universe, no wiring file, nothing to paste into your root `PACKAGE`.

Because `prelude//platforms:default` already sets `os` and `cpu` from the host, a glibc-only configuration needs **no platform wiring** for host builds, as long as `.buckconfig` makes that the default target platform (`[parser] target_platform_detector_spec = target:root//...->prelude//platforms:default`, as the fixtures other than `04-musl` have). The `abi` constraint is emitted only when it's actually discriminating — when you've configured two platforms differing solely by libc, i.e. you actually want Alpine.

## Configuration

```toml
lockfile_path   = "pnpm-lock.yaml"
third_party_dir = "third-party/js"

[platforms.linux-x64-gnu]
os   = "linux"
cpu  = "x64"
libc = "glibc"

[platforms.darwin-arm64]
os  = "darwin"
cpu = "arm64"

[registry]
default  = "https://registry.npmjs.org"
"@myorg" = "https://npm.mycorp.example"

[fixups]
registry              = "none"
# registry = "file:///abs/path/to/registry"  # a directory of shared fixups, snapshotted by `pudu vendor`
allow_local_overrides = true                  # false: a local fixup for a package with a community one is an error

[scripts]
allow = []      # packages whose lifecycle scripts are acknowledged (not run); buckify fails for any other script package a tree places

[store]
hoist = true    # pnpm's .pnpm/node_modules; false emits no hoisted directory

[buck]
node_toolchain = "toolchains//:node"            # the Node every generated rule runs under
# package_prefix = "apps/web"                   # cell root -> this directory; detected when absent
# toolchain_bzl  = "//build/node:toolchains.bzl"  # shared NodeToolchainInfo; default: this tree's own

[workspace]
package_target = "pkg"                          # name of the target that provides each workspace package's files

[workspace.targets]
# "packages/lib" = "//packages/lib:dist"        # full label for one importer
```

## Lifecycle scripts

pudu never runs `preinstall`, `install` or `postinstall` scripts, the same stance pnpm 10 takes: running them means arbitrary package code executing in every build, usually reaching the network, which forfeits the hermeticity you buckified for.

`pudu buckify` goes further and fails when a package that some tree places has a lifecycle script and is not named in `[scripts] allow`. The rule is pnpm's requires-build rule: a non-empty `preinstall`, `install` or `postinstall` script, a `binding.gyp` at the package root, or anything under `.hooks/`. Only packages that some tree places on some configured platform are checked: one kept out of every tree by platform, `omit_deps` or `replace_with` needs no entry. For one such package, `esbuild@0.23.0`, it prints:

```
error: 1 package has a lifecycle script and is not in `[scripts] allow`:

  esbuild@0.23.0

  pudu never runs lifecycle scripts. Most native packages get their binary
  from a platform optionalDependency (@esbuild/linux-x64, @img/sharp-linux-x64),
  which pudu installs, so the script is not needed.

  Check each package, then acknowledge them in pudu.toml:

  [scripts]
  allow = ["esbuild"]

  If a package really needs its script, build it with your own Buck target
  and set `replace_with` in its fixup: see `pudu fixups show <package>`.
```

The exit code is 3. Check each package, then paste the `allow` line into `pudu.toml`. The entry is a package name and covers every version of it. A listed package is emitted as usual with its script not run; `pudu buckify -v` lists them. An entry that matches no placed package with a script produces a warning, so a stale entry does not stay behind.

If you are upgrading from a version without this gate, run `pudu buckify` once and list the packages it names.

In practice most packages need nothing: esbuild, `@swc/core`, sharp, rollup, lightningcss, and Prisma all ship prebuilt per-platform packages via `optionalDependencies`, which pudu handles natively. A package that genuinely needs a build step is built with your own Buck target and supplied with `replace_with` (see [Fixups](#fixups)); pudu does not run the script.

## Fixups

A fixup is a small file that corrects how pudu handles one package. It lives beside your `pudu.toml`, under the third-party directory:

```
third-party/js/fixups/semver/fixups.toml
third-party/js/fixups/@jridgewell/gen-mapping/fixups.toml
third-party/js/fixups/@jridgewell/gen-mapping/overlay/pudu-marker.js
```

One file per package name covers every version of it. `pudu vendor`, `pudu buckify` and `pudu fixups show` read them; no fixup directory means output identical to a run without the feature.

```toml
# third-party/js/fixups/some-package/fixups.toml, every field in one file
omit_deps  = ["some-dep"]                     # drop this dependency edge
overlay    = "overlay"                        # a directory beside this file, copied over the package
bin        = { some-tool = "bin/run.js" }     # replaces the bin map
visibility = ["//packages/..."]               # replaces ["PUBLIC"] on the package target
labels     = ["team:web"]                     # set as `labels` on the package target
# exclude_platforms = ["darwin-arm64"]        # platform names from pudu.toml
runtime_env = { SOME_LIB = "$(location //third-party/c:lib)" }  # env for Node runs with this package
extra_deps  = ["//third-party/c:lib"]         # Buck targets kept built and present beside it
# replace_with = "//third-party/some-package:built"  # supply the package from a target (see below)

['cfg(target_os = "macos")']
omit_deps = ["another-dep"]                   # only on macOS
```

Top-level keys always apply; a table named `cfg(<predicate>)` applies when its predicate holds. List fields from every matching section are joined; `bin`, `overlay`, `replace_with` and `runtime_env` from a later section replace an earlier one (`runtime_env` the whole table).

| field | effect |
|---|---|
| `omit_deps` | The dependency edge is removed from that platform's trees: no sibling link, and a dependency reachable no other way is left out of the tree (not copied, not hoisted). It stays in `packages.toml`. A dependency another package still needs stays, and may still be hoisted. A name the package has no dependency for gives a warning. |
| `exclude_platforms` | The package does not survive the prune on the named platforms, as if its `os` and `cpu` did not admit them. Excluded on every platform, it leaves `packages.toml`. A name that is not a platform in `pudu.toml` is an error. |
| `bin` | Replaces the package's bin map in the target and in the `.bin` links of the trees. `packages.toml` is unchanged. Each path is normalised (`./cli/run.js` becomes `cli/run.js`) and must stay inside the package: an absolute path, or one that `..` takes out of the package, is an error. A name must be one Buck can address: letters, digits, `.`, `+`, `-`, `_`. |
| `overlay` | A directory beside `fixups.toml`, mirroring the package root, whose files are written over the unpacked package. Files are mode 0644, or 0755 when a declared bin. It may not contain symlinks or files named `BUCK`, `TARGETS`, `BUCK.v2` or `TARGETS.v2`, and may not be the fixup's own directory. pudu does not re-read an overlaid `package.json`. |
| `visibility` | Replaces `["PUBLIC"]` on the package target. Each entry is `PUBLIC` or a Buck target pattern, and the list must not be empty: remove the key to keep the default. The generated trees are in the same Buck package and are unaffected. |
| `labels` | Set as `labels` on the package target, for `buck2 uquery 'attrfilter(labels, ...)'`. |
| `replace_with` | One Buck label. The package is supplied by that target instead of its registry tarball; see [Replacing a package](#replacing-a-package). |
| `runtime_env` | A table of environment variables for Node processes whose tree holds the package; see [Environment and extra targets](#environment-and-extra-targets). |
| `extra_deps` | A list of Buck labels that are built, and present, whenever Node runs with a tree holding the package. They are not copied into `node_modules`. Lists from every matching section are joined, and a tree takes the sorted union over its packages. |

### Predicates

`version = "<requirement>"` uses cargo's syntax, such as `>=0.33, <1`. A version that is not semver matches nothing, and a pre-release version matches only a requirement that names a pre-release. The platform predicates use reindeer's vocabulary, mapped from a platform in `pudu.toml`:

| predicate | value | platform with |
|---|---|---|
| `target_os` | `linux`, `macos`, `windows` | `os` = `linux`, `darwin`, `win32` |
| `target_arch` | `x86_64`, `aarch64` | `cpu` = `x64`, `arm64` |
| `target_env` | `gnu`, `musl` | `libc` = `glibc`, `musl` |

A platform with no `libc` matches no `target_env`. `all(...)`, `any(...)` and `not(...)` combine predicates; `all()` is true and `any()` is false.

### What may vary by platform

A package version is one Buck target shared by every platform, so `bin`, `overlay`, `visibility`, `labels` and `replace_with` may not appear in a section whose predicate mentions a `target_*` key. They may use `version`. `omit_deps`, `exclude_platforms`, `runtime_env` and `extra_deps` may appear anywhere. A replacement that differs by platform is one target that uses `select()` itself.

### Replacing a package

`replace_with = "//some/dir:target"` makes that Buck target supply the package, for a package that needs a build step, a native library or a patched source tree. The target's default output must be a directory that is the package root, with `package.json` at its top: a `genrule` with `out = "pkg"`, or the generated `workspace_package` rule. In every tree that holds the package, its store directory is filled from that output, the way a [workspace package](#workspace-packages) is.

```toml
# third-party/js/fixups/@jridgewell/resolve-uri/fixups.toml
replace_with = "//replacements:resolve-uri"
```

What the package loses:

- It is not downloaded: `pudu vendor` skips it, and `packages.toml` has no row for it. Run `pudu vendor` again after adding the key to drop the old row.
- It has no `npm_package` target, and the lifecycle-script check does not see it. Its lifecycle script is never run; the replacement is your build.
- Its bins come only from the fixup's `bin`; with none it has no bins. pudu does not read the target's `package.json` (a `bin` there is ignored).
- It cannot be combined with `overlay`, `visibility` or `labels`, which describe the generated target that no longer exists, and it cannot vary by platform (see above). `replace_deps` is an error that names `replace_with`.

What it keeps: its dependency links come from the lockfile as before, `omit_deps` and `exclude_platforms` apply, and `runtime_env` and `extra_deps` work. The label is a dependency in the target configuration, so a platform-dependent build result needs a `select()` in the target.

The label is written as given into the generated `BUCK` under the third-party directory, so `//x:y` resolves from that file's cell root (not from `pudu.toml`'s directory when `[buck] package_prefix` is used), and the target must be visible to the third-party package.

The fixture's `resolve-uri` replacement is a `genrule` in `tests/fixtures/buck/07-local-fixup/replacements/BUCK`; the app loads it and prints a marker that only the replacement has.

### Environment and extra targets

```toml
# third-party/js/fixups/semver/fixups.toml
runtime_env = { PUDU_PROBE_FILE = "$(location //replacements:probe.txt)" }
extra_deps = ["//replacements:probe.txt"]
```

- `runtime_env` is collected per tree from the packages placed in it on that platform. Two packages giving one name different values in one tree is an error from `pudu buckify` naming the tree, the variable, both packages and both values; equal values are fine. Names must match `[A-Za-z_][A-Za-z0-9_]*` and values may not contain control characters. A `$(` in a value must open `$(location <label>)` closed by `)`; anything else (`$(whoami)`, an unterminated macro) is an error, while a bare `$` is plain text. `runtime_env` cannot set `PATH` (the tree's `.bin` directory and the toolchain's Node are put on it for you), and a value may not contain the reserved text `%PUDU_ROOT%`.
- Precedence: `node_binary` and `node_test` set a variable only if the process environment does not already have it (a variable that is set but empty counts as set). `node_run` sets it for every step unless the target's own `env` names it, and the target's `env` wins.
- A value may hold `$(location //some:target)`, which Buck resolves to that target's output path. The variable holds an absolute path under all three rules, so it does not depend on the directory the program runs in.
- The labels in `extra_deps` and `$(location …)` are written as given into the generated `BUCK` under the third-party directory, like `replace_with`: `//x:y` resolves from that file's cell root, not from `pudu.toml`'s directory when `[buck] package_prefix` is used, and those targets must be visible to the third-party package.
- `extra_deps` are built and present whenever Node runs with a tree that holds the package: they are inputs of `node_binary`, `node_test` and `node_run`. They are not copied into `node_modules`.

### Seeing the result

`pudu fixups show <package>` prints the effective fixup for each version of the package as TOML, one block per platform when they differ:

The [fixture](tests/fixtures/buck/07-local-fixup)'s gen-mapping fixup, which drops one extra link on macOS:

```
$ pudu fixups show @jridgewell/gen-mapping
# @jridgewell/gen-mapping@0.3.5 on darwin-arm64
omit_deps = ["@jridgewell/set-array", "@jridgewell/sourcemap-codec"]
bin = { gen-mapping-probe = "probe.js" }
overlay = "overlay"

# @jridgewell/gen-mapping@0.3.5 on linux-x64-gnu
omit_deps = ["@jridgewell/set-array"]
bin = { gen-mapping-probe = "probe.js" }
overlay = "overlay"
```

With no fixup file it prints `# no fixup for <package>`. A package the lockfile does not have is an error.

### Strictness

A key pudu does not act on is an error (exit 3), never silently ignored, and every fixup error is reported together before anything is written. `prefer_tarball` and `[scripts]` are not supported yet and are rejected by name, and `replace_deps` is an error that points at `replace_with`. A fixup directory with no `fixups.toml`, a `fixups.toml` in the wrong place, or one for a package the lockfile does not have gives a warning. Fixups never apply to workspace packages. The fixture [`07-local-fixup`](tests/fixtures/buck/07-local-fixup) builds and runs every field under Buck2 in CI, including a replaced package, a `runtime_env` that locates an `extra_deps` file, and a `node_run` step that sees it.

### Community fixups

Fixups for well-known packages need not be rewritten in every repository. `[fixups] registry` names a shared fixup registry: a directory laid out like your own fixups (`<registry>/fixups/<name>/fixups.toml`, a scoped package under `fixups/@scope/name/`, and the overlay directory beside the file).

```toml
[fixups]
registry = "file:///abs/path/to/registry"   # an absolute path; "none" (the default) turns the layer off
```

`pudu vendor` reads the registry and copies the fixups for the packages in your lockfile into `<third_party_dir>/community-fixups/`, with a `snapshot.toml` that records the registry and a hash of each copied directory. **Commit `community-fixups/`**, with `packages.toml`. A registry change is then a reviewable diff, and CI needs no registry: `pudu buckify` never reads the registry, the network or a cache outside the repository, and a community overlay is an ordinary Buck source under `community-fixups/`. `pudu vendor --check`, `buckify` and `buckify --check` fail with exit 5 when the snapshot is stale (the registry setting changed, a lockfile package's fixup is missing, a directory was edited or added by hand), and `pudu vendor` repairs it. Never edit the snapshot by hand. `registry = "none"` makes `pudu vendor` remove it. If your checkout rewrites line endings (`core.autocrlf`), add `third-party/js/community-fixups/** -text` to the `.gitattributes` at the repository root, with the path your `third_party_dir` has there, so the snapshot's bytes, which its hashes cover, stay as `pudu vendor` wrote them.

A `file://` registry is a local directory that each `pudu vendor` reads again, so a change in it is picked up by the next `pudu vendor`; the committed snapshot is what `buckify` uses, and `pudu config check` warns about it. `registry_rev` applies to a GitHub registry only: with a `file://` registry it is a configuration error. A relative `file://` path is a configuration error.

**A GitHub registry.** `registry = "github.com/owner/repo"` names a public GitHub repository whose `fixups/` directory is laid out as above. It is pinned to a commit, which must be written as 40 lowercase hex characters (a tag or branch can move, and cannot be checked offline):

```toml
[fixups]
registry     = "github.com/owner/repo"
registry_rev = "0123456789abcdef0123456789abcdef01234567"
```

`pudu fixups update` writes the pin. It resolves a revision (`--rev <branch, tag or commit>`; the default branch if omitted) to a commit, runs the whole of `pudu vendor` at it, prints what changed in the snapshot, and then, only if all of that succeeded, writes `registry_rev` in `pudu.toml`, leaving the rest of the file as it was. It does not change anything when the pin is already that commit and the snapshot is current, and a fixup at the new commit that does not validate leaves `pudu.toml` and the snapshot as they were. The output lists the packages added, changed (with their files) and removed in the snapshot, and the registry's number of fixups before and after; `git diff` then shows the lines. Until a registry is pinned, `pudu vendor`, `buckify` and their `--check` forms exit 3 and name `pudu fixups update`; `pudu config check` warns.

`pudu vendor` downloads the pinned commit once, as a tarball from GitHub over HTTPS, and keeps its `fixups/` directory in a cache (`PUDU_CACHE_DIR`, else `pudu` under the operating system's cache directory); a later run reads the cache. Only `pudu vendor` and `pudu fixups update` use the network or the cache. `buckify`, `buckify --check`, `vendor --check`, `fixups show` and `config check` read the repository only; a snapshot taken at a different commit from the pin makes `buckify`, `buckify --check` and `vendor --check` exit 5. `fixups show` warns on stderr that the snapshot is stale and still succeeds; `config check` does not check. With `--no-network`, both commands work when the commit is cached and fail, naming the commit and the cache directory, when it is not; `fixups update --no-network` also needs `--rev` to be a full commit hash, since nothing else can be resolved. The registry must be public: pudu sends no credentials, and GitHub's unauthenticated rate limit applies. The archive has no checksum, so the trust is in TLS to GitHub and the commit hash in the URL, and the review is of the snapshot diff.

**What a community fixup may hold.** `omit_deps`, `bin`, `overlay`, `labels`, and `runtime_env` values with no `$(...)`, in sections as in a local file. A shared file cannot name a target or a platform of your repository, so these are errors, each naming the file and the key: `replace_with`, `extra_deps`, `visibility`, a `runtime_env` value with `$(location ...)`, `replace_community`, `exclude_platforms`. A symbolic link anywhere in a registry fixup directory is an error.

**Layering.** For a package with both, the local fixup is merged over the community one:

- List fields (`omit_deps`, `labels`) are unioned, community entries first. A local fixup cannot remove one community entry.
- `bin`, `overlay` and `runtime_env` set locally replace the community value whole. A field the local file does not set keeps the community value.
- One overlay applies, not both; it resolves against the directory of the layer that set it.
- A local `replace_with` on a package whose community fixup sets `overlay` or `labels` is an error; set `replace_community = true`.

`replace_community = true` at the top of a local fixup (not in a section) drops the community layer for that package: only your own fixup applies. The snapshot still holds the community file. It is a warning when there is no community fixup to drop. `[fixups] allow_local_overrides = false` makes any local fixup for a package that has a community one an error (exit 3), `replace_community` included.

`pudu fixups show <package>` prints each layer's file, then the result:

```
$ pudu fixups show @jridgewell/gen-mapping
# community: third-party/js/community-fixups/@jridgewell/gen-mapping/fixups.toml
...
# local: third-party/js/fixups/@jridgewell/gen-mapping/fixups.toml
...
# @jridgewell/gen-mapping@0.3.5
omit_deps = ["@jridgewell/set-array"]
bin = { local-probe = "probe.js" }
overlay = "overlay"
labels = ["community", "local"]
```

With `replace_community = true` the community heading reads `# community (replaced by the local fixup): ...` and the result is the local layer alone. The fixture [`08-community-fixup`](tests/fixtures/buck/08-community-fixup) has a package with only a community fixup, one with both layers and one with `replace_community`; CI builds it under Buck2, runs the app, and checks the snapshot with `vendor --check` without the registry.

## Scope

**Supported:** pnpm lockfile v9 (pnpm 9 and 10), Linux x64/arm64 on glibc, with musl trees split from glibc when the lockfile records `libc` (the x64 musl tree is built in CI by cross-configuration from a glibc runner; no musl host is run), macOS arm64 (built and run under buck2 in CI), workspaces (one tree per importer, with the workspace packages it depends on placed in it), peer-dependency instances, scoped registries.

**Not in v1:** Windows; npm/yarn/bun lockfiles; running lifecycle scripts; bundling, TypeScript compilation, or test-runner rules (pudu emits dependency targets, it is not `rules_js`); Bazel output.

## Contributing

Issues and PRs welcome. See [`docs/superpowers/specs/`](docs/superpowers/specs/) for the design specs and [`docs/superpowers/TECH_DEBT.md`](docs/superpowers/TECH_DEBT.md) for the open ledger.

## License

MIT — see [LICENSE](LICENSE).
