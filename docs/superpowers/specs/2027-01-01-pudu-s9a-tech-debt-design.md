# S9a — tech-debt cleardown: design

## Intent

The ledger (`docs/superpowers/TECH_DEBT.md`) had 64 open rows: 14 parked on S9,
48 unscheduled, 2 on stages that have shipped. A ledger that long stops being
read. This piece sorts every open row into one of three piles, fixes the first
pile, and leaves no row targeted at a stage.

## Goals

- Fix the 12 rows listed under "Fix now".
- Mark 26 rows `accepted`: correct behaviour or a deliberate limit, no work
  intended.
- Keep 26 rows open, each with a `target` that names the event that would make
  it worth doing (two of them merged into one row).

## Non-goals

- No new feature. Private registries, overlays for tools that write into
  `node_modules`, `engines`, configurable hoisting and the seed repository all
  stay open.
- Windows support.
- The launch items of S9 (README rewrite, quickstart fixture, release notes).

## Anti-goals

- Closing a row whose fix is not in the same pull request.
- Tightening a check so far that a `pudu.toml` or fixup that works today stops
  working.

## Approaches

1. **One cleanup pull request for the 12 fixes plus the ledger edit** — chosen.
   The fixes are small and independent, and the ledger must change in the same
   commit range as the code.
2. One pull request per row. Twelve reviews for changes of a few lines each.
3. Ledger edit only, fixes later. Leaves the one user-facing bug (TD-S7b-01)
   in place.

## Fix now

| Row | Behaviour after the fix |
|---|---|
| TD-S0-01 | The error reads `` `pudu.toml` has no `[platforms.<name>]` table ``; the help is unchanged. |
| TD-S0-04 | A `[registry]` key that is not `default` and does not start with `@` reads `` `[registry]` key `<key>` is neither `default` nor a scope starting with `@` ``, with help `` a `[registry]` key is `default` or an npm scope such as `@myorg` ``. |
| TD-S7b-04 | `config::is_buck_label` refuses a label with whitespace, with more than one `:`, or with an empty, `.` or `..` path segment. A leading `@` is still passed to Buck (not measured against the pinned buck2). |
| TD-S7a-04 | The lifecycle-script gate asks only about packages placed in at least one tree on at least one platform. An allow entry that names only unplaced packages is reported as unused. |
| TD-S7b-05 | One `runtime_env` conflict (same variable, same two packages, same two values) is one error. It names the first tree and platform it was found in and says how many more trees have it. |
| TD-S8a-09 | `pudu fixups show` prints a warning on stderr when the community snapshot is stale, with the staleness reason and `pudu vendor` as the remedy, and still exits 0. `pudu debug` is unchanged. |
| TD-S8b-05 | Every byte decompressed from a registry archive counts against `MAX_UNPACKED`, whether or not the entry is under `fixups/`. Going over is `BadArchive`. |
| TD-S8b-06 | `pudu fixups update` writes the pin to the file a symlinked `pudu.toml` points at; the link stays a link. |
| TD-S7b-01 | `buck2 run` of a `node_binary` (and `buck2 test` of a `node_test`) works from any directory inside the project. The process keeps the caller's working directory. `$(location ...)` values in `runtime_env` resolve the same way. |
| TD-S5.6a-15 | Tree composition moves out of `cli::buckify::run` into a library function that `buckify` and `tests/workspace_oracle.rs` both call. |
| TD-S5.6a-11 | `tests/fixtures/buck/05-workspace/oracle/capture.sh` fails when the injected lockfile's registry package set differs from the link-form lockfile's. |
| TD-S5.6f-01 | A capture from a real pnpm install records where dependency bins are linked, and a test compares pudu's plan with it. If pudu is wrong, the fix is in scope when it is local to bin placement; otherwise the row stays open with what the capture showed. |

## Accepted (26)

TD-S0-05, TD-S1-01, TD-S1-03, TD-S1-06, TD-S2-04, TD-S5-08, TD-S5.5-07,
TD-S5.6a-04, TD-S5.6a-08, TD-S5.6a-10, TD-S7a-01, TD-S7a-02, TD-S7a-03,
TD-S7b-02, TD-S7b-03, TD-S8a-02, TD-S8a-04, TD-S8a-06, TD-S8a-07, TD-S8a-08,
TD-S8b-02, TD-S8b-03, TD-S8b-04, TD-S8b-07, TD-S8b-08, TD-S8b-09.

## Kept open, by trigger (26 rows, 25 after the merge)

| Target | Rows |
|---|---|
| `buck2 pin bump` | TD-S4-02 and TD-S5.5-10, merged into TD-S4-02 |
| `remote execution` | TD-S5-01 |
| `a tool writes into node_modules` | TD-S5-02, TD-S5.5-02, TD-S5.6d-01 |
| `private registry` | TD-S3-01, TD-S8b-01 |
| `before the seed repository` | TD-S8a-01, TD-S8a-03, TD-S8a-05 |
| `a real workspace hits it` | TD-S2-02, TD-S5.5-03, TD-S5.6a-02, -03, -05, -07, -09, -13, -14, -16, -17, -18 |
| `shows up as slow` | TD-S5.6a-01, TD-S7a-05 |
| `next packages.toml format change` | TD-S5.5-05 |

TD-S5.6a-14 says pudu has no semver range evaluation; it has had the `semver`
crate since S7a, with cargo syntax, so the row's wording is corrected to say
what is missing is npm range syntax.

## Constraints

- This repository is public: no private project name and no path outside the
  repository in any committed file.
- Generated files are never hand-edited; pudu never runs pnpm in product code
  (capture scripts and tests may).
- CI pins buck2 and the prelude at `2026-08-22`; a change to the generated
  rules must be checked under that pin.

## Left to the builder

The name and signature of the shared tree-composition function, how the
launcher finds the project root, and which capture fixture records the bin
locations.
