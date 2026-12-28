# S8b GitHub Fixup Registry Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `[fixups] registry = "github.com/owner/repo"` works: `pudu vendor` fetches the pinned commit as a tarball into a cache and snapshots from it, and `pudu fixups update` moves the pin and prints what changed.

**Architecture:** A new `src/fixup/registry.rs` resolves a revision through the GitHub API and unpacks the `fixups/` subtree of a codeload tarball into `<cache>/fixups/<sha>/`. `vendor` treats that cache entry as the registry directory S8a's `snapshot::stage` already reads. `fixups update` runs the vendor body with an in-memory `Config` carrying the new commit and writes `registry_rev` with `toml_edit` only after it succeeds.

**Tech Stack:** Rust 2024, `ureq` 3, `tar`, `flate2`, `sha2`, `toml_edit` (new), `httpmock` (tests).

**Spec:** `docs/superpowers/specs/2026-12-28-pudu-s8b-git-registry-design.md`. Read it first; it holds the exact messages, limits and the diff format. This plan does not repeat them.

## Global Constraints

- No `gix`, no shelling out to `git` or anything else. The only new dependency is `toml_edit`.
- Only `pudu vendor` (not `--check`) and `pudu fixups update` may open a socket or read `<cache>/fixups/`. `buckify`, `buckify --check`, `vendor --check`, `fixups show`, `config check` stay offline.
- No test contacts a real host. Network tests use `httpmock` with `PUDU_GITHUB_API_URL`, `PUDU_GITHUB_CODELOAD_URL` and `PUDU_CACHE_DIR` set.
- No diagnostic names a path inside the cache except the `--no-network` cold-cache error, which the spec says names it, and `RegistryError::Cache`, which names the cache path it could not write to.
- Generated output for fixtures 01–08 must stay byte-identical (`file://` and `none` behaviour is unchanged, including the manifest having no `rev`).
- Docs name no private project and no path outside the repository.
- Pre-commit runs `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings`. Commit with `git commit -F <file>`; messages end with the two attribution lines used by the previous commits on this branch (`git log -1 --format=%B`).
- Exit codes: 1 internal, 3 input invalid, 5 stale (see `ExitCode` in `src/error.rs`).

## Review Focus

1. A tarball entry that escapes the destination (absolute path, `..`, symlink then a file through it): nothing is written outside the temp dir and no `<sha>` entry is created. (Task 2)
2. `fixups update` fails midway (invalid registry fixup at the new commit): `pudu.toml`, `packages.toml` and `community-fixups/` are byte-identical to before. (Task 4)
3. `pudu.toml` with comments, odd spacing and no `registry_rev` key, or the key commented out: the write changes only that key's line. (Task 4)
4. Two pudu processes fetching the same commit: the loser of the rename uses the winner's entry and leaves no temp dir. (Task 2)
5. `buckify` after hand-editing `registry_rev` to another valid hash: exit 5 with the rev reason, and no request (the mock server records zero hits). (Task 3)

---

### Task 1: The pin in config, the manifest and staleness

**Files:**
- Modify: `src/config.rs` (validate, tests), `src/error.rs` (`ConfigError`, `ConfigWarning` wording)
- Modify: `src/fixup/snapshot.rs` (`stage`, `staleness`), their callers in `src/cli/{vendor,context}.rs`, `tests/community.rs` if it calls them

**Interfaces:**
- Produces:
  - `ConfigError::BadRegistryRev { value: String }`: GitHub registry and `registry_rev` not exactly 40 lowercase hex. Exit 3. Help names `pudu fixups update --rev <value>`.
  - `pub fn is_commit_hash(s: &str) -> bool` in `src/config.rs`.
  - `pub fn stage(registry: &Path, shown: &Path, registry_value: &str, rev: Option<&str>, lockfile_names: &BTreeSet<String>, dest: &Path) -> Result<Manifest, Vec<FixupError>>`. Every path placed in a returned `FixupError` is the real path with the `registry` prefix replaced by `shown`. `rev` goes into the manifest.
  - `pub fn staleness(third_party_dir: &Path, registry_value: Option<&str>, rev: Option<&str>, lockfile_names: &BTreeSet<String>) -> io::Result<Vec<String>>`. New reason, emitted right after the registry-value comparison and only when the registry values match: ``the snapshot was taken at `<a>`, but pudu.toml pins `<b>` ``, with `no commit` standing for an absent side.
- Callers pass `shown = registry` and `rev = None` for `file://`; for staleness, `rev = config.fixups.registry_rev` only when the registry is GitHub, else `None`.

- [ ] **Step 1:** Failing unit tests in `src/config.rs`: GitHub + `"v1.2"`, `"ABCDEF…"` (40 upper hex), 39 hex → `BadRegistryRev`; GitHub + 40 lowercase hex → no error; `none` + `"deadbeef"` → no error; GitHub unpinned → still only the warning, whose text now contains `pudu fixups update`. Fix the existing tests that use a short rev with a GitHub registry.
- [ ] **Step 2:** Failing unit tests in `src/fixup/snapshot.rs`: `stage` with `rev = Some(h)` writes `rev` in the manifest and `None` writes none; an invalid registry fixup staged with `shown = Path::new("github.com/a/b@1234567")` yields errors whose rendered text contains `github.com/a/b@1234567/fixups/` and not the temp registry path (cover `RegistryHasNoFixups` and one per-file error); `staleness` returns the rev reason for `Some(a)` vs manifest `b`, `Some(a)` vs manifest none, `None` vs manifest `b`, and nothing when equal.
- [ ] **Step 3:** Run `cargo test --lib config snapshot`; expect the new tests to fail to compile or fail.
- [ ] **Step 4:** Implement. Update callers so the tree builds with unchanged behaviour.
- [ ] **Step 5:** `cargo test` all green; commit `feat: registry_rev must be a commit hash; snapshots record and check it`.

### Task 2: Resolve and fetch (`src/fixup/registry.rs`)

**Files:**
- Create: `src/fixup/registry.rs`; register in `src/fixup/mod.rs`
- Modify: `src/fetch.rs` (extract the shared agent and retry loop), `src/cache.rs` (`pub fn fixups_dir(&self) -> PathBuf` = `<root>/fixups`), `src/error.rs`

**Interfaces:**
- Consumes: `Cache`, `config::is_commit_hash`.
- Produces:
  - In `src/fetch.rs`: `pub fn agent() -> ureq::Agent` (the settings `Fetcher::new` uses today) and `pub fn get_with_retry(agent: &ureq::Agent, url: &str, accept: Option<&str>, limit: u64) -> Result<Vec<u8>, HttpFailure>` where `pub enum HttpFailure { Status(u16), Transport(ureq::Error) }`, with today's backoff and `retryable` rule. `Fetcher` uses both; its behaviour and errors are unchanged.
  - `pub struct GithubRegistry { pub owner: String, pub repo: String }` with `pub fn value(&self) -> String` (`github.com/o/r`) and `pub fn shown(&self, sha: &str) -> PathBuf` (`github.com/o/r@<sha7>`).
  - `pub struct Endpoints { pub api: String, pub codeload: String }`, `Endpoints::from_env()` (the two env vars; set-but-empty is unset; trailing `/` trimmed).
  - `pub fn resolve(agent: &ureq::Agent, ep: &Endpoints, reg: &GithubRegistry, rev: &str, no_network: bool) -> Result<String, RegistryError>`
  - `pub fn fetch(agent: &ureq::Agent, ep: &Endpoints, cache: &Cache, reg: &GithubRegistry, sha: &str, no_network: bool) -> Result<PathBuf, RegistryError>`: returns `<cache>/fixups/<sha>`, which contains `fixups/` (possibly absent when the commit has none).
  - `pub fn unpack_fixups(gz: &[u8], dest: &Path) -> Result<(), ArchiveProblem>` (pure, no network; `dest` exists and is empty).
  - `RegistryError` (thiserror + miette `Diagnostic`, classified in `error::classify`): `NotFound` (404), `RateLimited` (403/429), `HttpStatus`, `Transport`, `BadResolveBody` → exit 1; `NetworkDisabled { registry, sha: Option, cache_path: Option }`, `BadArchive { registry, sha, problem }` → exit 3; `Cache { path, source }` → exit 1.
- Constants: `MAX_ARCHIVE = 64 MiB`, `MAX_UNPACKED = 256 MiB`, `MAX_ENTRIES = 20_000`.

Unpack rules are the spec's "Fetch" list. Read entry paths as bytes from the header, split on `/`, drop the first component; skip entries with no remainder, `pax_global_header`, and anything whose second component is not `fixups`. Do not use `Entry::unpack_in`; create files with `create_new`, mode `0o755` if any execute bit is set, else `0o644`. Count bytes as they are copied, so a lying header cannot pass the limit.

- [ ] **Step 1:** Failing unit tests for `unpack_fixups`, building archives in the test with `tar::Builder` + `flate2` (top dir `repo-<sha>/`, a leading `pax_global_header` entry, a `README.md` outside `fixups/`): files under `fixups/` appear with contents, the exec bit survives, nothing else is written; a symlink entry, a hardlink entry, `fixups/../x`, an entry whose raw path is absolute, more than `MAX_ENTRIES`, and unpacked bytes over the limit are each `Err` (make the limits parameters of an inner function so the tests use small ones). For the escapes, assert nothing exists outside `dest`.
- [ ] **Step 2:** Failing `httpmock` unit tests: `resolve` sends `Accept: application/vnd.github.sha` to `/repos/o/r/commits/main` and returns the body trimmed; a body that is not a hash → `BadResolveBody`; a 40-hex `rev` makes no request (mock hits 0) with and without `no_network`; `"main"` with `no_network` → `NetworkDisabled`; 404 → `NotFound`, 403 → `RateLimited`. `fetch`: first call hits `/o/r/tar.gz/<sha>` once and returns `<cache>/fixups/<sha>`; second call hits zero more; cold + `no_network` → `NetworkDisabled` whose rendered text contains the sha and the cache path; a hostile archive → `BadArchive` and `<cache>/fixups/` holds no `<sha>` and no leftover temp dir; a pre-existing `<sha>` dir created between download and rename (simulate by creating it before calling an inner `install(tmp, final)`) → `Ok`, temp dir gone.
- [ ] **Step 3:** Run `cargo test --lib registry`; expect failures.
- [ ] **Step 4:** Implement; refactor `Fetcher` onto `agent()` / `get_with_retry`.
- [ ] **Step 5:** `cargo test` all green (the existing `fetch.rs` tests must pass untouched); commit `feat: fetch a GitHub fixup registry as a tarball into the cache`.

### Task 3: `pudu vendor` and the offline commands

**Files:**
- Modify: `src/cli/vendor.rs`, `src/cli/context.rs`, `src/cli/fixups.rs`, `src/error.rs`
- Create: `tests/registry_github.rs`

**Interfaces:**
- Consumes: Task 1 and Task 2 interfaces.
- Produces:
  - `pub(crate) fn run_with(config: &Config, lockfile: &Lockfile, opts: VendorOpts) -> Result<()>` in `vendor.rs`, the non-`--check` body of `run`; `pub(crate) struct VendorOpts { pub jobs: usize, pub no_network: bool, pub verbose: bool }`. `run` loads and delegates.
  - `CliError::RegistryUnpinned { value: String }` → exit 3, help names `pudu fixups update`. `pub fn require_pin(config: &Config) -> Result<()>` in `context.rs` (no-op unless GitHub and `registry_rev` is `None`).
  - `reject_git_registry` and `CliError::GitRegistryUnimplemented` are deleted.
  - Test helpers in `tests/registry_github.rs` that Task 4 extends: `fn registry_tarball(dir: &Path, sha: &str) -> Vec<u8>`, `fn project(server: &MockServer, rev: Option<&str>) -> TempDir` (a small project with a lockfile containing the packages the test registry covers, `pudu.toml` with `registry = "github.com/acme/pudu-fixups"`), `fn pudu(dir, server, cache) -> assert_cmd::Command` setting the three env vars. Reuse the lockfile and registry content from `tests/community.rs` / fixture 08's sources rather than inventing new ones; npm tarball requests are served by the same mock server through `[registry] default`.

Behaviour:
- `stage_snapshot` GitHub arm: `require_pin`, `registry::fetch`, then `snapshot::stage(&cache_entry, &reg.shown(sha), &value, Some(sha), …)`.
- `load_fixups_checked`: `require_pin` first, then staleness with the rev. `fixups show` does neither.

- [ ] **Step 1:** Write the failing integration tests: (a) vendor with a pinned GitHub registry writes `community-fixups/` whose files equal those produced by vendoring the same registry directory over `file://`, and whose manifest differs only in `registry` and `rev`; the tarball mock is hit once, and a second `pudu vendor` hits it zero more times; (b) `--no-network` warm passes, cold exits 3 naming the sha and cache path; (c) unpinned: `vendor`, `vendor --check`, `buckify`, `buckify --check` exit 3 mentioning `pudu fixups update`, while `config check` exits 0 with the warning; (d) after a good vendor + buckify, changing `registry_rev` to another hash makes `buckify`, `buckify --check` and `vendor --check` exit 5 with the rev reason and the server sees no new request; (e) an invalid registry fixup at the pinned commit: vendor exits 3 and stderr names `github.com/acme/pudu-fixups@<sha7>/fixups/…` and contains neither the cache dir nor `.pudu-community-`; (f) 404 on the tarball exits 1 with the not-found text; (g) `fixups show <pkg>` works against the vendored snapshot with no request.
- [ ] **Step 2:** Run `cargo test --test registry_github`; expect failures (exit 4 today).
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** `cargo test` all green, including `tests/community.rs` and the fixture tests unchanged; commit `feat: vendor snapshots a pinned GitHub fixup registry`.

### Task 4: `pudu fixups update`, docs

**Files:**
- Create: `src/cli/fixups_update.rs` (register in `src/cli/mod.rs`)
- Modify: `Cargo.toml` (`toml_edit`), `src/cli/mod.rs` (`FixupsCommands::Update { rev: Option<String>, jobs }`, same `--jobs` definition as `Vendor`; `Fixups { command: None }` prints the subcommand help as a usage error instead of the S7/S8 stub), `src/cli/init.rs` (template comment), `src/error.rs`, `tests/registry_github.rs`
- Modify: `README.md`, `docs/superpowers/specs/2026-08-30-pudu-roadmap.md`, `docs/superpowers/TECH_DEBT.md`

**Interfaces:**
- Consumes: `vendor::run_with`, `registry::{resolve, fetch, GithubRegistry, Endpoints}`, `snapshot::{DIR, MANIFEST, Manifest}`, `context::load_lenient`.
- Produces:
  - `pub fn run(rev: Option<String>, jobs: usize, no_network: bool, verbose: bool) -> Result<()>`: the spec's six steps in that order.
  - `pub(crate) fn set_registry_rev(text: &str, sha: &str) -> Result<String, String>`: pure; sets `fixups.registry_rev`, inserting after `registry` when absent, all other bytes unchanged.
  - `pub(crate) struct SnapshotView { rev: Option<String>, index: usize, packages: BTreeMap<String, BTreeMap<String, String>> }` (package → relative file → sha256 hex), `fn read_view(third_party_dir: &Path) -> io::Result<SnapshotView>` (absent directory → empty view), and `pub(crate) fn render_diff(registry: &str, old: &SnapshotView, new: &SnapshotView) -> String` producing exactly the spec's format.
  - `CliError::UpdateNeedsGithubRegistry { value: Option<String> }` → exit 3 (the `file://` text says a local registry is read directly by `pudu vendor`); `CliError::PinWriteFailed { sha, source }` → exit 1, text names the line to put in `pudu.toml`.
- Step 1 of the run: `load_lenient`, then `Config::validate`, drop `ConfigError::BadRegistryRev`, and fail as `load_validated` does on any other error. The pin is written to a temp file beside `pudu.toml` and renamed.

- [ ] **Step 1:** Failing unit tests: `set_registry_rev` on (i) a file with the key, (ii) without it, (iii) with a commented-out `# registry_rev = …` line plus trailing comments and irregular spacing, (iv) no `[fixups]` content beyond `registry`; each asserts the full output string. `render_diff` against the spec's example verbatim, the no-changes line, and `(unpinned)` with index `0 -> n`.
- [ ] **Step 2:** Failing integration tests in `tests/registry_github.rs` (two commits `A`, `B` of the test registry, each with its own tarball mock; `/commits/HEAD` → `B`, `/commits/v1` → `A`): from unpinned, `fixups update` exits 0, stdout is the exact expected diff, `pudu.toml` gains the pin and is otherwise byte-identical, and `buckify --check` afterwards agrees with a fresh `buckify`; from `A` to `B` the diff shows the added, changed and removed packages; `--rev v1` pins `A`; a second run at the same commit prints the `already at` line and changes no file (compare a recursive hash of the project); with `B` containing an invalid fixup, exit 3 and `pudu.toml`, `packages.toml` and `community-fixups/` are byte-identical to before; `registry_rev = "v1"` in `pudu.toml` does not stop `fixups update`; `registry = "none"` and `file://` exit 3; `--no-network --rev <B>` with `B` cached succeeds and with `main` exits 3; `pudu fixups` alone exits 2.
- [ ] **Step 3:** Run; expect failures.
- [ ] **Step 4:** Implement.
- [ ] **Step 5:** Docs. README community section: the GitHub form, the 40-hex pin, `pudu fixups update [--rev]`, the cache location and `--no-network`, public GitHub only. Roadmap: S8b marked done with the spec's scope change (no `gix`, seed repository deferred), specs index row added, exit criteria rewritten to match. TECH_DEBT: rows TD-S8b-01..04 from the spec's list. `init` template comment describes the GitHub form.
- [ ] **Step 6:** `cargo test` all green; commit code as `feat: pudu fixups update moves the registry pin` and docs as `docs: S8b GitHub fixup registry`.
