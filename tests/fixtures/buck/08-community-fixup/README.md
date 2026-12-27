# 08-community-fixup

The community fixup layer, built and run under Buck2. `registry/fixups/` is a
stand-in for a shared fixup registry. `pudu vendor` copied the fixups for the
lockfile's packages from it into `third-party/js/community-fixups/` (committed,
with `snapshot.toml`); `pudu buckify` reads only that snapshot and the local
fixups in `third-party/js/fixups/`, never `registry/`.

| package | layers |
|---|---|
| `isarray` | community only: `overlay` adds `pudu-community.js`, which the app prints; `labels` entry `pudu:community-fixture` |
| `@jridgewell/gen-mapping` | both. Community: `omit_deps` of `@jridgewell/set-array`, `overlay` (marker and probe), `bin` `community-probe`, label `community`. Local: `bin` `local-probe` replaces the community bin map (`.bin/local-probe` exists, `.bin/community-probe` does not); label `local` is unioned with the community one; the community `omit_deps` and overlay survive |
| `semver` | community has an overlay and a label; the local fixup sets `replace_community = true`, so neither applies and the app finds no `pudu-community.js` |

`pudu.toml` names `registry = "file:///pudu-fixture-registry"`, a placeholder:
nothing run in CI reads it. `pudu vendor` itself was run on a copy whose
`registry` pointed at `registry/`; the test
`the_committed_fixture_snapshot_matches_its_registry` repeats that and fails
if the committed snapshot differs in anything but the manifest's `registry`
line. Never edit `community-fixups/` by hand: change `registry/` and re-run
that vendor step.

`fixups-show-community.expected`, `fixups-show-both.expected` and
`fixups-show-replaced.expected` are the output of `pudu fixups show` for
`isarray`, `@jridgewell/gen-mapping` and `semver`. The platforms are those of
`07-local-fixup`; CI builds this fixture on Linux only.
