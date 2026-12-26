# 06-layout

Four supported layouts in one Buck cell, built and run by CI:

- **`pudu.toml` below the cell root.** The cell root is this directory;
  `pudu.toml`, the lockfile and the workspace are in `apps/web`, and
  `[buck] package_prefix = "apps/web"` puts that path in front of every
  generated label (`//apps/web/third-party/js:…`). Nothing is generated under
  `//third-party/js`.
- **A shared toolchain file.** `[buck] toolchain_bzl` names
  `//build/node:toolchains.bzl`, which defines `NodeToolchainInfo` and the
  toolchain rule. There is no `apps/web/third-party/js/toolchains.bzl`, and
  `toolchains/BUCK` holds only the genrule toolchain: no `toolchains//:node`.
- **A custom Node toolchain.** `[buck] node_toolchain` names
  `root//build/node:custom`, whose Node is `build/node/node-wrapper.sh`: the
  runner's `node` with `PUDU_FIXTURE_NODE=custom` set. `buck2 run
  //apps/web/packages/app:main` prints `ms ok` and `node custom`, which shows
  the app found its dependency and ran under this toolchain.
- **An importer with only dev dependencies.** `packages/tools` has `ms` as a
  dev dependency and nothing else, so
  `//apps/web/third-party/js:packages_tools_node_modules_prod` builds an empty
  tree.

`apps/web/pnpm-lock.yaml` and `apps/web/third-party/js/packages.toml` are real
tool output, produced from `apps/web` with:

```sh
pnpm install --lockfile-only   # pnpm 10.21.0
pudu vendor
```
