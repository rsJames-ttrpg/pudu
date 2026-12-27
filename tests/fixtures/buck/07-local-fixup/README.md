# 07-local-fixup

Fixups, built and run under Buck2. The app's lockfile is three registry
packages; their `fixups.toml` files are under `third-party/js/fixups/`.

| package | fixup |
|---|---|
| `@jridgewell/gen-mapping` | `overlay` (adds `pudu-marker.js`, which the app prints); `omit_deps` of `@jridgewell/set-array` (nothing else needs it, so it is not in the tree); on macOS `omit_deps` of `@jridgewell/sourcemap-codec` (`cfg(target_os)`) |
| `semver` | `bin` replaces the bin map, so `.bin/semver-fixup` exists and `.bin/semver` does not (`cfg(version)`) |
| `isarray` | `exclude_platforms = ["darwin-arm64"]`; `visibility` limited to `//packages/...`; a `labels` entry |

`pudu.toml` declares `linux-x64-gnu` and `darwin-arm64`. Linux builds take no
`--target-platforms`; `//platforms:darwin-arm64` cross-configures the macOS
tree on a Linux host. `fixups-show.expected` is the output of
`pudu fixups show @jridgewell/gen-mapping`. CI builds this fixture on Linux
only.
