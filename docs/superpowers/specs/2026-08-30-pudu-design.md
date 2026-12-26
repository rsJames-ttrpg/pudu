# Pudu Design

**Status:** draft v1 (2026-08-30)
**Author:** Jack Mayo
**One-liner:** Pudu is `reindeer` for JavaScript — it translates a `pnpm-lock.yaml` into Buck2 build rules so a Buck monorepo can consume npm packages without running `pnpm install` at build time.

Named for the world's smallest deer, continuing the line: reindeer (Cargo) → muntjac (uv) → pudu (pnpm).

---

## 1. Goals & non-goals

### Goals

- **Sharp scope: `pnpm-lock.yaml → BUCK`.** Only pnpm is supported as the resolver, and only lockfile version `9.0` (pnpm 9 and 10). We do not accept `package-lock.json`, `yarn.lock`, `bun.lock`, or a bare `package.json`. The sharpness is the feature: assuming pnpm lets us trust the lockfile format, the resolver's output, the peer-dependency resolutions it already computed, and the on-disk layout it implies.
- **Solve esbuild on day one.** The credible v1 launch surface is: typescript, esbuild, express, zod, vitest, and `@swc/core` working end-to-end on `linux-x64-gnu` and `darwin-arm64`. Platform-specific `optionalDependencies` are where JavaScript hides its native-code problem; a tool that only handles pure-JS packages is a toy.
- **Fixups as data.** A community `pudu-fixups/` registry, layered with per-repo local overrides, using the same schema shape and `cfg()` grammar as reindeer and muntjac. Cross-pollination between the three tools' contributors is an explicit design goal.
- **Ship in public early.** Repo open from day one. Pivot signal: no PR activity on `pudu-fixups` 90 days post-launch ⇒ rethink.

### Non-goals (v1, explicitly)

- **Windows.** Buck2-on-Windows is immature. Clean v2 deliverable.
- **npm / yarn / bun lockfiles.** pnpm-only. Migration path: `pnpm import`.
- **Running lifecycle scripts at build time.** `preinstall`/`install`/`postinstall` are blocked. A package declaring one errors with a precise message and a fixup escape hatch. See §6. This matches pnpm 10's own default (scripts blocked unless allowlisted via `onlyBuiltDependencies`), so it is not a surprising stance to a pnpm user.
- **Bundling, TypeScript compilation, test runners.** Pudu emits dependency targets and a thin way to run Node. It is not `rules_js`. A `ts_library` or `esbuild_bundle` rule is a different project.
- **The Metro / React Native `js_bundle` bridge.** Prelude's `js_library` and `js_bundle` exist but are source-transform oriented and require a user-supplied worker. Emitting `JsLibraryInfo` adapters is captured in §12, not committed.
- **Bazel output.** Module structure leaves room for a future emitter under `src/bazel/`; no commitment.
- **`link:` / `file:` dependencies pointing outside the workspace.** Workspace-internal `link:` deps are workspace members and handled; escaping the repo root is rejected.

---

## 2. Architecture overview

Pudu is a **thin, offline reimplementation of pnpm's layout rules**, not a wrapper around pnpm. Unlike muntjac (which shells out to `uv` twice), pudu never invokes pnpm. pnpm has already done the hard part — resolution, peer-dependency disambiguation, and integrity recording — and written the answer into `pnpm-lock.yaml`. Pudu:

1. parses `pnpm-lock.yaml`,
2. builds the resolved graph, one instance per snapshot key (§5),
3. prunes `optionalDependencies` per platform using npm's `os` / `cpu` / `libc` fields,
4. fetches each tarball once to record what the lockfile omits (§4),
5. applies the layered fixup graph,
6. emits a deterministic, byte-stable `BUCK` plus a `pudu.bzl` helper.

Implemented as a single Rust crate with `src/lib.rs` + `src/main.rs` split for internal modularity. No public library API commitment in v1.

External crates pinned in `Cargo.toml` **today** (the S0 set): `anyhow`/`thiserror`, `clap`, `miette`, `pathdiff`, `serde`, `serde_json`, `serde_norway` (maintained `serde_yaml` fork; `serde_yaml` itself is unmaintained), `tempfile`, `toml`, `url` — plus dev-dependencies `assert_cmd` and `insta`.

The rest of the toolkit is chosen but **deferred to the stage that needs it**, so a first-time contributor does not compile rustls and gix to run a TOML parser. The mapping (ledger row TD-S0-21 is the authority): `nodejs-semver` → S1/S2 version handling; `reqwest`, `sha2`, `base64`, `tar`, `flate2` → S3 tarball fetching, with `httpmock` for its tests; `toml_edit` → S4, format-preserving `pudu.toml` rewriting; `glob`/`walkdir` → S7 local fixup discovery; `gix` and `dirs` → S8b's git fixup registry and its cache.

---

## 3. User-facing layout

### Canonical pnpm workspace

```
repo/
├── package.json                # workspace root
├── pnpm-workspace.yaml         # declares packages/*
├── pnpm-lock.yaml              # one resolved lockfile, source of truth for pudu
├── pudu.toml                   # platforms, registries, fixup registry pin
├── packages/
│   ├── server/
│   │   ├── package.json        # workspace member — an "importer" in the lockfile
│   │   └── BUCK                # hand-written: node_binary deps = [":node_modules"]
│   └── cli/
└── third-party/js/
    ├── BUCK                    # generated; do not edit
    ├── pudu.bzl                # generated helper macros
    ├── packages.toml           # generated; committed (see §4)
    ├── config/BUCK             # generated config_setting targets
    ├── fixups/                 # local fixup overrides
    │   └── sharp/fixups.toml
    └── vendor/                 # only in vendor mode (v2)
```

### Workspaces are importers, not trees

One `pnpm-lock.yaml` already describes every workspace member under its `importers:` key. Pudu emits **one `node_modules_tree` target per importer**, all sharing a single package store. muntjac's multi-tree escape hatch (its S11) exists for *multiple lockfiles*; pnpm workspaces make that unnecessary for the common case, so multi-lockfile support is deferred to v2 (§12).

### `pudu.toml`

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
"@myorg" = "https://npm.mycorp.example"      # scope-specific override

[fixups]
registry              = "none"                # or "github.com/<user>/pudu-fixups"
registry_rev          = "<git-sha-or-tag>"
allow_local_overrides = true

[scripts]
allow = []                                    # lifecycle-script allowlist; empty = block all

[store]
hoist = true                                  # emit pnpm's .pnpm/node_modules (default)

[buck]
file_name      = "BUCK"
node_toolchain = "toolchains//:node"          # the Node every generated rule runs under
package_prefix = "apps/web"                   # optional: path from the Buck cell root to this file's directory
toolchain_bzl  = "//build/node:toolchains.bzl"  # optional: where pudu.bzl loads NodeToolchainInfo from

[workspace]
package_target = "pkg"                        # optional: name of the target that provides each workspace package's files

[workspace.targets]
"packages/lib" = "//packages/lib:dist"        # optional: full label for one importer
```

`package_prefix` lets `pudu.toml` sit below the cell root, so a repository with several lockfiles needs no cell per lockfile: every emitted label is `//<package_prefix>/<third_party_dir>:…`, while files are still written relative to `pudu.toml`. When the key is absent the cell root is taken to be the nearest directory at or above `pudu.toml` holding a `.buckconfig` (no prefix if there is none); an explicit value, the empty string included, wins. It obeys the same rules as `third_party_dir`: relative, normalized, no `.` or `..`.

`toolchain_bzl` exists because each generated tree otherwise loads `NodeToolchainInfo` from its own `toolchains.bzl`, giving two trees two distinct provider types that no single toolchain target can satisfy. With it set, `pudu.bzl` loads the provider from that label, and `pudu init --toolchain-bzl` writes neither a local `toolchains.bzl` nor a block in `toolchains/BUCK`.

A workspace package's files come from a Buck target whose default output is the package directory, `package.json` at its top. By default that is `//<importer directory>:pkg`, under the same prefix and lockfile directory as every other label; `package_target` renames the target for every importer and `[workspace.targets]` names a full label for one. A value that is not a Buck label is a config error. A `[workspace.targets]` key that names no importer in the lockfile is reported by `pudu buckify`. The default label's path is normalized as a whole, so a `..` in the lockfile's directory or an importer path is resolved; a path that is absolute or climbs above the cell root has no default label and needs an entry.

pnpm records a dependency between importers in one of two forms. In the **link form** the root reads `version: link:../lib`. With `injectWorkspacePackages: true` pnpm may instead record the package as `file:packages/lib(<peers>)`, a snapshot of its own with a `directory` resolution that names an importer; its default `dedupeInjectedDeps` writes `link:` again when injecting would change nothing, so one lockfile can hold both. pudu treats the injected snapshot as an ordinary node whose files come from the workspace target. For a `link:` it builds the same node itself, per consuming importer, linking each peer the package declares to what it finds by looking up from where it is linked (the linking package's copy, and so on up to the importer's), and refusing the tree when its own, different version of a peer would still be reachable or when two linking packages provide different versions. Details are in the [S5.6a spec](./2026-12-26-pudu-s5.6a-workspaces-design.md).

Platform entries carry **two duties**: the `os` / `cpu` / `libc` values are matched literally against the corresponding npm `packages:` fields to prune optional dependencies (§5), and they are translated into Buck constraint labels to generate `config_setting` targets (§7). Both duties are served by one derived mapping — there is no string-keyed join between config and emitted Buck, which is the failure mode discussed in §7.

---

## 4. `pudu vendor` and the package table

This is pudu's largest departure from muntjac, and it is forced by a hard constraint.

**The constraint.** npm records integrity as `sha512-<base64>`. Buck2's `http_archive` and `http_file` accept `sha1` and `sha256` only (`prelude/http_archive/http_archive.bzl` passes exactly those to `ctx.actions.download_file`). There is no path from the lockfile's hash to a hash Buck can verify.

**The resolution.** `pudu vendor` performs one download pass and writes a committed package table at `<third_party_dir>/packages.toml`. The pass resolves four things the lockfile cannot supply:

| Recorded | Why `pnpm-lock.yaml` can't supply it |
|---|---|
| `sha256`, `size` | Buck cannot verify sha512. The lockfile's sha512 **is** verified during this download, so the trust chain is unbroken: pnpm's hash gates what gets hashed into packages.toml. |
| `url` | Lockfile v9 stores integrity only for registry packages. The URL is derived from name + version + the `[registry]` config, and must be recorded because scope overrides can change it. |
| `bin` map | Lives in the tarball's `package.json`. Needed to build `node_modules/.bin/` symlinks. The lockfile's `hasBin: true` is only a flag. |
| `hasInstallScript` | Lockfile v9 does not carry a `requiresBuild` field (v5/v6 did). The §6 script gate needs the real `package.json`. |

**Consequences.**

- `pudu vendor` is **mandatory** before `pudu buckify`, unlike muntjac where `vendor` is a convenience. `buckify` errors precisely when `packages.toml` is missing or stale for any package.
- `packages.toml` is committed. This is a security improvement over trusting a transitively-derived URL: the sha256 actually consumed by the build is auditable in review, and a registry that changes a tarball's bytes fails the build rather than silently succeeding.
- `pudu vendor --check` is the CI gate for "did someone forget to re-run pudu?"

**Format** (deterministic, sorted by key):

```toml
# @generated by pudu. Do not edit by hand.
version = 1

["esbuild@0.23.0"]
url    = "https://registry.npmjs.org/esbuild/-/esbuild-0.23.0.tgz"
sha512 = "sha512-1lvV17H2bMYda/WaFb2jLPeHU3zml2k4/yagNMG8Q/YtfMjCwEUZa2eXXMgZTVSL5q1n4H7sQ0X6CdJDqqeCFA=="
sha256 = "a5b1e5a25c1a2e0f36b3a55a3d0a5cba8a0f2c9c9f6b3f0c8dd0a5c8f8c1b7a3"
size   = 89341
bin    = { esbuild = "bin/esbuild" }
has_install_script = true
```

Keyed on `name@version` (not the snapshot key) because a tarball has no peer dependencies — the same tarball serves every peer instance, and downloads are never duplicated.

---

## 5. Pipeline

`pudu buckify` flow:

```
Input: pnpm-lock.yaml + pudu.toml + packages.toml + fixups/ + registry cache
   ↓
1. Parse pnpm-lock.yaml → importers, packages, snapshots
   ↓
2. Build instance graph — one node per snapshot key
   ↓
3. Platform pruning — filter optionalDependencies by os/cpu/libc
   ↓
4. Resolve tarballs from packages.toml (error if stale)
   ↓
5. Script gate — reject packages with install scripts unless allowlisted
   ↓
6. Fixup application — community ⊕ local, cfg sections evaluated
   ↓
7. BUCK emitter — stable ordering, normalized formatting
```

### Lockfile shape (v9)

```yaml
lockfileVersion: '9.0'
importers:
  packages/server:
    dependencies:
      express: { specifier: ^4.19.2, version: 4.19.2 }
packages:
  express@4.19.2:
    resolution: { integrity: sha512-... }
    engines: { node: '>= 0.10.0' }
  '@esbuild/linux-x64@0.23.0':
    resolution: { integrity: sha512-... }
    cpu: [x64]
    os: [linux]
snapshots:
  express@4.19.2:
    dependencies:
      accepts: 1.3.8
  esbuild@0.23.0:
    optionalDependencies:
      '@esbuild/linux-x64': 0.23.0
      '@esbuild/darwin-arm64': 0.23.0
  'react-dom@18.3.1(react@18.3.1)':
    dependencies:
      react: 18.3.1
```

`packages:` carries version-level metadata (integrity, `engines`, `os`, `cpu`, `libc`, `hasBin`, `deprecated`, `peerDependencies`). `snapshots:` carries the resolved dep edges, keyed by **snapshot key**.

### Peer-dependency instances

pnpm v9 snapshot keys encode peer resolutions in parentheses: `react-dom@18.3.1(react@18.3.1)`. The same `package@version` may appear as several instances with different dep sets. There is no Python or Cargo analog — muntjac and reindeer both key on `(name, version)`.

**Design: one Buck target per snapshot key.** Tarball targets stay keyed on `name@version`, so nothing is downloaded twice; only the dep wiring differs per instance.

Target-name mangling is a **direct port of pnpm's own `depPathToFilename`**
(`@pnpm/dependency-path`), not an invented scheme. Generated Buck target names
are therefore byte-identical to the directory names in a real
`node_modules/.pnpm/`, so a target name can be pasted straight into `ls` there.

In outline: escape `\ / : * ? " < > | #` to `+`; flatten peer parens to `_`;
and if the result exceeds 120 characters — or contains any uppercase, which
guards case-insensitive filesystems — truncate to 87 characters and append
`_` plus the first 32 hex of its sha256. Short peer sets stay fully readable
(`vite@7.3.1_terser@5.46.0`); long ones keep a readable stem and a hash tail.

Peers are **not** sorted: pnpm hashes the lockfile's own order, and re-sorting
would make every hashed name diverge from the real store. Determinism comes
from the lockfile being deterministic. Two distinct keys mangling to one
target name is a hard error naming both.

A reimplementation was verified against real virtual stores — 1363 directory
names reproduced exactly, including 32 of 32 hashed long names (see the
[v9 field survey](../research/2026-08-31-pnpm-lock-v9-field-survey.md)).

Peer suffixes nest to arbitrary depth
(`eslint-plugin-svelte@3.14.0(eslint@9.39.2(jiti@2.6.1))(svelte@5.49.1)`), so
the grammar is recursive and must be parsed with paren-depth tracking. Full
grammar, the npm-alias edge rule, and the exact naming algorithm:
[S1 spec](2026-08-31-pudu-s1-lockfile-design.md).

### Platform pruning

A dependency edge is dropped for a platform when the depended-on package's `packages:` entry declares an `os`, `cpu`, or `libc` list that excludes it. npm's fields support negation (`os: ["!win32"]`), which pudu honours.

This is the **only** axis of variance. pnpm resolves once, platform-independently; muntjac's second axis (`python_version`) has no analog, because a Node version does not fork resolution. So the matrix is platform alone.

`esbuild@0.23.0` optionally depends on ~20 `@esbuild/*` packages. On `linux-x64-gnu`, pudu keeps `@esbuild/linux-x64` and drops the rest. That pruning is what makes the launch surface work.

### Invariants

- **Determinism.** Same inputs ⇒ byte-identical output. Sort order is lexicographic by snapshot key, then platform.
- **Precise errors.** A failure names the exact `(package, version, platform)` tuple and points at `pudu fixups show <package>` as the next action.
- **Pudu never runs pnpm.** No shellout. The lockfile is the contract.
- **Tarball trust chains through sha512.** The sha256 in `packages.toml` is only ever written after the lockfile's sha512 verified.

---

## 6. Lifecycle scripts

Packages declaring `preinstall`, `install`, or `postinstall` are **blocked by default**. Running them would mean arbitrary package code executing inside every Buck build, usually reaching the network (node-gyp fetching headers, `prebuild-install` fetching binaries) — which forfeits hermeticity, the entire point of buckifying.

The modern ecosystem largely routes around this already: esbuild, `@swc/core`, sharp, rollup, lightningcss, and Prisma all ship prebuilt per-platform packages selected via `optionalDependencies` and `os`/`cpu` fields. Pudu handles those natively, so the launch surface runs zero scripts.

When a package genuinely needs one:

```
error: sharp 0.33.5 declares an `install` script and is not allowlisted.

  Most native packages resolve via platform optionalDependencies
  (@img/sharp-linux-x64), which pudu handles natively.

  If this one genuinely needs a build step, add a fixup at
  third-party/js/fixups/sharp/fixups.toml — see `pudu fixups show sharp`
  for the current community fixup, or use `replace_deps` to point at a
  hand-rolled Buck target.
```

`[scripts] allow = ["..."]` in `pudu.toml` acknowledges a package without running its script (the package is emitted as-is, script ignored) — the common case where the script is an optional telemetry or fallback-build step the prebuilt binary makes unnecessary. Actually *executing* a script inside a Buck rule is a v2 surface; the `[scripts]` fixup block in §8 reserves the schema.

---

## 7. Platform model and Buck configuration

Pudu selects on **the prelude's own constraint settings**, and generates the `config_setting` targets that combine them. It does not invent a constraint universe and does not generate any wiring file.

### Why this differs from muntjac

muntjac generates a parallel `constraint_setting(name = "platform")` with one value per named platform, plus a `wiring.bzl` exporting `MUNTJAC_HOST_MODIFIERS` that the user must load into their root `PACKAGE` and pass to `set_cfg_modifiers`. It needs that indirection because manylinux version baselines and macOS deployment targets are **not expressible** as prelude constraints — there is no `manylinux` constraint setting, so muntjac had to mint an axis and hand-wire the mapping back to `prelude//os` + `prelude//cpu`.

Pudu has no such forcing function. npm's three platform fields map 1:1 onto constraint settings that already ship in the prelude:

| npm field | Prelude constraint setting | Values available |
|---|---|---|
| `os` | `prelude//os/constraints:os` | linux, macos, windows, android, iphoneos, … |
| `cpu` | `prelude//cpu/constraints:cpu` | x86_64, x86_32, arm64, arm64_32, arm32, … |
| `libc` | `prelude//abi/constraints:abi` | gnu, musl, msvc |

### What is generated

`third-party/js/config/BUCK`:

```python
##
## @generated by pudu
## Do not edit by hand.
##

config_setting(
    name = "linux-x64-gnu",
    constraint_values = [
        "prelude//cpu/constraints:x86_64",
        "prelude//os/constraints:linux",
    ],
    visibility = ["PUBLIC"],
)
config_setting(
    name = "darwin-arm64",
    constraint_values = [
        "prelude//cpu/constraints:arm64",
        "prelude//os/constraints:macos",
    ],
    visibility = ["PUBLIC"],
)
```

### The abi constraint is conditional

`prelude//platforms:default` derives its configuration from `host_info()` and sets **only cpu and os** (`prelude/platforms/defs.bzl`: `_host_cpu_configuration`, `_host_os_configuration`). Nothing sets an abi constraint by default.

So pudu emits the abi constraint **only when it is discriminating** — that is, only when two configured platforms share an `os` and `cpu` but differ in `libc`. A glibc-only configuration, which is the overwhelmingly common case, therefore needs **zero user wiring**: os and cpu come free from the default platform, and the generated `config_setting`s match out of the box.

When a user does configure both `linux-x64-gnu` and `linux-x64-musl`, both `config_setting`s gain their abi constraint and `pudu init` prints the one-time instruction for establishing it (a custom target platform, or `--modifier prelude//abi/constraints:musl`). Boilerplate is proportional to a feature the user explicitly asked for, rather than mandatory for everyone.

### Escape hatch

Monorepos with their own constraint universe override the generated labels:

```toml
[platforms.corp-linux]
os  = "linux"
cpu = "x64"
constraints = ["ovr_config//os:linux", "ovr_config//cpu:x86_64"]
```

`os` / `cpu` still drive npm field matching; `constraints` replaces only the emitted `constraint_values`.

### What we deliberately avoid

reindeer takes a different route: `[platform.<name>]` blocks hold cfg predicates, the emitted BUCK carries a `platform = {"linux-x86_64": dict(deps = [...])}` dictionary, and the mapping from Buck labels to those name strings lives in the **prelude** (`DEFAULT_REINDEER_PLATFORMS` in `prelude/rust/cargo_package.bzl`), overridable via `set_reindeer_platforms`. The platform name is an opaque string joining two files that never validate each other.

That has a documented failure mode: [reindeer#50](https://github.com/facebookincubator/reindeer/issues/50) — a config declaring `[platform.macos]` while the prelude's select produced `"macos-arm64"`. The dict key matched nothing, the dependency silently vanished, and the build failed on a missing crate. It was closed without adding validation.

Because pudu generates both `config/BUCK` and `pudu.bzl`, the select keys are real Buck labels checked by Buck itself. That class of drift is structurally impossible.

---

## 8. BUCK output shape

Two principles, inherited from muntjac:

1. **One semver-stable alias per package.** Users write `//third-party/js:express`, not `express-4.19.2`.
2. **Selects at the alias level, not inside package rules.** Package targets carry no `select()`; platform variance lives in one tree per platform and an alias over them (below).

### Generated `BUCK` (illustrative)

```python
##
## @generated by pudu
## Do not edit by hand.
##

load("//third-party/js:pudu.bzl", "node_modules_tree", "npm_package")

npm_package(
    name   = "esbuild@0.23.0",
    url    = "https://registry.npmjs.org/esbuild/-/esbuild-0.23.0.tgz",
    sha256 = "1ba7823555e8960f2f2fac0b6656840f8de88c2237c00cb666229a887dc81fa7",
    size   = 30531,
    bin    = {"esbuild": "bin/esbuild"},
)

# ... one node_modules_tree per distinct platform tree, then the public name:
alias(
    name = "root_node_modules",
    actual = select({
        "//third-party/js/config:linux-arm64": ":root_node_modules--linux-arm64",
        "//third-party/js/config:linux-x64": ":root_node_modules--linux-x64",
    }),
    visibility = ["PUBLIC"],
)
```

### Generated `pudu.bzl`

Five macros and rules: `npm_package`, `node_modules_tree`, `node_binary`, `node_test` and `node_run`.

`npm_package` is a download plus an extraction. It is **not** an `http_archive`: the prelude's fixed `tar` command trusts the modes recorded in the archive (`pngjs@7.0.0` records its directories without an execute bit, and the prelude's `tar` either fails on it or leaves the result unreadable), and its `strip_prefix` is interpolated unquoted into a shell while an archive's top-level name is third-party text (`@types/node` unpacks to `node v22.20`). So the tarball is fetched by `http_file`, which checks `sha256` and `size_bytes`, and an embedded `extract.cjs`, run by the node toolchain, unpacks it the way pnpm does: regular files only, the first path component dropped by position whatever it is called, modes normalised.

```python
def npm_package(name, url, sha256, size, bin = {}, visibility = None):
    http_file(name = name + ".tgz", urls = [url], sha256 = sha256, size_bytes = size)
    _npm_package_dir(name = name, archive = ":" + name + ".tgz", bin = bin, ...)
```

The output of `<name>` is a directory that **is the package root**. There is no `[root]` sub-target; the only sub-targets are `[bin/<name>]`, projections of a declared bin out of that directory. The `root` field `packages.toml` records is no longer read by the emitter (removing it from the table is a format bump with no payoff; filed as debt).

A package target carries **no dependency attribute and no `select()`**. Dependency
edges are not wired target-to-target at all: pudu consumes the instance graph at
emit time and expresses the entire dependency structure as *paths in the store
layout* (below). A package is just its extracted tarball. Package targets are keyed on `name@version`; a tree's `copies` map a store path **per instance** (`.pnpm/<mangled snapshot key>/node_modules/<name>`) to that package's one archive. That is what makes the
peer-instance explosion cheap — instances differ only in where they appear in a
tree, never in the artifact they point at.

The store layout is a **rule pudu writes**, not a composition of prelude
primitives. An earlier revision of this section claimed it "needs no custom
rule at all" and gave a `filegroup(copy = False)` whose `srcs` dict mapped
store paths to package targets. Node does not resolve through that layout.
`filegroup(copy = False)` calls `ctx.actions.symlinked_dir`, so every store
leaf is a symlink to its extraction directory; Node resolves `node_modules`
symlinks to their real paths, which land outside the tree, and sibling lookup
escapes with `Cannot find module`. `copy = True` fails oppositely, flattening
the symlink pnpm's isolation depends on. The real pnpm shape — real
directories at `.pnpm/<key>/node_modules/<pkg>`, relative symlinks within the
tree — needs both from a single action, which no `filegroup` mode provides.
Refuted in the S4 design §1.4 and re-measured in the S5 design §1.1–§1.2
before any of it was implemented.

The rule as shipped (S5) takes two flat dicts and builds the tree in one
action:

```python
node_modules_tree = rule(
    impl = _node_modules_tree_impl,
    attrs = {
        # store path -> the package target whose directory is materialized there
        "copies": attrs.dict(attrs.string(), attrs.dep(), default = {}),
        # store path -> a tree-relative symlink target
        "links": attrs.dict(attrs.string(), attrs.string(), default = {}),
        "_node_toolchain": attrs.toolchain_dep(default = "toolchains//:node"),
    },
)
```

`_node_modules_tree_impl` declares one `dir = True` output, writes the two
dicts through `ctx.actions.write_json(..., with_inputs = True)`, and runs a
Node builder over that manifest. Entries in `copies` are **hardlinked** —
pnpm's own strategy, which makes a tree cost O(entries) rather than O(bytes)
— with a copy fallback for a cross-filesystem buck-out. Entries in `links`
become real relative symlinks inside the output, which buck2 preserves
verbatim.

Two properties follow from the manifest, and both are deliberate. No package
name, archive root or bin path is ever interpolated into a command line, so
the unquoted-third-party-text hazard that ruled out `strip_prefix` cannot
arise here by construction. And because a hardlinked entry shares an inode
with buck2's extraction output, **nothing may ever write into a built tree**
— which is also why `node_binary` copies first-party sources rather than
hardlinking them.

The `links` values are relative, and their `../` depth is computed from each
link's own path rather than being a constant: a scoped package occupies two
path segments and so sits one directory deeper. A wrong depth, a missing
hidden input and a pruned-away target all yield a dangling symlink, and a
dangling symlink **builds clean** — which is why the CI gate is `buck2 run`,
not `buck2 build`. See the S5 design §1.3 and §3.1.

Platform variance lives here and nowhere else, since pruning changes *which* store paths exist, and it resolves at the alias level so nothing depends on `select()` working inside a dict-valued attribute. For each importer `buckify` builds one tree per configured platform from that platform's pruned view, and platforms whose trees come out identical share a target. If every platform yields the same tree (a pure-JS project) the tree is emitted directly under the public name `<importer>_node_modules`, with no alias and no `select()`. Otherwise each distinct tree is a concrete `<importer>_node_modules--<platform>` target, named after the first platform (in key order) that produces it, and the public name is an `alias` whose `actual` is a `select()` from each platform's `config/` `config_setting` to its tree. There is **no default arm**: a build whose target platform matches none of the configured platforms fails in buck2's own words rather than receiving some other platform's tree.

Ordinary host builds need no flag when the project's `.buckconfig` sets `[parser] target_platform_detector_spec = target:root//...->prelude//platforms:default` (as the fixtures do): that default target platform carries the host's `os` and `cpu`. Without that line a build has no configured target platform and the no-default `select()` fails. It carries no libc (`abi`) constraint: where the platforms in `pudu.toml` declare `libc` and the trees differ, the build needs a target platform that carries the matching abi constraint (`--target-platforms`, or a `configured_alias`).

Each importer also gets `<importer>_node_modules_prod`, built the same way from the production and optional roots only, which is what a `pnpm install --prod` produces; hoisting is planned over that smaller root set. The full tree keeps all three root kinds. Two platforms whose emitted constraint labels are identical would be two `select()` arms buck2 cannot choose between, so config validation rejects them, for `config check` and `buckify` alike. `emit` renders an `npm_package` only for packages some tree places; `packages.toml` still holds everything `vendor` fetched, so `packages.toml` can hold more rows than `BUCK` has `npm_package` targets; the count `buckify` prints is the number of targets emitted.

### Hoisting

pnpm resolves an undeclared import from inside a package (`@vite-pwa/sveltekit` importing `workbox-build`) through `node_modules/.pnpm/node_modules/`, which holds a link per hoisted name. Pudu emits the same directory. `hoist_plan` in `src/buck/store.rs` is a port of pnpm 10.21.0's `getHoistedDependencies` and its graph walker, a pure function of the lockfile and the platform's installed set: walk breadth-first from the importers' direct dependencies, sort the walked nodes by depth and then by package directory, and let each node's children claim their lowercased alias if no one has, with the importer's own root link names pre-claimed so direct dependencies are never hoisted (pnpm pre-claims only the root importer's; pudu pre-claims the importer being planned). A package the platform skips claims nothing, so the runner-up gets the alias. The links are named by alias and point at the target's real store directory, and hoisted bins are linked at `.pnpm/node_modules/.bin/`.

pnpm's code is not reused in the product (it would put a Node process inside `pudu buckify`); it is the **test oracle**. `tests/fixtures/lock/real/oracle/capture.sh` records the real `.pnpm/node_modules` listing for every captured platform, full and `--prod`, and a test asserts the plan reproduces each exactly. Several ordering rules the oracle cannot tell apart are pinned by unit tests instead. It is switched by `[store] hoist` in `pudu.toml`, default on. Pnpm hoists once across a workspace; pudu plans per importer, which is identical for a single importer and not yet checked against pnpm for the others (TD-S5.5-01). `public-hoist-pattern` is not modelled.

`node_binary` and `node_test` are thin rules over that tree: a second action
builds an app directory of copied first-party sources plus a single
`node_modules` symlink into the tree, and a generated launcher script execs
the toolchain's Node on the main module inside it. The tree is reached
through a symlink that leaves the app output — an edge buck2 does not track
structurally — so both rules must carry the tree in `RunInfo`'s hidden set
and in `DefaultInfo`'s `other_outputs` or it is never materialized. `node_test`
additionally reports itself through `ExternalRunnerTestInfo`.

### `node_run`

Build steps (a bundler, a type checker) run through `node_run`, not a hand-written `genrule`. A genrule that symlinks the tree in consumes it in the *target* configuration, so a build for arm64 hands the bundler arm64 native binaries it cannot run, and it lets the tool write into a cached, hardlinked artifact.

```python
node_run(
    name = "bundle",
    srcs = ["src/index.js", "package.json"],
    node_modules = "//third-party/js:root_node_modules",
    steps = [["esbuild", "src/index.js", "--bundle", "--outfile=out/bundle.js"]],
    out = "out",
)
```

`node_modules` is an `attrs.exec_dep`: the tree's alias resolves for the machine running the action, so under a `configured_alias` to arm64 the step still runs the build machine's tools. This relies on the project's execution platform being the build machine's (`[build] execution_platforms = prelude//platforms:default` in `.buckconfig`, beside the `target_platform_detector_spec` line above). The execution platform must carry constraints matching one arm of the tree's `select()`; where `pudu.toml`'s platforms declare `libc` and the trees differ, that includes an `abi` constraint, which the prelude's default does not carry, so the project needs its own execution platform (TD-S5.5-15). The steps run in order in one action inside a scratch directory holding `srcs` at their package-relative paths and a `node_modules` that is a real directory of links to the tree's top-level entries; each step names a bin in `.bin` and is run by the toolchain's Node on that bin's script with no shell. `out` is copied from the scratch directory to the action's output. A tool that writes a new top-level entry of `node_modules` (`.cache`, `.vite-temp`) writes into scratch, but `.bin` and `.pnpm` are linked whole, so a write under either, or inside a package directory, still reaches the shared tree (TD-S5.5-06). `out` must be a relative path inside the working directory. `node_binary` and `node_test` keep a single `node_modules` symlink.

### Toolchain

`pudu init` writes a `system_node_toolchain` into the user's `toolchains/BUCK`, providing `NodeToolchainInfo { node: RunInfo }`. The prelude has no Node toolchain (Python has `system_python_toolchain`; JS has nothing), so pudu supplies one. It lives in the user's repo, so it can be swapped for a hermetic Node without a pudu release.

### First-party consumer (hand-written)

```python
# packages/server/BUCK
load("//third-party/js:pudu.bzl", "node_binary")

node_binary(
    name = "server",
    main = "src/index.js",
    node_modules = "//third-party/js:server_node_modules",
)
```

---

## 9. Fixup schema & the moat

### File layout

```
third-party/js/fixups/          # local (per-repo)
├── sharp/fixups.toml
└── prisma/fixups.toml

pudu-fixups/                    # community registry, separate repo
├── README.md
├── CONTRIBUTING.md
└── packages/
    ├── sharp/fixups.toml
    └── ...
```

### Schema (v1)

```toml
# All top-level keys optional. Apply to all versions × all platforms by default.

# --- Dep overrides ---
extra_deps   = ["//third-party/c:libvips"]
omit_deps    = ["node-gyp"]
replace_deps = { esbuild = "//company/esbuild:esbuild" }

# --- Tarball selection / patching ---
prefer_tarball    = "https://npm.mycorp.example/..."
exclude_platforms = ["linux-x64-musl"]
overlay           = "overlay/"          # dir mirroring the package root

# --- Metadata corrections ---
bin        = { tsc = "bin/tsc.js" }     # override a broken/missing bin map
visibility = ["//some/path/..."]
labels     = ["security-sensitive"]

# --- Runtime env ---
runtime_env = { SHARP_IGNORE_GLOBAL_LIBVIPS = "1" }

# --- Script build (v2 surface; schema is v1) ---
[scripts]
run          = "install"
build_env    = { npm_config_build_from_source = "true" }
build_deps   = ["//third-party/c:libvips"]
extra_native_libs = ["//third-party/c:libjpeg"]

# --- Per-version sections ---
['cfg(version = ">=0.33")']
omit_deps = ["node-addon-api"]

# --- Per-platform sections ---
['cfg(target_os = "linux")']
extra_deps = ["//third-party/c:libvips"]

['cfg(all(target_os = "linux", target_env = "musl"))']
extra_deps = ["//third-party/c:libvips-static"]
```

### Layering rules (community ⊕ local)

Identical to muntjac's, deliberately:

1. **Load order:** community first, local second. Local overrides.
2. **List-valued fields merge:** `extra_deps`, `omit_deps`, `labels`, `exclude_platforms`, `build_deps` → community ∪ local, deduped, community-first order.
3. **Scalar/dict-valued fields replace:** `overlay`, `prefer_tarball`, `bin`, `replace_deps`, `runtime_env`, `[scripts]` subkeys, `visibility` → local wins if set.
4. **Cfg sections evaluate independently** from both layers, applied community → local with the same merge rule.
5. **Escape hatch:** top-level `replace_community = true` in a local fixup disables the community fixup entirely.

### Cfg predicate grammar

Same expression language as reindeer and muntjac: `version = "…"`, `target_os = "…"`, `target_arch = "…"`, `target_env = "…"`, plus `all(...)`, `any(...)`, `not(...)`.

Note the deliberate impedance mismatch: predicates use reindeer's vocabulary (`target_os = "macos"`, `target_env = "musl"`) while `pudu.toml` platforms use npm's (`os = "darwin"`, `libc = "musl"`). Pudu maps between them. Keeping reindeer's vocabulary in fixups is worth the translation cost because fixup authors are the population we most want shared across the three tools.

### Registry pinning & updates

- `pudu.toml` carries `registry_rev = "<git-sha-or-tag>"`. Lockfile-style; no implicit follow-main.
- `pudu fixups update` bumps to `main` (or `--rev <X>`), prints a structured diff, updates the pin.
- Cache at `~/.cache/pudu/fixups/<sha>/`. Content-addressed; multiple revs coexist.
- **Air-gapped:** `registry = "none"` uses only local. `registry = "file:///path"` for a vendored copy.

---

## 10. Rust module layout

```
src/
├── main.rs                 # CLI entrypoint
├── lib.rs                  # internal re-exports
├── cli/
│   ├── mod.rs  init.rs  vendor.rs  buckify.rs
│   ├── audit.rs  fixups.rs  unused.rs
├── config.rs               # pudu.toml parsing
├── lock/
│   ├── mod.rs
│   ├── parser.rs           # pnpm-lock.yaml → typed
│   ├── snapshot_key.rs     # peer-suffix key grammar + mangling
│   ├── types.rs            # Package, Snapshot, Importer, Resolution
│   └── graph.rs            # instance graph construction
├── platform.rs             # os/cpu/libc model; npm field matching; constraint mapping
├── registry.rs             # tarball URL derivation, scope overrides
├── packages.rs             # packages.toml read/write
├── tarball.rs              # fetch, sha512 verify, package.json inspection
├── scripts.rs              # lifecycle-script gate
├── fixup/
│   ├── mod.rs  schema.rs  cfg.rs  layer.rs  loader.rs  registry.rs
├── buck/
│   ├── mod.rs  emit.rs  bzl.rs  config.rs  format.rs
├── cache.rs                # ~/.cache/pudu/
├── advisory.rs             # OSV ingest for `audit` (v2)
└── error.rs                # errors naming (pkg, version, platform) tuples
```

---

## 11. Testing

### Unit tests

Heaviest coverage on the algorithmically fiddly modules:

- `lock/snapshot_key.rs` — peer-suffix parsing, mangling, the >120-char hash path, sort stability.
- `platform.rs` — npm `os`/`cpu`/`libc` matching including negation (`!win32`), constraint-label mapping, conditional-abi logic.
- `fixup/cfg.rs` — predicate parser + evaluator, version comparison edge cases.
- `fixup/layer.rs` — merge rule correctness.
- `registry.rs` — URL derivation for plain and scoped names, scope overrides.

### Snapshot tests (insta)

Each fixture under `tests/fixtures/<scenario>/` holds a minimal `package.json` + `pnpm-lock.yaml` + `packages.toml` + optional fixups, plus golden output. CI fails on byte mismatch.

v1 fixtures:

1. `01-pure-js` — minimal pure-JS deps, single platform
2. `02-platform-optional` — esbuild's `@esbuild/*` matrix
3. `03-peer-instances` — same package@version at two peer resolutions
4. `04-musl` — a platform pair differing only by libc; asserts the abi constraint appears
5. `05-workspace` — multiple importers sharing one store
6. `06-scoped-registry` — `@myorg` scope override
7. `07-local-fixup` — overlay + omit_deps
8. `08-community-fixup` — registry layering
9. `09-install-script-error` — asserts the error message format
10. `10-determinism` — buckify twice, byte-compare

### End-to-end smoke

`buck2 run //packages/server:server` on the `02-platform-optional` fixture must succeed on Linux x86_64 and macOS arm64, printing output that proves the correct `@esbuild/*` package was selected. Skipped when `buck2` is not on PATH.

### CI matrix

`ubuntu-latest` (x86_64), `ubuntu-24.04-arm` (aarch64), `macos-latest` (arm64).

---

## 12. Open questions & risks

- **~~Lockfile v9 field inventory needs verification.~~ Resolved 2026-08-31.** The [v9 field survey](../research/2026-08-31-pnpm-lock-v9-field-survey.md) confirms `requiresBuild` is absent from all 18 v9 lockfiles examined, so §4's mandatory vendor pass stands. `hasBin` did survive into v9 as a bare boolean — not a bin map, but a useful cross-check against the vendor pass.
- **pnpm lockfile format churn.** v9 has been stable across pnpm 9 and 10, but pnpm moves fast. Mitigation: reject unknown `lockfileVersion` loudly rather than parsing optimistically; CI tests against the min-supported and latest pnpm.
- **Dependency cycles are universal, and constrain how the store may be split.** Every real lockfile surveyed contains cycles (`@babel/core` ↔ `@babel/helper-module-transforms`, `eslint` ↔ `@eslint-community/eslint-utils`). They are harmless here because the store is one `node_modules_tree` action whose cycle lives in symlink data, not in the Buck target graph. But S4 must not decompose the store into one target per package depending on its dependencies' targets — that reintroduces the cycle as a Buck target cycle. A split for scale must follow tarball-extraction lines, which are acyclic.
- **~~Store scale.~~ Resolved in S5.5.** Measured on a real SvelteKit frontend: one tree of 752 store directories, 403 MB by `du` (311 MB apparent), 35,794 files and 2,517 symlinks. A cold tree build after `buck2 clean`, with Buck downloading every tarball itself (78 MiB), took 3.26 s (2.82 s and 2.87 s on repeats), and the `node_run` Vite build took 29.0 s on its first run and 15.7 s on later ones. **The cold figure was measured on a RAM-backed scratch directory over a fast network**, so a disk-backed `buck-out` may be slower. The one-action tree is comfortable and the split-along-extraction-lines fallback is not needed.
- **`.bin` sub-target extraction — resolved, confirmed.** `http_archive`'s `sub_targets` in dict form works for referencing a single file inside the extracted archive: `//third-party/js:pkg[bin/foo]` resolves. No genrule fallback is needed.
- **Node's symlink realpath behaviour — resolved, refuted.** The design assumed Node resolves through a `filegroup(copy = False)` store layout unmodified, because "the layout is pnpm's." It does not: `symlinked_dir` makes every store leaf a symlink, Node realpaths `node_modules` symlinks to their targets by default, and sibling lookup escapes the tree. See the S4 design, §1.4, for the evidence.
- **~~Bundled dependencies.~~ Resolved 2026-08-31.** pnpm already omits bundled names from the snapshot graph — the bundled package's snapshot carries no `dependencies` at all — so they never become edges and there is no double-install risk. Pudu parses the field and ignores it.
- **Registry URL derivation is a heuristic.** `https://<registry>/<name>/-/<basename>-<version>.tgz` holds for npmjs.org and most mirrors, but private registries (Artifactory, Verdaccio) vary. Mitigation: `packages.toml` records the resolved URL, so a wrong derivation fails loudly at vendor time and `prefer_tarball` overrides it.
- **Registry repo location undecided.** `github.com/<user>/pudu-fixups` is a placeholder; the real location is a launch-time decision and blocks nothing before the first public release.

---

## 13. Future work (v2+)

Captured, not committed:

- **Vendor mode.** Commit tarballs under `third-party/js/vendor/`; swap the `http_file(urls=…)` download for a local source ref. Air-gapped builds. The `packages.toml` package table already carries everything needed.
- **`audit` and `unused`.** OSV cross-check against the GitHub Advisory Database; report vendored tarballs no importer references.
- **Lifecycle-script execution.** Run allowlisted scripts inside a sandboxed Buck rule. Schema hooks already in place (§9 `[scripts]`).
- **Multi-lockfile trees.** muntjac's `[tree.<name>]` model, for repos with genuinely separate lockfiles.
- **Windows.** `win32` os field + Buck2-on-Windows toolchain.
- **`JsLibraryInfo` adapter.** Expose pudu packages to prelude's `js_bundle` for React Native projects.
- **Bazel output backend.** Second emitter under `src/bazel/`.
