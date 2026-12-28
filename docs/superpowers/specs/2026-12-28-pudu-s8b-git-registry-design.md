# S8b: a GitHub fixup registry, fetched as a tarball

Status: draft for approval. Follows
[S8a](./2026-12-28-pudu-s8a-community-layering-design.md).

## Intent

S8a made `pudu vendor` snapshot a community fixup registry into the
repository, but only from a local directory (`file:///abs/path`). A registry
is only shared if it can be fetched. S8b lets `[fixups] registry =
"github.com/owner/repo"` work: `pudu vendor` fetches the pinned commit, and
`pudu fixups update` moves the pin and shows what changed.

Everything after the fetch is S8a's: the snapshot, its manifest, the
staleness checks, layering, and `buckify` reading only the repository.

## Scope change from the roadmap

Two parts of the roadmap's S8b entry are dropped, both decided with the
maintainer:

- **No seed repository.** Community fixups are data only (S8a), and the
  packages the seed was to cover mostly need a build step, so a seed fixup
  would carry little and could not be tested against a real build. The
  repository waits until a real fixup exists to put in it.
- **No `gix`.** The registry is fetched as a GitHub tarball over HTTPS with
  the HTTP client, gzip and tar code pudu already uses for npm packages.

## Goals

- `pudu vendor` with a `github.com/owner/repo` registry and a pinned
  `registry_rev` fetches that commit once, caches it, and snapshots from it.
- `pudu fixups update` resolves a new commit, prints what changes in the
  snapshot, re-vendors, and writes the new pin to `pudu.toml`.
- `--no-network` works when the commit is cached and fails clearly when not.
- `buckify`, `buckify --check` and `vendor --check` still never touch the
  network or the cache, and report a snapshot taken at a different commit
  from the pin as stale (exit 5).

## Non-goals

- Git hosts other than GitHub. `pudu.toml` accepts only `github.com/o/r`.
- Private registries (no token, no credentials).
- A tag or branch as the pin.
- Line-level diffs in `fixups update`; `git diff` shows those afterwards.
- The seed repository, and any change to what a community fixup may contain.

## Anti-goals

- pudu must not gain a runtime requirement (`git` on `PATH`) or a large
  dependency tree. It stays one static binary.
- No command other than `vendor` and `fixups update` may read the cache or
  open a socket for the registry.
- `fixups update` must not leave `pudu.toml` pinned to a commit whose
  snapshot was not installed.

## Approaches

1. **GitHub tarball over HTTPS (chosen).** Download
   `codeload.github.com/<o>/<r>/tar.gz/<sha>`, unpack the `fixups/` subtree
   into the cache. One small new dependency (`toml_edit`, for the pin
   write). GitHub only; public repositories only.
2. **`gix`.** Any git host and, later, SSH. Several hundred crates, a longer
   build and a larger binary, for hosts the configuration does not accept.
3. **Shell out to `git`.** Any host and the user's credentials, but pudu
   stops being a single binary with no runtime requirements.

The maintainer chose 1.

## Design

### The pin

- With a GitHub registry, `registry_rev` must be exactly 40 lowercase hex
  characters. Anything else is a configuration error (exit 3) whose help
  names `pudu fixups update --rev <value>` as the way to turn a tag or
  branch into a commit. *(The original design allowed a tag; a tag can move
  and cannot be checked offline.)* The check is in `Config::validate`, so
  `config check` reports it. `fixups update` loads leniently, validates, and
  drops this one error, since it is about to replace the value; every other
  validation error still stops it.
- A GitHub registry with no `registry_rev` stays a `config check` warning
  (the existing "unpinned" warning, reworded to name `pudu fixups update`).
  `pudu vendor`, `vendor --check`, `buckify` and `buckify --check` refuse
  it with a typed error, exit 3, and the same pointer; the check comes
  before the staleness check. `fixups update` accepts it, because it is how
  the first pin is written. `fixups show` checks neither the pin nor
  staleness: it reads the committed snapshot as it does for `file://`
  (TD-S8a-09 already covers that).
- `registry_rev` with `registry = "none"` stays ignored, as today.

### Fetching (`src/fixup/registry.rs`, new)

```
pub struct GithubRegistry { owner, repo }
pub fn resolve(agent, &GithubRegistry, rev: &str) -> Result<String /* sha */>
pub fn fetch(agent, cache: &Cache, &GithubRegistry, sha: &str, no_network: bool)
    -> Result<PathBuf /* <cache>/fixups/<sha> */>
```

**Resolve.** `GET <api>/repos/<owner>/<repo>/commits/<rev>` with
`Accept: application/vnd.github.sha`; the body is the commit hash. `rev`
defaults to `HEAD` (the default branch) and may be a branch, tag or hash.
The body must be 40 lowercase hex or it is an error. A `rev` that is
already 40 lowercase hex is used as is, with no request, online or not (a
commit that does not exist then fails at the fetch with the 404 message).
Any other `rev` under `--no-network` is an error.

**Fetch.** If `<cache>/fixups/<sha>/` exists it is the result (no network,
no re-verification). Otherwise, under `--no-network`, an error naming the
registry, the commit and the cache path. Otherwise `GET
<codeload>/<owner>/<repo>/tar.gz/<sha>`, then unpack:

- The archive's single top-level directory is stripped, whatever its name.
  The `pax_global_header` entry GitHub puts first is ignored.
- Only entries under `fixups/` are written; the rest of the repository is
  skipped without being unpacked.
- Under `fixups/`, an entry that is not a regular file or a directory, or
  whose path has a component other than a normal name, is an error. Nothing
  is written through a symlink and nothing lands outside the destination.
- Executable bits are kept (an overlay file may be a script); no other
  metadata is.
- Limits: 64 MiB compressed, 256 MiB and 20 000 entries unpacked under
  `fixups/`. Past any of them is an error.
- It unpacks into a temporary directory inside `<cache>/fixups/` and renames
  it to `<sha>`. If the rename finds `<sha>` already there (another pudu
  won), the temporary directory is discarded and the existing one used.

A commit with no `fixups/` directory still produces a cache entry (an empty
directory); S8a's `RegistryHasNoFixups` error then reports it, naming the
registry value and commit rather than the cache path.

**Cache layout.** `<cache root>/fixups/<sha>/fixups/<name>/…`, so the cache
entry is exactly the registry directory `snapshot::stage` already reads.
`<cache root>` is `Cache`'s (`PUDU_CACHE_DIR`, else the OS cache directory
plus `pudu`).

**Trust.** The tarball has no checksum to verify (GitHub does not promise
byte-stable archives). What is trusted is TLS to GitHub plus the commit hash
in the URL; what is reviewed is the snapshot diff in the repository. A cache
entry is not re-verified on a hit. Both are recorded as tech debt.

**Endpoints.** `https://api.github.com` and `https://codeload.github.com`,
each overridable by an unadvertised environment variable for the tests
(`PUDU_GITHUB_API_URL`, `PUDU_GITHUB_CODELOAD_URL`), in the manner of
`PUDU_CACHE_DIR`; set-but-empty counts as unset.

**HTTP behaviour.** The agent settings, retry schedule and retryable
statuses are the npm fetcher's (share the code rather than copy it). Errors
are typed. An HTTP status or transport failure exits 1, as the npm ones
do: 404 (and 422, which is how GitHub answers an unknown revision when
resolving) says the repository or revision was not found and that private
repositories are not supported; a body over its size limit is refused at
once, without a retry; 403 or 429 says GitHub's unauthenticated
rate limit may have been reached. A cold cache under `--no-network` exits 3,
as the npm `NetworkDisabled` does. An archive that is refused (hostile entry
or over a limit) exits 3, as an invalid registry fixup does. A `--rev` that is empty or has a `.`,
`..` or empty path segment exits 3 before any request.

### `pudu vendor`

`stage_snapshot` gains the GitHub arm: require the pin, `fetch`, then
`snapshot::stage` from the cache entry. `stage` takes the commit and writes
it as the manifest's `rev` (the field exists since S8a and is `None` for
`file://`). `stage` also takes a display root, in the manner of
`CommunityDir.shown`: every path in an error it returns is written under
that root, which is `github.com/<o>/<r>@<sha7>` for GitHub and the real
directory for `file://`. No diagnostic names the cache path.

`reject_git_registry` and its error are removed.

### Staleness

`snapshot::staleness` also takes the configured commit. A manifest `rev`
different from `registry_rev` (including one present and the other absent)
is a reason: ``the snapshot was taken at `<a>`, but pudu.toml pins `<b>` ``.
Offline, as every S8a reason is.

### `pudu fixups update [--rev <rev>]`

1. Load and validate the configuration and lockfile. The registry must be
   GitHub: `none` and `file://` are exit 3, the latter saying a local
   registry is read directly by `pudu vendor`.
2. `resolve` `--rev` (default `HEAD`) to a commit.
3. If it equals the current pin and the snapshot is not stale: print
   `github.com/<o>/<r> is already at <sha>` and exit 0, changing nothing.
4. `fetch` it, then run the whole of `pudu vendor` with the configuration
   held in memory carrying the new commit: stage, load fixups, plan,
   download, write `packages.toml`, install the snapshot. Any failure
   (a registry fixup that does not validate, a conflict with a local fixup,
   a download) exits as `vendor` would and leaves `pudu.toml` untouched.
   `vendor::run` is split so its body takes a `Config`. Before this step
   `update` computes the new text of `pudu.toml` (step 5), so a file that
   cannot take the pin fails with exit 3 before anything changes, and reads
   the committed snapshot into memory (its manifest, and each package's
   files with a hash each).
5. The new `pudu.toml` text sets `registry_rev = "<sha>"` in the `[fixups]`
   table (or inline table) with `toml_edit`, preserving the rest of the
   file byte for byte, line endings included; the key is added after
   `registry` if absent.
6. As soon as step 4 succeeds, write that text to a temporary file beside
   `pudu.toml` and rename it over `pudu.toml`.
7. Print the diff (below) to stdout: `update` reads the installed snapshot
   the same way as the committed one and compares the two. A broken pipe on
   stdout is ignored and any other write error is returned as an error; in
   neither case is the pin affected.

`--jobs` is accepted as on `vendor`, and the global `--no-network` and
`-v` apply as they do there. There is no `--dry-run`.

If step 6 fails after step 4 succeeded, the error says the snapshot is at
the new commit and names the line to put in `pudu.toml`. If step 7 fails
(reading the new snapshot, or writing the report), the pin is already
written and `pudu.toml` and the snapshot agree; the error says only that
the report could not be produced.

**The diff.** Old and new are compared by the files under each package's
snapshot directory.

```
github.com/acme/pudu-fixups: 1111111 -> 2222222
  added    sharp
  changed  isarray
             fixups.toml
             patches/marker.txt (added)
             patches/old.txt (removed)
  removed  left-pad
registry fixups: 12 -> 14
```

- The header shows 7-character hashes. The old side is the old manifest's
  `rev`, or `(unpinned)` when there is no manifest or it has no `rev` (a
  first pin, or a switch from `file://`). Both sides may be the same hash,
  when a stale snapshot is re-taken at the current pin.
- Package lines are grouped: added, then changed, then removed, each group
  sorted by name; file lines are sorted by path. A changed file has no suffix.
- With no package differences the middle is the single line
  `  no changes to the packages in this lockfile`.
- The last line counts the manifest `index` before and after (`0` when
  there was no snapshot).

### Removals and wording

- `init`'s template comment and `pudu fixups` with no subcommand stop
  saying S8b is unimplemented; `fixups --help` lists `show` and `update`.
- README's community section documents the GitHub form, the pin, `fixups
  update`, the cache, `--no-network`, and that private registries are not
  supported. The roadmap marks S8b done with the scope change above, and
  lists the seed repository as deferred.

## Testing

- No test opens a real socket to GitHub. `tests/registry_github.rs` builds a
  `.tar.gz` in the test from a registry directory (with a top-level
  `repo-<sha>/` directory and files outside `fixups/`) and serves it and the
  resolve endpoint from `httpmock`, with `PUDU_CACHE_DIR` in a temp dir.
- Covered: vendor fetches once and a second run makes no request; the
  snapshot from GitHub equals the snapshot from the same directory over
  `file://` except for `registry` and `rev` in the manifest; `--no-network`
  with a warm cache passes and with a cold cache fails naming commit and
  cache path; an unpinned registry is refused by `vendor` and `buckify`;
  a changed pin makes `buckify` exit 5 without a request; `fixups update`
  from unpinned, to a newer commit (exact diff text), with `--rev <tag>`,
  when already current, and when the new commit's fixup is invalid
  (`pudu.toml` and the snapshot byte-identical to before); `pudu.toml`
  comments and layout survive the pin write; hostile archives (a symlink
  under `fixups/`, `..`, an absolute path, over the limits) are refused and
  leave no cache entry; 404 and 403 messages.
- The Buck fixtures are unchanged: a snapshot is the same whichever way it
  was fetched, and fixture 08 already builds one.
- **Manual, once, before the PR:** run `resolve` and `fetch` against a small
  public GitHub repository to confirm the two URL shapes and the `Accept`
  header behave as the mocks assume. The result is reported in the PR; no
  test depends on it.

## Tech debt to record

- No private registries (token) and no non-GitHub hosts.
- A cache entry is trusted on a hit; the archive has no checksum.
- The cache is never pruned.
- `fixups update` shows file-level differences only.

## Left to the builder

Error type names and exact message wording beyond the lines quoted here;
how the fetcher's agent and retry loop are shared; module layout inside
`src/cli`; the unit-test split.
