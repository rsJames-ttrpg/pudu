# Pudu Roadmap

**Status:** draft v1 (2026-08-30)
**Companion to:** `2026-08-30-pudu-design.md`
**Purpose:** Decompose the design into ordered, demoable stages. Each stage gets its own spec and implementation plan when its turn comes.

---

## Conventions

- Each stage produces a **demoable, testable artifact**, not just internal scaffolding.
- Each stage's design spec lives at `docs/superpowers/specs/YYYY-MM-DD-pudu-s<n>-<topic>-design.md`.
- Each stage's implementation plan lives at `docs/superpowers/plans/YYYY-MM-DD-pudu-s<n>-<topic>.md`.
- **Specs are written stage-by-stage**, not all upfront. Later specs incorporate what earlier stages learned.
- A stage is "done" when its exit criteria pass in CI and the demo works end-to-end.
- Follow-ups discovered during implementation are filed separately, not retro-edited into the original spec.
- Tech debt accumulated during stage reviews is logged in `../TECH_DEBT.md`.

---

## Phase 1 — v0.1.0 launch path

The credible-launch surface: typescript, esbuild, express, zod, vitest, `@swc/core` working end-to-end on `linux-x64-gnu` and `darwin-arm64`, with local fixups and community registry layering active.

### S0 — Scaffolding & config

**Scope:** CLI skeleton (clap), `pudu init`, `pudu.toml` parser with rich errors (miette), error type machinery, GitHub Actions CI on three platforms.

**Exit criteria:**
- `pudu init` writes a starter `pudu.toml`, a `third-party/js/` skeleton, and a `system_node_toolchain` entry; refuses to overwrite without `--force`.
- `pudu --help` lists all phase-1 verbs, unimplemented ones marked as such.
- A malformed `pudu.toml` produces an error naming the bad field and line.
- Platform validation rejects an unknown `os`/`cpu`/`libc` value with the list of valid ones.
- CI green on `ubuntu-latest`, `ubuntu-24.04-arm`, `macos-latest`.

**Demo:** From an empty repo, `pudu init` produces a config that `pudu config check` accepts.

**Touches:** `src/main.rs`, `src/cli/`, `src/config.rs`, `src/error.rs`, `.github/workflows/`.

**Shipped 2026-08-30:** 18 commits, 78 tests (55 unit + 23 integration), CI gates green on stable. All ten exit criteria verified by hand against the built binary. Three defects were found in the plan itself rather than in the implementations, each caught by adversarial review rather than by the plan's own tests:

- **`toolchain::apply` used first-occurrence marker matching**, so a `toolchains/BUCK` with two BEGIN markers took the replace path under `--force` and destroyed every user rule between the first BEGIN and the END. Fixed by requiring exactly one of each marker.
- **`pudu init --force` silently overwrote hand-edited files under `third-party/js/`**, including a `toolchains.bzl` whose own generated header says "Safe to edit". Resolved by a spec change: `--force` now governs `pudu.toml` and the `toolchains/BUCK` managed block only.
- **The `supportedArchitectures` axis fallback could not distinguish "key absent" from "key present but filtered empty"**, so `os: [win32]` silently substituted the host OS instead of erroring.

Also corrected: the plan wrongly asserted `serde_json` was already a dependency, and declared `rust-version = "1.85"` while using `let`-chains (stabilized in 1.88). Deferred minors are logged in [`../TECH_DEBT.md`](../TECH_DEBT.md).

---

### S1 — pnpm-lock.yaml parser & instance graph

**Scope:** Parse lockfile v9 into typed structures — `importers`, `packages`, `snapshots`. The snapshot-key grammar including peer suffixes. Target-name mangling. Instance graph construction. Reject unknown `lockfileVersion` loudly.

The design's lockfile assumptions are **verified** — see the
[v9 field survey](../research/2026-08-31-pnpm-lock-v9-field-survey.md), which
confirms `requiresBuild` is gone from v9, finds `bundledDependencies` need no
handling, and turns up three things the design missed: recursively nested peer
suffixes, 422-character snapshot keys, and npm-aliased dependency edges.
Stage spec: [S1](2026-08-31-pudu-s1-lockfile-design.md).

**Exit criteria:**
- A hidden `pudu debug print-graph` reads the lockfile + `pudu.toml` and prints the instance graph as JSON, one entry per snapshot key.
- Fixtures cover: dev deps, optional deps, peer-dep instances of one package@version, scoped names, workspace importers, `link:` workspace deps, npm-aliased edges, and cycles.
- **Cycles are detected and reported, not rejected.** The survey found them in every real lockfile examined (`@babel/core`, `eslint`, `browserslist`); rejecting them would reject nearly every real project. This replaces an earlier "cycles (rejected clearly)" criterion.
- Snapshot-key mangling is unit-tested including nested peers, the verbatim 422-char corpus key, sort stability, and collision detection.
- An unsupported `lockfileVersion` errors naming the supported range.

**Demo:** On a real-world lockfile with 500+ packages including peer instances, `pudu debug print-graph` produces a stable JSON snapshot.

**Touches:** `src/lock/`, `src/cli/debug.rs`.

---

### S2 — Platform model & optional-dep pruning

**Scope:** The `os`/`cpu`/`libc` model. Matching against npm's `packages:` fields including negation (`!win32`). Optional-dependency pruning per platform. Mapping platform definitions to prelude constraint labels, including the conditional-abi rule (design §7).

**Exit criteria:**
- A hidden `pudu debug platforms` prints, per platform, which optional deps survive pruning.
- Unit tests cover: negation, multi-value lists, packages with no platform fields, a package excluded on every configured platform (warn, don't fail).
- The conditional-abi rule is tested both ways: a glibc-only config emits no abi constraint; a glibc+musl config emits it on both.
- `constraints = [...]` escape hatch overrides generated labels.

**Demo:** On `esbuild@0.23.0`'s ~20 optional deps, each configured platform resolves to exactly one `@esbuild/*` package.

**Touches:** `src/platform.rs`.

---

### S3 — `pudu vendor` & the package table

**Scope:** Registry URL derivation with scope overrides. Tarball fetch. sha512 verification against the lockfile. `package.json` inspection for `bin` and install scripts. Deterministic `packages.toml` writing. `--check` staleness gate. `~/.cache/pudu/` content-addressed download cache.

**Exit criteria:**
- `pudu vendor` writes a deterministic, sorted `packages.toml` covering every package in the graph.
- A tarball whose bytes fail the lockfile's sha512 aborts with a precise error naming the package.
- `pudu vendor --check` exits non-zero when `packages.toml` is stale, zero when current.
- `--no-network` with a warm cache succeeds; with a cold cache it errors naming the missing package.
- Scoped-registry override resolves to the right host; the resolved URL is recorded.

**Demo:** `pudu vendor` on a 200-package lockfile produces a `packages.toml` that a second run reproduces byte-identically.

**Touches:** `src/registry.rs`, `src/tarball.rs`, `src/packages.rs`, `src/cache.rs`.

---

### S4 — First BUCK emitter (package layer, single platform)

**Scope:** Deterministic BUCK formatter for the package layer only. `npm_package` emission, `config/BUCK` generation, `pudu.bzl`. Snapshot tests via insta. Determinism test. The `node_modules_tree` store-layout generator moved to S5 (see below): it needs real directories and intra-tree symlinks from a single Buck action, which `filegroup` cannot provide, so it is a rule pudu must write rather than one composed from prelude primitives.

This stage resolves two of design §12's three unknowns: `http_archive` `sub_targets` for `.bin`/`root` extraction (confirmed) and Node's symlink realpath behaviour under a `filegroup`-based store (refuted — see the S4 design §1.4). The third — store scale, filed as "`filegroup` scale" — moves with the rule it concerns: to S5, and from there to S5.5, since S5's single-platform fixture is too small to measure.

**Exit criteria:**
- `pudu buckify` on `01-pure-js` produces byte-identical artifacts matching golden files.
- Running buckify twice produces no diff (`10-determinism`).
- Sort order documented and tested: lexicographic by snapshot key, then platform.
- `buck2 build //third-party/js/...` succeeds on the fixture, including `[root]` and `[bin/*]` sub-targets.

**Demo:** A fixture with a handful of pure-JS deps buckifies; the BUCK is human-readable and matches design §8.

**Touches:** `src/buck/`, `src/cli/buckify.rs`, `tests/fixtures/buck/01-pure-js/`.

---

### S5 — Store layout, `node_binary`, and `buck2 run`

**Scope:** The `node_modules_tree` store-layout generator (moved here from S4 — see above), as a rule pudu writes rather than a `filegroup`. The store-path computation feeding it. One tree per importer, emitted into `third-party/js/BUCK`. `node_binary` and `node_test`. Extending `01-pure-js` with a runnable importer, and upgrading the CI job from `buck2 build` to `buck2 run`.

Single platform. Per-platform emission and the `select()` move to S5.5, below. Stage spec: [S5](2026-09-10-pudu-s5-store-layout-design.md).

**Already done, needed no work:** `system_node_toolchain`. S0 writes the rule and its `NodeToolchainInfo { node: RunInfo }` provider into the user's `toolchains/`; S5 is merely the first stage to consume it. The roadmap listed it as S5 scope only because nothing had consumed it before.

**Exit criteria:**
- `pudu buckify` on `01-pure-js` emits one `node_modules_tree` per importer, byte-identically across runs.
- The store paths match pnpm's shape: real directories at `.pnpm/<key>/node_modules/<pkg>`, tree-relative symlinks joining them, `../` depth computed from each link's own path rather than constant.
- No emitted symlink dangles, checked over the whole fixture graph.
- CI runs `buck2 run //packages/app:main` on Linux x86_64 and the program resolves its dependencies through the store.

**Demo:** `buck2 run` on the fixture app starts Node, resolves `require`s through a pnpm-shaped store buck2 built, and prints.

**Touches:** `src/buck/store.rs`, `src/buck/bzl.rs`, `src/buck/emit.rs`, `src/cli/buckify.rs`, `tests/buckify_tree.rs`, CI e2e workflow.

**Shipped 2026-09-11:** 14 commits, 447 tests. What the stage found is more interesting than what it built:

- **The design's premise was refuted before a line was implemented.** Design §8 had the store as a `filegroup` needing "no custom rule at all". S4 §1.4 showed Node cannot resolve through `symlinked_dir`'s output, and the S5 spike then measured the replacement against the CI-pinned buck2 rather than specifying it on faith. The store layout became a rule pudu writes, designed against evidence.
- **The `../` arithmetic was right first time.** `store.rs`'s computed depth — the part most obviously fiddly, and the part `buck2 run` exercises most harshly — turned up no defect when the machinery finally ran. The mutation tests that gate it were written before it was trusted, not after.
- **Two real defects surfaced only when the machinery first ran**, both latent and neither findable by unit test:
  - **Every `toolchains/BUCK` pudu had ever written failed to parse.** `pudu init` emitted the `toolchains.bzl` load spec without the `@` cell sigil, and had done since S0. Nothing noticed because until S5 nothing had asked buck2 to resolve the node toolchain.
  - **`node_modules_tree` targets were emitted private.** It is a `rule()`, not a macro, so it does not inherit the `visibility` default that the `npm_package` macro applies; the omission is invisible until another package tries to depend on a tree.
- **The CI gate had to become `buck2 run`, not `buck2 build`.** A dangling symlink, a missing hidden input and a wrong `../` depth all build clean. `buck2 build` green was never evidence the store worked; only running Node through it is.

Debt filed: TD-S5-01 … TD-S5-07 in [`../TECH_DEBT.md`](../TECH_DEBT.md).

---

### S5.5 — Real projects build, and build for arm64

**Scope:** Replaces the original "multi-platform (esbuild day one)" scope, which was defined by four synthetic fixtures. The stage is defined instead by the first two real projects pointed at pudu, a browser extension and a SvelteKit frontend, neither of which built. Stage spec: [S5.5](2026-12-25-pudu-s5.5-real-projects-arm64-design.md).

- **Peer instances build.** A tree instance's source is its package's archive (`name@version`), not a per-instance target that does not exist. `buckify` fails with a pudu error, not buck2's "Unknown target", if a tree names a package the table lacks.
- **Packages are extracted by pudu, with Node.** `npm_package` is a `http_file` download plus an extractor modelled on pnpm's: regular files only, first path component dropped by position, modes normalised. The prelude's `http_archive` and the `[root]` sub-target are gone. Every script pudu writes into an action is a `.cjs`, so a project with `"type": "module"` builds.
- **pnpm's hoisted directory.** `.pnpm/node_modules` is planned by a port of pnpm 10.21.0's hoisting and checked against a captured oracle for every platform, full and `--prod`. Switched by `[store] hoist` (default on).
- **Per-platform trees.** One tree per platform, identical trees shared; the public `<importer>_node_modules` is an `alias` over `select()` with no default arm, or a single target when every platform's tree is the same. A production-only `<importer>_node_modules_prod` per importer. Two platforms with identical constraint labels are rejected (TD-S2-06); packages no tree places are not emitted (TD-S2-01).
- **`node_run`.** A rule for build steps (a bundler, a type checker) that takes its tree as an execution dependency, so an arm64 build on an x86_64 machine still runs the x86_64 tools, and that runs them in scratch with a `node_modules` of links so top-level writes do not reach the cached tree.
- **Fixtures:** `02-platform-optional` and `03-peer-instances`. A native arm64 CI job runs `02`.

**Exit criteria:**
- `pudu buckify` on a lockfile with peer instances emits no reference to a target it does not define; `03-peer-instances` runs under `buck2 run`.
- A project with `"type": "module"` builds; `pngjs@7.0.0` extracts.
- A package's undeclared import of a hoisted dependency resolves, and the hoist plan matches pnpm's on the oracle fixture for full and `--prod` installs on every captured platform.
- A build configured for arm64 on an x86_64 machine selects the arm64 tree, and a `node_run` step in that same build runs the x86_64 tools.
- The production tree contains no dev-only package.
- A config with two indistinguishable platforms is rejected by `pudu config check`.
- Both real projects build under Buck with no hand edits to generated files, and the frontend's `node_run` output and production tree build through a `configured_alias` to linux-arm64 from x86_64 (run locally against the two projects, not in CI).
- A store-scale measurement is recorded (spec §1.3).

**Demo:** On an x86_64 machine, `buck2 build //:bundle-arm64` in `02-platform-optional` bundles the app with the x86_64 esbuild, while `buck2 build //:tree-arm64` builds a tree holding `@esbuild/linux-arm64` and no x86_64 package.

**Touches:** `src/buck/store.rs`, `src/buck/bzl.rs`, `src/buck/emit.rs`, `src/cli/buckify.rs`, `src/config.rs`, `tests/buckify_tree.rs`, CI e2e workflow.

**Shipped 2026-12-26:** The acceptance run (spec §9.3) was local, against two real projects, a browser extension and a SvelteKit frontend, on an x86_64 machine. Both build under Buck with no generated file edited, and `pudu buckify --check` and `pudu vendor --check` still pass afterwards. What it found:

- **The browser extension's output is byte-identical to the project's own pnpm build:** 17 files, 912,365 bytes, no file on one side only, before and after a `buck2 clean`. Its arm64 cross-build output is byte-identical to the host build's, and its arm64 tree holds the arm64 native packages where the host tree holds the x64 ones.
- **The frontend's hoisted directory equals a real pnpm install's, pair for pair, in both directions:** 642 package links and 38 bin links, for the full install and for `--prod` (where neither side makes a hoisted directory). The top level matches too, at 56 package links and 14 bins. The only entries on one side are pnpm's own bookkeeping files. The files inside the store are identical as well: 35,794 on each side, apart from `lock.yaml` and 171 per-package shell shims pnpm writes and pudu does not.
- **The cross-build holds.** From x86_64, the frontend's arm64 tree, arm64 production tree and arm64 `node_run` output all build. The arm64 tree's native binaries are aarch64 by `file -L`, and the `node_run` step in that same build ran against the `linux-x64-gnu` tree in the execution configuration (`cquery`), as it could not have with aarch64 tools. The arm64 and host outputs have the same 851 files; their bytes differ only in content hashes, because the project's own build stamps a timestamp into its version file.
- **Store scale is measured:** the frontend's tree is 403 MB by `du` (311 MB apparent), with 35,794 files, 2,517 symlinks and 752 store directories; the arm64 tree is 398 MB with the same file count. The extension's is 98 MB, 6,473 files, 563 symlinks. A cold tree build, after `buck2 clean`, took 3.26 s (2.82 s and 2.87 s on repeats): 752 commands and 78 MiB downloaded by Buck. **That was measured on a RAM-backed scratch directory over a fast network**, so a disk-backed `buck-out` may be slower. Buck downloads each tarball itself and does not use pudu's vendor cache. A no-op rebuild took 0.014 s. The frontend's `node_run` action took 29.0 s on the first run and 15.7 s on later ones (the same build under pnpm takes 15.7 s); the extension's took 1.04 s, with its tree action at 0.14 s. The one-action tree is comfortable; the split fallback is not needed.
- **The production tree matches too.** The frontend's holds only its one production dependency (109 files, 1 symlink, 544 KB) and equals `pnpm install --prod`.
- **One defect, found by the run and fixed:** an importer with only `devDependencies` gets a `_prod` tree with nothing in it, and `build_tree.cjs` created no output for an empty manifest, so Buck failed the action with `MissingOutputs` and no reason on the console. The script now creates the output directory first. The regression is covered by a script test only, not in CI under Buck (TD-S5.5-11).
- **Costs the run made visible, filed rather than fixed:** a tree built directly and again through `node_run` is built twice, with every tarball downloaded twice, because the execution-configured tree is a separate configured target (TD-S5.5-12); Buck's own downloads ignore pudu's vendor cache (TD-S5.5-13); and tree-build failures give no reason on the console (TD-S5.5-14).

Debt filed: TD-S5.5-01 … TD-S5.5-14 in [`../TECH_DEBT.md`](../TECH_DEBT.md).

---

### S5.6 — Workspaces, musl, and the remaining platforms

S5.6 was split into six pieces, each with its own spec and pull request, and all six are done: workspaces (S5.6a, done: [spec](./2026-12-26-pudu-s5.6a-workspaces-design.md)), CI coverage (S5.6b, done: [spec](./2026-12-26-pudu-s5.6b-ci-coverage-design.md), [plan](../plans/2026-12-26-pudu-s5.6b-ci-coverage.md)), musl (S5.6c, done: [spec](./2026-12-26-pudu-s5.6c-musl-design.md), [plan](../plans/2026-12-26-pudu-s5.6c-musl.md)), `node_run` hardening (S5.6d, done: [spec](./2026-12-27-pudu-s5.6d-node-run-design.md), [plan](../plans/2026-12-27-pudu-s5.6d-node-run.md)), build cost (S5.6e, done: [spec](./2026-12-27-pudu-s5.6e-build-cost-design.md), [plan](../plans/2026-12-27-pudu-s5.6e-build-cost.md)), and cleanup (S5.6f, done: [spec](./2026-12-27-pudu-s5.6f-cleanup-design.md), [plan](../plans/2026-12-27-pudu-s5.6f-cleanup.md)).

**Scope:** What S5.5 left out because neither real project needed it.

- **Done in S5.6a:** `05-workspace`: one `node_modules_tree` per importer over a shared store, including a `link:` dependency between importers. (`link:` roots had no target and a `file:` tarball specifier was mistaken for an importer link; TD-S1-04, closed.)
- **Done in S5.6a:** per-importer hoisting checked against pnpm's workspace-wide hoist (TD-S5.5-01, closed; the one case it does not cover is in the S5.6a rows).
- **Done in S5.6b:** macOS arm64 is exercised in CI. `buck2-build-macos` builds `02-platform-optional` natively on a `macos-latest` runner with the pinned buck2 and prelude, checks that the tree holds the darwin-arm64 esbuild and nothing for Linux, and builds and runs the bundle; it then `buck2 run`s `01-pure-js`'s `node_binary`, whose trees have no `select()`, and checks that `debug` and `ms` resolve from the store.
- **Done in S5.6b:** `06-layout`, in the `buck2-build` matrix: `[buck] package_prefix`, `[buck] toolchain_bzl`, a custom `[buck] node_toolchain`, and an importer with only dev dependencies whose production tree builds empty under Buck (TD-S5.5-11, closed).
- **Done in S5.6c:** `04-musl`, in the `buck2-build` matrix: a platform pair differing only by libc, with the abi constraint on both and a lockfile that carries `libc`. CI checks that the glibc tree holds the gnu rollup and no musl one, that the musl tree (built with `--target-platforms`) holds the musl rollup and no gnu one, and that `node_run` bundles through the execution platform's tree for both `//:bundle` and the musl-configured `//:bundle-musl`, using a fixture-defined execution platform that carries the abi constraint (TD-S5.5-15). No musl host is run.
- **Done in S5.6d:** `node_run` puts the tree's `.bin` and the toolchain's Node on `PATH` and runs a shell or native bin (TD-S5.5-09, -04, closed); a step that writes into the tree fails the build and created entries are removed (TD-S5.5-06, closed); `node_binary` and `node_test` get a `node_modules` that is a directory of links (TD-S5.5-02, narrowed). `04-musl` checks the `PATH` in CI. Prisma 7.2.0 was tried as a code generator and is documented in the README, not exercised in CI.
- **Done in S5.6e:** a package is downloaded and unpacked once per execution platform, however many target platforms' trees are built (TD-S5.5-12, closed); Buck not using pudu's vendor cache is accepted (TD-S5.5-13).
- **Done in S5.6f:** TD-S5.5-18, -16, -08, -17 and -14 are closed; re-checking the CI buck2 jobs when the buck2 pin is bumped (TD-S5.5-10) was merged into TD-S4-02 in S9a.
- Waiting for remote execution (the trigger TD-S5-01 carries since S9a): the remote-execution round trip of an output holding symlinks and hardlinks.
- Waiting for a tool that writes into `node_modules` (the trigger TD-S5.5-02 and TD-S5.6d-01 carry since S9a): a tool run by `node_binary` or `node_test` that writes inside a package directory still reaches the shared tree and nothing detects it (TD-S5.5-02, narrowed), and a tool that must write inside `node_modules` has no supported path (TD-S5.6d-01).
- The other S5.5 follow-ups are recorded in `docs/superpowers/TECH_DEBT.md`: the CI fixture for the empty-tree case (TD-S5.5-11, closed in S5.6b), `node_run`'s execution platform when trees are split by libc (TD-S5.5-15, exercised in S5.6c; accepted).

**Exit criteria:**
- `05-workspace` emits one tree per importer, including a `link:` dependency between importers, and `buck2 run` resolves through it.
- `04-musl` emits the abi constraint on both platforms and buckifies.
- CI runs `buck2 run` on macOS arm64.
- Multi-importer hoisting is compared with a real pnpm workspace install.

**Touches:** `src/lock/`, `src/buck/store.rs`, `src/buck/emit.rs`, CI e2e workflow.

---

### S6 — Lifecycle-script gate

**Status:** done ([spec](./2026-12-27-pudu-s6-script-gate-design.md), [plan](../plans/2026-12-27-pudu-s6-script-gate.md)).

**Scope:** The script gate using `has_install_script` from `packages.toml`. The `[scripts] allow` acknowledgement list. The error message is the one in the [S6 design](./2026-12-27-pudu-s6-script-gate-design.md): it lists every unlisted package and the `allow` line to paste.

**Exit criteria:**
- `09-install-script-error` asserts the S6 design's error message byte for byte (every unlisted package and the `allow` line to paste; see [the S6 design](./2026-12-27-pudu-s6-script-gate-design.md)).
- A package on the `[scripts] allow` list emits normally with its script ignored, and the fact is reported at `-v`.
- The error prints the `allow` line to paste; it names `replace_with` and `pudu fixups show <pkg>` (done in S7b).

**Demo:** A fixture depending on a script-declaring package fails with the S6 design's message ([design](./2026-12-27-pudu-s6-script-gate-design.md)), which lists every unlisted package and the `allow` line to paste; adding it to `allow` makes the build pass.

**Touches:** `src/scripts.rs`, `src/cli/buckify.rs`.

---

### S7 — Local fixups

Split into two sub-stages. S7a builds the machinery and the fields whose meaning is clear in today's store layout; S7b takes the fields that name Buck labels or an environment, which have no obvious owner while a package target is only an unpacked archive.

#### S7a — Local fixups, first part

**Status:** done ([spec](./2026-12-27-pudu-s7a-local-fixups-design.md), [plan](../plans/2026-12-27-pudu-s7a-local-fixups.md)).

**Scope:** `fixups.toml` per package under `<third_party_dir>/fixups/`. The `cfg()` predicate parser and evaluator with the npm↔reindeer vocabulary mapping. Six fields: `omit_deps`, `exclude_platforms`, `bin`, `overlay`, `visibility`, `labels`. Local-only layering. `pudu fixups show`.

**Exit criteria:**
- `07-local-fixup` exercises `omit_deps`, `exclude_platforms`, `bin`, `overlay`, `visibility` and `labels`, plus a `version` and a `target_os` section, and CI builds and runs it under buck2.
- `cfg()` works for `version`, `target_os`, `target_arch`, `target_env`, plus `all`/`any`/`not`.
- The vocabulary mapping is unit-tested: `target_os = "macos"` matches a platform declaring `os = "darwin"`.
- `pudu fixups show <pkg>` prints the effective fixup as TOML, and CI compares it with a committed expected output.
- A key pudu does not act on, including the S7b fields, is an error that names it.

**Demo:** A fixup overlays a marker module into a real registry package; CI runs the app and checks that it prints it.

**Touches:** `src/fixup/`, `src/buck/emit.rs`, `src/cli/fixups.rs`.

#### S7b — Local fixups, second part

**Status:** done ([spec](./2026-12-28-pudu-s7b-fixup-targets-design.md), [plan](../plans/2026-12-28-pudu-s7b-fixup-targets.md)). S7 is complete.

**Scope:** `replace_with`, `runtime_env` and `extra_deps`. The design's `replace_deps` (a replacement set on each dependent) became the package-level `replace_with`, because a pnpm-style store shares one copy of a package among its dependents; `replace_deps` is an error that names `replace_with`. A replaced package is placed in trees from a Buck label as a workspace package is; `runtime_env` and `extra_deps` travel with the tree through a provider that `node_binary`, `node_test` and `node_run` read. The lifecycle-script error names `replace_with` and `pudu fixups show <pkg>`.

**Exit criteria:** `07-local-fixup` replaces a package with a directory target, locates an `extra_deps` file through `runtime_env`, and CI checks the app's output, a `node_run` step, `packages.toml` and `pudu fixups show` under the pinned buck2.

---

### S8 — Community registry

Split into two sub-stages, following muntjac's S7a/S7b precedent — layering is independently demoable without git fetch.

#### S8a — Community layering (no-network modes)

**Status:** done ([spec](./2026-12-28-pudu-s8a-community-layering-design.md), [plan](../plans/2026-12-28-pudu-s8a-community-layering.md)).

**Scope:** `RegistryConfig` enum (`None`/`FileUrl`/`Git`). Community ⊕ local layering. `replace_community` escape hatch. `allow_local_overrides = false`. Design choice: `pudu vendor` snapshots the applicable community fixups into `<third_party_dir>/community-fixups/`, committed, and `buckify` reads only the repository. A community overlay is then an ordinary Buck source, CI needs no registry, and a registry update is a reviewable diff. A git registry is exit 4 (S8b).

**Exit criteria:** `08-community-fixup` builds and runs the layering under the pinned buck2 (a community-only package, both layers, `replace_community`), `vendor --check` and `buckify --check` pass without the registry, and `pudu fixups show` prints labeled community and local blocks. A test re-vendors the fixture's own registry and compares the committed snapshot.

#### S8b — A GitHub fixup registry

**Status:** done ([spec](./2026-12-28-pudu-s8b-git-registry-design.md), [plan](../plans/2026-12-28-pudu-s8b-git-registry.md)).

**Scope:** `registry = "github.com/owner/repo"` with `registry_rev` a 40-character commit hash. The registry is fetched as a GitHub tarball over HTTPS with the HTTP client, gzip and tar code pudu already has, into a content-addressed cache `<cache>/fixups/<sha>/`, a fetch cache only: since S8a, `vendor` copies what a build needs into the repository, so `buckify` never reads the cache. Snapshots record the commit and `buckify` reports a snapshot taken at another one as stale. `pudu fixups update [--rev]` resolves a revision, re-vendors, prints a structured diff and writes the pin. `--no-network` integration tests.

**Changed from the original plan:** no `gix` (the tarball needs one small new dependency, `toml_edit`, to write the pin), and the `pudu-fixups` seed repository is deferred: community fixups are data only, and the platform-quirky packages it was to cover mostly need a build step, so a seed fixup would carry little and could not be tested against a real build. It waits until a real fixup exists to put in it.

**Exit criteria:** `pudu fixups update` resolves, fetches, caches by commit, prints a diff, and writes the pin, leaving `pudu.toml` and the snapshot untouched on failure; `--no-network` works on a cache hit and errors naming the commit and cache on a miss; `buckify` and the `--check` commands make no request and exit 5 when the pin and the snapshot disagree; tests run against a mock of GitHub, with no real host contacted.

**Deferred:** the seed repository (sharp, prisma, `@swc/core`, better-sqlite3, canvas), with its README, CONTRIBUTING, license and schema-only CI.

---

### S9a — Tech-debt cleardown

✅ done. Spec: [`2027-01-01-pudu-s9a-tech-debt-design.md`](./2027-01-01-pudu-s9a-tech-debt-design.md); plan: [`2027-01-01-pudu-s9a-tech-debt.md`](../plans/2027-01-01-pudu-s9a-tech-debt.md).

Twelve ledger rows fixed, the rest either accepted or given a trigger in place of a stage target (see `docs/superpowers/TECH_DEBT.md`). The S9 launch items below are unchanged.

---

### S9 — Launch polish & v0.1.0

**Scope:** README as canonical entry point. The 60-second demo wired as a CI fixture. Cargo metadata polish. Release workflow. `cargo publish --dry-run` gate. v0.1.0 tag. Launch post drafted.

**Landed early:** the release workflow and its prebuilt binaries (Linux x86_64 and arm64, static; macOS arm64), published to GitHub Releases from version tags and as a rolling `main` pre-release. See [`2026-12-26-pudu-release-workflow-design.md`](./2026-12-26-pudu-release-workflow-design.md). crates.io publishing (the `cargo publish --dry-run` gate and the publish itself) and the launch items stay in this stage.

**Exit criteria:**
- The README quickstart passes as a CI test on all three runners.
- `cargo publish --dry-run` succeeds.
- v0.1.0 tag exists; release notes drafted.
- Launch post drafted — the maintainer presses send.

**Demo:** A new user goes from `cargo install pudu` to a Buck-built Node binary in five minutes by following the README.

---

## Phase 2 — v0.2.0+

Deferred deliberately; sequenced after real-world feedback.

- **S10 — Vendor mode.** Commit tarballs; swap the `http_file` download for local source refs. `packages.toml` already carries what's needed.
- **S11 — Audit + unused.** OSV cross-check against the GitHub Advisory Database; report vendored tarballs no importer references. Depends on S10.
- **S12 — Multi-lockfile trees.** muntjac's `[tree.<name>]` model, for repos with genuinely separate lockfiles.
- **S13 — Lifecycle-script execution.** Run allowlisted scripts in a sandboxed Buck rule.
- **S14 — Windows.**

---

## Stage dependency graph

```
                    S0 (scaffolding)
                           │
              ┌────────────┴────────────┐
              ▼                         ▼
       S1 (lockfile)            S2 (platforms)
              │                         │
              └────────────┬────────────┘
                           ▼
                   S3 (vendor + package table)
                           │
                           ▼
                   S4 (first BUCK)
                           │
                           ▼
            S5 (store layout + buck2 run)
                           │
                           ▼
     S5.5 (real projects build, arm64 cross-build)
                           │
                           ▼
        S5.6 (workspaces, musl, macOS e2e, build cost, cleanup)
                           │
                           ▼
                   S6 (script gate)
                           │
                           ▼
              S7a (local fixups)
                           │
                           ▼
              S7b (replace_with, runtime_env, extra_deps)
                           │
                           ▼
              S8a (community layering)
                           │
                           ▼
           S8b (GitHub registry; seed repo deferred)
                           │
                           ▼
                S9 (README + publish)
                           │
                           ▼
        ────────── v0.1.0 ──────────
```

S1 and S2 can be developed in parallel after S0; both feed S3.

---

## Specs index

| Stage | Spec | Plan | Status |
|---|---|---|---|
| Design | [2026-08-30-pudu-design.md](./2026-08-30-pudu-design.md) | n/a | ✅ committed |
| Roadmap | this document | n/a | ✅ committed |
| S0 | [2026-08-30-pudu-s0-scaffolding-design.md](./2026-08-30-pudu-s0-scaffolding-design.md) | [2026-08-30-pudu-s0-scaffolding.md](../plans/2026-08-30-pudu-s0-scaffolding.md) | ✅ shipped (18 commits, 78 tests) |
| S1 | [2026-08-31-pudu-s1-lockfile-design.md](./2026-08-31-pudu-s1-lockfile-design.md) | [2026-08-31-pudu-s1-lockfile.md](../plans/2026-08-31-pudu-s1-lockfile.md) | ✅ shipped |
| S2 | [2026-08-31-pudu-s2-platforms-design.md](./2026-08-31-pudu-s2-platforms-design.md) | [2026-08-31-pudu-s2-platforms.md](../plans/2026-08-31-pudu-s2-platforms.md) | ✅ shipped (17 commits, 247 tests) |
| S3 | [2026-08-31-pudu-s3-vendor-design.md](./2026-08-31-pudu-s3-vendor-design.md) | [2026-08-31-pudu-s3-vendor.md](../plans/2026-08-31-pudu-s3-vendor.md) | ✅ shipped |
| S3.5 | [2026-09-01-pudu-s3.5-package-table-design.md](./2026-09-01-pudu-s3.5-package-table-design.md) | [2026-09-01-pudu-s3.5-package-table.md](../plans/2026-09-01-pudu-s3.5-package-table.md) | ✅ shipped |
| S4 | [2026-09-01-pudu-s4-buck-emitter-design.md](./2026-09-01-pudu-s4-buck-emitter-design.md) | [2026-09-01-pudu-s4-buck-emitter.md](../plans/2026-09-01-pudu-s4-buck-emitter.md) | ✅ shipped |
| S5 | [2026-09-10-pudu-s5-store-layout-design.md](./2026-09-10-pudu-s5-store-layout-design.md) | [2026-09-11-pudu-s5-store-layout.md](../plans/2026-09-11-pudu-s5-store-layout.md) | ✅ shipped (14 commits, 447 tests) |
| S5.5 | [2026-12-25-pudu-s5.5-real-projects-arm64-design.md](./2026-12-25-pudu-s5.5-real-projects-arm64-design.md) | [2026-12-25-pudu-s5.5-real-projects-arm64.md](../plans/2026-12-25-pudu-s5.5-real-projects-arm64.md) | ✅ shipped |
| S5.6a | [2026-12-26-pudu-s5.6a-workspaces-design.md](./2026-12-26-pudu-s5.6a-workspaces-design.md) | [2026-12-26-pudu-s5.6a-workspaces.md](../plans/2026-12-26-pudu-s5.6a-workspaces.md) | ✅ done (first of six S5.6 pieces) |
| S5.6b | [2026-12-26-pudu-s5.6b-ci-coverage-design.md](./2026-12-26-pudu-s5.6b-ci-coverage-design.md) | [2026-12-26-pudu-s5.6b-ci-coverage.md](../plans/2026-12-26-pudu-s5.6b-ci-coverage.md) | ✅ done (second of six S5.6 pieces) |
| S5.6c | [2026-12-26-pudu-s5.6c-musl-design.md](./2026-12-26-pudu-s5.6c-musl-design.md) | [2026-12-26-pudu-s5.6c-musl.md](../plans/2026-12-26-pudu-s5.6c-musl.md) | ✅ done (third of six S5.6 pieces) |
| S5.6d | [2026-12-27-pudu-s5.6d-node-run-design.md](./2026-12-27-pudu-s5.6d-node-run-design.md) | [2026-12-27-pudu-s5.6d-node-run.md](../plans/2026-12-27-pudu-s5.6d-node-run.md) | ✅ done (fourth of six S5.6 pieces) |
| S5.6e | [2026-12-27-pudu-s5.6e-build-cost-design.md](./2026-12-27-pudu-s5.6e-build-cost-design.md) | [2026-12-27-pudu-s5.6e-build-cost.md](../plans/2026-12-27-pudu-s5.6e-build-cost.md) | ✅ done (fifth of six S5.6 pieces) |
| S5.6f | [2026-12-27-pudu-s5.6f-cleanup-design.md](./2026-12-27-pudu-s5.6f-cleanup-design.md) | [2026-12-27-pudu-s5.6f-cleanup.md](../plans/2026-12-27-pudu-s5.6f-cleanup.md) | ✅ done (sixth of six S5.6 pieces) |
| S6 | [2026-12-27-pudu-s6-script-gate-design.md](./2026-12-27-pudu-s6-script-gate-design.md) | [2026-12-27-pudu-s6-script-gate.md](../plans/2026-12-27-pudu-s6-script-gate.md) | ✅ done |
| S7a | [2026-12-27-pudu-s7a-local-fixups-design.md](./2026-12-27-pudu-s7a-local-fixups-design.md) | [2026-12-27-pudu-s7a-local-fixups.md](../plans/2026-12-27-pudu-s7a-local-fixups.md) | ✅ done |
| S7b | [2026-12-28-pudu-s7b-fixup-targets-design.md](./2026-12-28-pudu-s7b-fixup-targets-design.md) | [2026-12-28-pudu-s7b-fixup-targets.md](../plans/2026-12-28-pudu-s7b-fixup-targets.md) | ✅ done (S7 complete) |
| S8a | [2026-12-28-pudu-s8a-community-layering-design.md](./2026-12-28-pudu-s8a-community-layering-design.md) | [2026-12-28-pudu-s8a-community-layering.md](../plans/2026-12-28-pudu-s8a-community-layering.md) | ✅ done |
| S8b | [2026-12-28-pudu-s8b-git-registry-design.md](./2026-12-28-pudu-s8b-git-registry-design.md) | [2026-12-28-pudu-s8b-git-registry.md](../plans/2026-12-28-pudu-s8b-git-registry.md) | ✅ done (seed repository deferred) |
| S9a | [2027-01-01-pudu-s9a-tech-debt-design.md](./2027-01-01-pudu-s9a-tech-debt-design.md) | [2027-01-01-pudu-s9a-tech-debt.md](../plans/2027-01-01-pudu-s9a-tech-debt.md) | ✅ done |
| S9 | (not yet written) | (not yet written) | ⬜ planned |

---

## Implementation cadence

For each stage:

1. **Brainstorm the stage's spec**, referencing the design spec for shared context.
2. **User reviews and approves the spec.**
3. **Write the implementation plan** via `superpowers:writing-plans`.
4. **User reviews and approves the plan.**
5. **Execute** via `superpowers:executing-plans`.
6. **Verify** exit criteria; review under `superpowers:requesting-code-review`.
7. **Commit, tag the stage ✅**, move on.

The roadmap is updated at the end of each stage with what shipped, what slipped, and any follow-ups filed.
