#!/usr/bin/env bash
# Regenerate the workspace oracle: what a real pnpm install of this fixture
# builds when workspace packages are injected (spec §7).
#
# In a temporary copy of the fixture's workspace files (the `package.json`
# files, the workspace packages' sources, `pnpm-workspace.yaml` and the
# link-form `pnpm-lock.yaml`) this script:
#
# 1. re-resolves the link-form lockfile with `pnpm install --lockfile-only`
#    and fails unless it is byte-identical to the committed one, so the
#    injected form below comes from the same resolution;
# 2. adds `injectWorkspacePackages: true` and `dedupeInjectedDeps: false`
#    to `pnpm-workspace.yaml`, runs `pnpm install --lockfile-only` again,
#    and keeps the result as `pnpm-lock.injected.yaml`, and fails unless its
#    registry packages (the `packages:` keys that are not `file:`) are
#    exactly the link-form lockfile's;
# 3. installs that lockfile with `--frozen-lockfile --ignore-scripts`,
#    `supportedArchitectures` pinned to linux/x64/glibc (the fixture's one
#    platform, `linux-x64` in `pudu.toml`), and records the result as
#    `install-linux-x64.txt`; then the same with `--prod` as
#    `install-prod-linux-x64.txt`. Each install must leave the lockfile as
#    it was.
#
# Listing format, one entry per line, tab-separated, `LC_ALL=C` sorted, after
# `#` header lines naming the pnpm version and flags:
#
#     top    <importer>  <name>   DIR | <link target, verbatim>
#     bin    <importer>  <bin name>
#     store  <store dir>/node_modules/<name>  DIR | <link target, verbatim>
#     hoist  <alias>     <link target, verbatim>
#
# `top` is every entry of `<importer>/node_modules/` but its dot-entries;
# `bin` every name in `<importer>/node_modules/.bin/`; `store` every entry
# of `node_modules/.pnpm/<store dir>/node_modules/` but `.bin` (`DIR` for a
# real directory, a package's own files); `hoist` every entry of
# `node_modules/.pnpm/node_modules/` but `.bin`. Scoped entries appear as
# `@scope/name`.
#
# Why `dedupeInjectedDeps: false` as well: with pnpm's default (`true`), an
# injected workspace package whose dependencies all resolve as they do for
# its own importer is turned back into a `link:`. In this fixture that is
# every one (`app` provides `react` at the version `lib` develops against),
# so the setting alone leaves the lockfile in the link form and the oracle
# would compare nothing. Checked with pnpm 10.21.0: the setting alone only
# adds `injectWorkspacePackages: true` under `settings:`.
#
# pnpm's store, cache and state go to the temporary directory too, so the
# capture touches nothing outside it but the committed outputs, which are
# written only after every step has succeeded. It needs pnpm 10.21.0 on PATH
# and network access to the public npm registry. Run from anywhere:
#     ./tests/fixtures/buck/05-workspace/oracle/capture.sh
set -euo pipefail

PNPM_VERSION=10.21.0
PLATFORM=linux-x64
OS=linux CPU=x64 LIBC=glibc

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SRC="$(dirname "$HERE")"
OUT="$(mktemp -d)"
trap 'rm -rf "$OUT"' EXIT

if [ "$(pnpm --version)" != "$PNPM_VERSION" ]; then
  echo "FATAL: pnpm $(pnpm --version) on PATH; this oracle is pnpm $PNPM_VERSION." >&2
  exit 1
fi

PNPM_FLAGS=(
  "--store-dir=$OUT/store"
  "--config.cache-dir=$OUT/cache"
  "--config.state-dir=$OUT/state"
  "--config.update-notifier=false"
)

# workspace <dir>: the fixture's workspace files, and nothing pnpm made.
workspace() {
  local w="$1"
  mkdir -p "$w"
  cp "$SRC/package.json" "$SRC/pnpm-workspace.yaml" "$SRC/pnpm-lock.yaml" "$w/"
  cp -r "$SRC/packages" "$w/"
  rm -rf "$w"/packages/*/node_modules
}

pnpm_in() {
  local w="$1"
  shift
  ( cd "$w" && pnpm "$@" "${PNPM_FLAGS[@]}" >"$OUT/pnpm.log" 2>&1 ) || {
    cat "$OUT/pnpm.log" >&2
    echo "FATAL: pnpm $* failed in $w" >&2
    exit 1
  }
}

# listing <install dir>: the format described above.
listing() {
  local w="$1" importer dir entry name store
  for importer in . packages/app packages/lib packages/util; do
    dir="$w/$importer/node_modules"
    [ -d "$dir" ] || continue
    for entry in "$dir"/* "$dir"/@*/*; do
      [ -e "$entry" ] || [ -L "$entry" ] || continue
      name="${entry#"$dir"/}"
      case "$name" in @*/* | [!@]*) ;; *) continue ;; esac
      if [ -L "$entry" ]; then
        printf 'top\t%s\t%s\t%s\n' "$importer" "$name" "$(readlink "$entry")"
      else
        printf 'top\t%s\t%s\tDIR\n' "$importer" "$name"
      fi
    done
    if [ -d "$dir/.bin" ]; then
      for entry in "$dir"/.bin/*; do
        [ -e "$entry" ] || [ -L "$entry" ] || continue
        printf 'bin\t%s\t%s\n' "$importer" "${entry##*/}"
      done
    fi
  done

  for store in "$w"/node_modules/.pnpm/*/; do
    store="${store%/}"
    store="${store##*/}"
    [ "$store" = node_modules ] && continue
    dir="$w/node_modules/.pnpm/$store/node_modules"
    for entry in "$dir"/* "$dir"/@*/*; do
      [ -e "$entry" ] || [ -L "$entry" ] || continue
      name="${entry#"$dir"/}"
      case "$name" in @*/* | [!@]*) ;; *) continue ;; esac
      if [ -L "$entry" ]; then
        printf 'store\t%s/node_modules/%s\t%s\n' "$store" "$name" "$(readlink "$entry")"
      else
        printf 'store\t%s/node_modules/%s\tDIR\n' "$store" "$name"
      fi
    done
  done

  dir="$w/node_modules/.pnpm/node_modules"
  if [ -d "$dir" ]; then
    for entry in "$dir"/* "$dir"/@*/*; do
      [ -L "$entry" ] || continue
      name="${entry#"$dir"/}"
      case "$name" in @*/* | [!@]*) ;; *) continue ;; esac
      printf 'hoist\t%s\t%s\n' "$name" "$(readlink "$entry")"
    done
  fi
}

# inject <dir>: the settings that make pnpm record the injected form.
inject() {
  printf 'injectWorkspacePackages: true\ndedupeInjectedDeps: false\n' \
    >> "$1/pnpm-workspace.yaml"
}

# registry_keys <lockfile>: the `packages:` keys that name a registry package,
# which leaves out the injected workspace packages (`<name>@file:<dir>`).
registry_keys() {
  awk '/^[^ #]/ { in_packages = ($0 == "packages:"); next }
    in_packages && /^  [^ ]/ && !/@file:/ { sub(/^  /, ""); sub(/:$/, ""); print }' \
    "$1" | LC_ALL=C sort
}

# install <dir> <output file> [pnpm install flags...]
install() {
  local w="$1" out="$2"
  shift 2
  workspace "$w"
  cp "$OUT/pnpm-lock.injected.yaml" "$w/pnpm-lock.yaml"
  inject "$w"
  cat >> "$w/pnpm-workspace.yaml" <<YAML
supportedArchitectures:
  os:
    - $OS
  cpu:
    - $CPU
  libc:
    - $LIBC
YAML
  pnpm_in "$w" install --frozen-lockfile --ignore-scripts "$@"
  if ! diff -q "$OUT/pnpm-lock.injected.yaml" "$w/pnpm-lock.yaml" >/dev/null; then
    echo "FATAL: pnpm install $* changed the injected lockfile." >&2
    exit 1
  fi
  {
    echo "# pnpm $PNPM_VERSION: pnpm install --frozen-lockfile --ignore-scripts${*:+ $*}"
    echo "# from pnpm-lock.injected.yaml; injectWorkspacePackages: true," \
      "dedupeInjectedDeps: false, supportedArchitectures $OS/$CPU/$LIBC"
    listing "$w" | LC_ALL=C sort
  } > "$out"
}

echo "pnpm $(pnpm --version), node $(node --version)"

# 1. The committed link-form lockfile is what this pnpm resolves.
workspace "$OUT/link"
pnpm_in "$OUT/link" install --lockfile-only
if ! diff -q "$SRC/pnpm-lock.yaml" "$OUT/link/pnpm-lock.yaml" >/dev/null; then
  diff "$SRC/pnpm-lock.yaml" "$OUT/link/pnpm-lock.yaml" >&2 || true
  echo "FATAL: pnpm re-resolves the link-form lockfile differently. Nothing was written." >&2
  exit 1
fi

# 2. The injected form, from the same files with only the settings changed.
workspace "$OUT/injected"
inject "$OUT/injected"
pnpm_in "$OUT/injected" install --lockfile-only
cp "$OUT/injected/pnpm-lock.yaml" "$OUT/pnpm-lock.injected.yaml"
registry_keys "$SRC/pnpm-lock.yaml" > "$OUT/keys.link"
registry_keys "$OUT/pnpm-lock.injected.yaml" > "$OUT/keys.injected"
if [ ! -s "$OUT/keys.link" ]; then
  echo "FATAL: no registry package keys read from the link-form lockfile. Nothing was written." >&2
  exit 1
fi
if ! diff "$OUT/keys.link" "$OUT/keys.injected" >"$OUT/keys.diff"; then
  echo "FATAL: the two lockfiles resolve different registry packages" \
    "(< link-form only, > injected only). Nothing was written." >&2
  grep '^[<>]' "$OUT/keys.diff" >&2
  exit 1
fi

# 3. The installs.
install "$OUT/full" "$OUT/install-$PLATFORM.txt"
install "$OUT/prod" "$OUT/install-prod-$PLATFORM.txt" --prod

echo "  install-$PLATFORM.txt: $(grep -vc '^#' "$OUT/install-$PLATFORM.txt") entries;" \
  "install-prod-$PLATFORM.txt: $(grep -vc '^#' "$OUT/install-prod-$PLATFORM.txt") entries"

# Every step succeeded: only now touch the committed files.
cp "$OUT/pnpm-lock.injected.yaml" "$OUT/install-$PLATFORM.txt" \
  "$OUT/install-prod-$PLATFORM.txt" "$HERE/"
