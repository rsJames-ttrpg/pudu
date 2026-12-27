# 04-musl

rollup (a dev dependency with one native package per platform and libc),
built for `linux-x64-gnu` and `linux-x64-musl`. The two platforms differ only
in their `abi` constraint, so pudu splits the `node_modules` tree by libc: the
glibc tree holds `@rollup/rollup-linux-x64-gnu`, the musl tree holds
`@rollup/rollup-linux-x64-musl`. CI builds `//:bundle-musl` and the musl tree
on a glibc runner and checks that the musl tree holds only the musl binary,
and that the bundle step, which takes its tree as an execution dependency,
still runs the build machine's glibc rollup.

`//:bundle-spawn` runs rollup with a config that starts `rollup` and `node` by name, so `rollup` is found only because `node_run` puts the tree's `.bin` on `PATH`; `node` is started by name as well.

`pnpm-lock.yaml` and `third-party/js/packages.toml` are produced from this
directory with:

```sh
./capture.sh   # pnpm 10.21.0; PUDU=/path/to/pudu if pudu is not on PATH
```

pnpm against the public registry records no `libc` for the platform packages,
while a registry serving full package metadata does. `capture.sh` therefore
adds two lines, `libc: [glibc]` and `libc: [musl]`, to the two Linux x64
rollup entries and fails unless exactly two are present. Everything else in
the lockfile is pnpm's output.

`//:bundle` and `//:bundle-musl` build only on an x86_64 Linux glibc host: the
execution platform takes the host's CPU and names `os:linux` and `abi:gnu`,
while both arms of the tree's `select()` require x86_64. The fixture therefore
belongs only in the x86_64 `buck2-build` job.

With an untouched lockfile (no `libc` lines) pudu cannot tell the binaries
apart by libc, so the two platforms share one tree holding both binaries.
