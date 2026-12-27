# 09-install-script-error

Pins `esbuild@0.23.0`, whose `packages.toml` row has
`has_install_script = true`, together with `ms@2.1.2`, which has none. The
`pudu.toml` has no `[scripts]` section, so `pudu buckify` must refuse the
package until `esbuild` is added to `[scripts] allow`.

The lockfile and package table are the ones of `02-platform-optional`; the
three platforms are kept so the table matches what pudu expects exactly.
