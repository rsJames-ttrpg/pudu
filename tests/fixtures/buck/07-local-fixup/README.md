# 07-local-fixup

Fixups, built and run under Buck2. The app's lockfile is three registry
packages and their dependencies; their `fixups.toml` files are under `third-party/js/fixups/`.

| package | fixup |
|---|---|
| `@jridgewell/gen-mapping` | `overlay` (adds `pudu-marker.js`, which the app prints); `omit_deps` of `@jridgewell/set-array` (nothing else needs it, so it is not in the tree); on macOS `omit_deps` of `@jridgewell/sourcemap-codec` (`cfg(target_os)`); `bin` `gen-mapping-probe` runs the overlay's `probe.js` (used by the `node_run` target `//packages/app:env`) |
| `semver` | `bin` replaces the bin map, so `.bin/semver-fixup` exists and `.bin/semver` does not (`cfg(version)`); `runtime_env` `PUDU_PROBE_FILE` locates `//replacements:probe.txt`, which `extra_deps` keeps built and present |
| `@jridgewell/resolve-uri` | `replace_with = "//replacements:resolve-uri"`: a genrule directory whose `index.js` carries a marker the app prints; no `packages.toml` row, no `npm_package` target |
| `isarray` | `exclude_platforms = ["darwin-arm64"]`; `visibility` limited to `//packages/...`; a `labels` entry |

`pudu.toml` declares `linux-x64-gnu` and `darwin-arm64`. Linux builds take no
`--target-platforms`; `//platforms:darwin-arm64` cross-configures the macOS
tree on a Linux host. `fixups-show.expected`, `fixups-show-replace.expected` and
`fixups-show-env.expected` are the output of `pudu fixups show` for
`@jridgewell/gen-mapping`, `@jridgewell/resolve-uri` and `semver`. CI builds this fixture on Linux
only.
