#!/usr/bin/env bash
# Regenerate the per-platform hoisting oracles.
#
# Each `hoist-<platform>.txt` is the exact content of pnpm's private hoisted
# directory, `node_modules/.pnpm/node_modules/`, after installing this
# fixture's lockfile with `supportedArchitectures` pinned to one platform;
# `hoist-prod-<platform>.txt` is the same after a `--prod` install. One line
# per entry (scoped entries as `@scope/name`, `.bin` skipped):
#
#     <alias>\t<store dir>/node_modules/<name>
#
# where the right-hand side is the symlink's target with its leading `../`
# stripped. An entry whose target lies outside `.pnpm/` is a workspace
# package pnpm hoists by name; its target is written as `WORKSPACE` so
# `tests/hoist_oracle.rs` can exclude it explicitly rather than by accident.
#
# The install is the one `capture.sh` does, platform for platform. Before
# writing anything, this script checks that the full install's `.pnpm/`
# listing is byte-identical to the committed `<platform>.txt`: if it is not,
# the pnpm or node version differs from the one recorded in ../README.md, and
# a hoisting oracle from one version beside a pruning oracle from another is
# silently wrong. It then aborts without writing a single file.
#
# Requires pnpm and node on PATH. Run from anywhere:
#     ./tests/fixtures/lock/real/oracle/capture-hoist.sh
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SRC="$(dirname "$HERE")"
OUT="$(mktemp -d)"
trap 'rm -rf "$OUT"' EXIT

# install <dir> <os> <cpu> <libc> [pnpm install flags...]
install() {
  local w="$1" os="$2" cpu="$3" libc="$4"
  shift 4
  cp -r "$SRC"/. "$w"/
  rm -rf "$w/node_modules" "$w"/packages/*/node_modules "$w/oracle"
  cat > "$w/pnpm-workspace.yaml" <<YAML
packages:
  - "packages/*"
supportedArchitectures:
  os:
    - $os
  cpu:
    - $cpu
  libc:
    - $libc
YAML
  ( cd "$w" && pnpm install --ignore-scripts --frozen-lockfile "$@" >/dev/null 2>&1 )
  if ! diff -q "$SRC/pnpm-lock.yaml" "$w/pnpm-lock.yaml" >/dev/null; then
    echo "FATAL: the lockfile drifted capturing $os/$cpu/$libc $*" >&2
    exit 1
  fi
}

# The virtual-store listing, exactly as capture.sh writes it.
store_listing() {
  ls "$1/node_modules/.pnpm" | grep -vx 'node_modules' | grep -vx 'lock.yaml' \
    | LC_ALL=C sort
}

# hoisted <install dir>: one `<alias>\t<target>` line per hoisted entry.
hoisted() {
  local dir="$1/node_modules/.pnpm/node_modules"
  local entry alias target
  for entry in "$dir"/* "$dir"/@*/*; do
    [ -L "$entry" ] || continue
    alias="${entry#"$dir"/}"
    target="$(readlink "$entry")"
    case "$alias" in .bin | .bin/*) continue ;; esac
    # `.pnpm/node_modules/<alias>` climbs to `.pnpm/` with one `../` per
    # path segment of the alias; anything that climbs further, or is
    # absolute, leaves the virtual store and is a workspace package.
    if [ "${target:0:1}" = "/" ]; then
      target=WORKSPACE
    else
      local stripped="$target" n=0 segments
      segments=$(( $(tr -cd '/' <<<"$alias" | wc -c) + 1 ))
      while [ "${stripped:0:3}" = "../" ]; do
        stripped="${stripped:3}"
        n=$((n + 1))
      done
      if [ "$n" -ne "$segments" ]; then
        target=WORKSPACE
      else
        target="$stripped"
      fi
    fi
    printf '%s\t%s\n' "$alias" "$target"
  done | LC_ALL=C sort
}

capture() {
  local name="$1" os="$2" cpu="$3" libc="$4"
  local full prod
  full="$(mktemp -d "$OUT/full.XXXXXX")"
  prod="$(mktemp -d "$OUT/prod.XXXXXX")"

  install "$full" "$os" "$cpu" "$libc"
  if ! store_listing "$full" | diff -q - "$HERE/$name.txt" >/dev/null; then
    echo "FATAL: $name: the .pnpm listing differs from the committed $name.txt." >&2
    echo "       pnpm $(pnpm --version) / node $(node --version) is not the version" >&2
    echo "       recorded in ../README.md. Nothing was written." >&2
    exit 1
  fi
  hoisted "$full" > "$OUT/hoist-$name.txt"

  install "$prod" "$os" "$cpu" "$libc" --prod
  if [ -n "$(store_listing "$prod" | LC_ALL=C comm -23 - "$HERE/$name.txt")" ]; then
    echo "FATAL: $name: the --prod install created directories the full one did not." >&2
    exit 1
  fi
  hoisted "$prod" > "$OUT/hoist-prod-$name.txt"

  rm -rf "$full" "$prod"
  echo "  hoist-$name.txt: $(wc -l < "$OUT/hoist-$name.txt") entries;" \
    "hoist-prod-$name.txt: $(wc -l < "$OUT/hoist-prod-$name.txt") entries"
}

echo "pnpm $(pnpm --version), node $(node --version)"
capture linux-x64-gnu   linux  x64   glibc
capture linux-x64-musl  linux  x64   musl
capture linux-arm64-gnu linux  arm64 glibc
capture darwin-arm64    darwin arm64 glibc

# Every platform matched: only now touch the committed files.
cp "$OUT"/hoist-*.txt "$HERE"/
