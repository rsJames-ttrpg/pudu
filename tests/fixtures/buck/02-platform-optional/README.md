# 02-platform-optional

esbuild (a dev dependency with one native package per platform) and `ms` (a
production dependency), built for `linux-x64`, `linux-arm64` and
`darwin-arm64`. CI builds the arm64 targets in `BUCK` on an x86_64 runner and
checks that the trees hold the right platform's esbuild, that the bundle step
still runs the build machine's esbuild, and that the production tree leaves
esbuild out. Two more jobs build natively, on Linux arm64 and on macOS arm64.

`pnpm-lock.yaml` and `third-party/js/packages.toml` are real tool output,
produced from this directory with:

```sh
pnpm install --lockfile-only   # pnpm 10.21.0
pudu vendor
```

pnpm records every `@esbuild/*` package in the lockfile whatever the host, so
no `supportedArchitectures` setting is needed.
