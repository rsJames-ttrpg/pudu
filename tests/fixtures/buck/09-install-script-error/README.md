# 09-install-script-error

One platform (`linux-x64`) and one direct dependency, `esbuild@0.23.0`. Its
`packages.toml` row has `has_install_script = true`; the `@esbuild/linux-x64`
package it pulls in as an optional dependency has none. `pudu.toml` has no
`[scripts]` section, so `pudu buckify` must refuse `esbuild@0.23.0` until
`esbuild` is added to `[scripts] allow`.

`tests/script_gate.rs` copies this directory and pins the error byte for byte,
that `buckify --check` fails the same way, and that listing `esbuild` lets
`buckify` succeed.
