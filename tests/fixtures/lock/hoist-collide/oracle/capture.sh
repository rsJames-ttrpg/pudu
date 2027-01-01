#!/usr/bin/env bash
# Regenerate the hoist-collide oracles from a real pnpm install.
#
# The committed lockfile is installed frozen, with `--ignore-scripts`, in a
# fresh temporary directory, with `supportedArchitectures` pinned to linux /
# x64 / glibc. If pnpm rewrites the lockfile, the script aborts before writing
# anything. It then writes four files beside itself:
#
# hoist.txt — pnpm's private hoisted directory, `node_modules/.pnpm/node_modules/`,
# in the same format as the `real` fixture's `hoist-<platform>.txt`. One line
# per entry (scoped entries as `@scope/name`, `.bin` skipped):
#
#     <alias>\t<store dir>/node_modules/<name>
#
# where the right-hand side is the symlink's target with its leading `../`
# stripped. An entry whose target leaves `.pnpm/` is a workspace package
# pnpm hoists by name, and is written with the target `WORKSPACE`.
#
# hoist-bin.txt — the hoisted bin directory, `.pnpm/node_modules/.bin/`. One
# line per bin:
#
#     <bin name>\t<store dir>/node_modules/<name>/<path in package>
#
# pnpm writes a shell shim there, not a symlink, so the target is read from
# the shim's text. On POSIX, `@zkochan/cmd-shim` writes the bin's location
# relative to the shim's own directory as `"$basedir/../<alias>/<path>"` on its
# `exec` lines, where `<alias>` is the hoisted entry the bin belongs to. The
# script takes the first such string, splits off `<alias>` (two segments when
# it starts with `@`), resolves it through hoist.txt to
# `<store dir>/node_modules/<name>`, and appends `<path>`. A shim that does not
# have that shape, or names an alias that is not a hoisted registry package,
# aborts the capture rather than being guessed at.
#
# bins.txt — the bin map of every installed package that has one, read from
# its installed `package.json` and normalized as `@pnpm/package-bins` does (a
# string `bin` is named after the package without its scope; `./` and `.`
# segments dropped; a path that leaves the package, or a name that would need
# URL-encoding, ignored). One line per bin:
#
#     <name>@<version>\t<bin name>\t<path in package>
#
# This stands in for the `packages.toml` entries `pudu vendor` would write, so
# the test needs no network. A package whose bins live in `directories.bin`
# aborts the capture: a manifest alone cannot say what they are.
#
# pkg-bins.txt — where each package's own `.bin` links are. For every
# directory of the virtual store but the hoisted one, every name in
# `.pnpm/<store dir>/node_modules/.bin/` (beside the package) and in
# `.pnpm/<store dir>/node_modules/<name>/node_modules/.bin/` (inside it). One
# line per name, its path relative to `.pnpm/`:
#
#     <store dir>/node_modules/.bin/<bin name>
#     <store dir>/node_modules/<name>/node_modules/.bin/<bin name>
#
# Requires pnpm and node on PATH. Run from anywhere:
#     ./tests/fixtures/lock/hoist-collide/oracle/capture.sh
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SRC="$(dirname "$HERE")"
OUT="$(mktemp -d)"
trap 'rm -rf "$OUT"' EXIT

W="$OUT/install"
mkdir -p "$W"
cp -r "$SRC"/. "$W"/
rm -rf "$W/node_modules" "$W"/packages/*/node_modules "$W/oracle"
cat > "$W/pnpm-workspace.yaml" <<'YAML'
packages:
  - "packages/*"
supportedArchitectures:
  os:
    - linux
  cpu:
    - x64
  libc:
    - glibc
YAML
if ! ( cd "$W" && pnpm install --ignore-scripts --frozen-lockfile </dev/null >"$OUT/install.log" 2>&1 ); then
  cat "$OUT/install.log" >&2
  echo "FATAL: pnpm install failed" >&2
  exit 1
fi
if ! diff -q "$SRC/pnpm-lock.yaml" "$W/pnpm-lock.yaml" >/dev/null; then
  echo "FATAL: the lockfile drifted" >&2
  exit 1
fi

HOISTED="$W/node_modules/.pnpm/node_modules"

# hoist.txt, exactly as the `real` fixture's capture-hoist.sh writes it.
for entry in "$HOISTED"/* "$HOISTED"/@*/*; do
  [ -L "$entry" ] || continue
  alias="${entry#"$HOISTED"/}"
  target="$(readlink "$entry")"
  case "$alias" in .bin | .bin/*) continue ;; esac
  # `.pnpm/node_modules/<alias>` climbs to `.pnpm/` with one `../` per path
  # segment of the alias; anything that climbs further, or is absolute,
  # leaves the virtual store and is a workspace package.
  if [ "${target:0:1}" = "/" ]; then
    target=WORKSPACE
  else
    stripped="$target"
    n=0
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
done | LC_ALL=C sort > "$OUT/hoist.txt"

# hoist-bin.txt, from the shims' text (see the header).
for shim in "$HOISTED"/.bin/*; do
  [ -f "$shim" ] || continue
  case "$shim" in *.cmd | *.ps1) continue ;; esac
  name="$(basename "$shim")"
  rel="$(grep -o '"$basedir/\.\./[^"]*"' "$shim" | head -n 1 || true)"
  if [ -z "$rel" ]; then
    echo "FATAL: .bin/$name: no \"\$basedir/../<alias>/<path>\" in the shim" >&2
    exit 1
  fi
  rel="${rel#\"\$basedir/../}"
  rel="${rel%\"}"
  case "$rel" in
    @*) alias="$(cut -d/ -f1-2 <<<"$rel")"; path="$(cut -d/ -f3- <<<"$rel")" ;;
    *) alias="$(cut -d/ -f1 <<<"$rel")"; path="$(cut -d/ -f2- <<<"$rel")" ;;
  esac
  dir="$(awk -F'\t' -v a="$alias" '$1 == a { print $2 }' "$OUT/hoist.txt")"
  if [ -z "$dir" ] || [ "$dir" = WORKSPACE ] || [ -z "$path" ]; then
    echo "FATAL: .bin/$name: alias '$alias' is not a hoisted registry package" >&2
    exit 1
  fi
  printf '%s\t%s/%s\n' "$name" "$dir" "$path"
done | LC_ALL=C sort > "$OUT/hoist-bin.txt"

# bins.txt, from every installed package's own manifest. A package's own
# directory in the virtual store is a real directory; its dependencies beside
# it are symlinks.
node - "$W/node_modules/.pnpm" > "$OUT/bins.unsorted" <<'JS'
const fs = require('fs');
const path = require('path');
const store = process.argv[2];

function commandName(raw) {
  return raw[0] === '@' ? raw.slice(raw.indexOf('/') + 1) : raw;
}
function normalize(rel) {
  const out = [];
  for (const part of rel.split('/')) {
    if (part === '' || part === '.') continue;
    if (part === '..') { if (out.pop() === undefined) return null; continue; }
    out.push(part);
  }
  return out.length ? out.join('/') : null;
}

for (const dir of fs.readdirSync(store)) {
  if (dir === 'node_modules' || dir === 'lock.yaml') continue;
  const nm = path.join(store, dir, 'node_modules');
  const candidates = [];
  for (const e of fs.readdirSync(nm)) {
    if (e === '.bin') continue;
    if (e.startsWith('@')) {
      for (const s of fs.readdirSync(path.join(nm, e))) candidates.push(`${e}/${s}`);
    } else {
      candidates.push(e);
    }
  }
  for (const c of candidates) {
    const p = path.join(nm, c);
    if (fs.lstatSync(p).isSymbolicLink()) continue;
    const m = JSON.parse(fs.readFileSync(path.join(p, 'package.json'), 'utf8'));
    if (m.bin === undefined || m.bin === null) {
      if (m.directories && m.directories.bin) {
        console.error(`FATAL: ${m.name}@${m.version} has directories.bin`);
        process.exit(1);
      }
      continue;
    }
    const pairs = typeof m.bin === 'string'
      ? [[m.name, m.bin]]
      : (typeof m.bin === 'object' ? Object.entries(m.bin) : []);
    for (const [rawName, rawPath] of pairs) {
      if (typeof rawPath !== 'string') continue;
      const name = commandName(rawName);
      if (name !== encodeURIComponent(name) && name !== '$') continue;
      const rel = normalize(rawPath);
      if (rel === null) continue;
      process.stdout.write(`${m.name}@${m.version}\t${name}\t${rel}\n`);
    }
  }
}
JS
LC_ALL=C sort "$OUT/bins.unsorted" > "$OUT/bins.txt"

# pkg-bins.txt: the `.bin/` beside and inside each package (see the header).
# The package's own directory is the entry that is not a symlink.
STORE="$W/node_modules/.pnpm"
for dir in "$STORE"/*/node_modules; do
  [ "$dir" = "$STORE/node_modules/node_modules" ] && continue
  bin_dirs=("$dir/.bin")
  for pkg in "$dir"/* "$dir"/@*/*; do
    [ -d "$pkg" ] && [ ! -L "$pkg" ] || continue
    # A bare scope directory; its packages are the second glob's.
    case "${pkg##*/}" in @*) continue ;; esac
    bin_dirs+=("$pkg/node_modules/.bin")
  done
  for bin_dir in "${bin_dirs[@]}"; do
    for bin in "$bin_dir"/*; do
      [ -e "$bin" ] || [ -L "$bin" ] || continue
      printf '%s\n' "${bin#"$STORE"/}"
    done
  done
done | LC_ALL=C sort > "$OUT/pkg-bins.txt"
[ -s "$OUT/pkg-bins.txt" ] || { echo "FATAL: no package bin links found. Nothing was written." >&2; exit 1; }

echo "pnpm $(pnpm --version), node $(node --version)"
echo "  hoist.txt: $(wc -l < "$OUT/hoist.txt") entries;" \
  "hoist-bin.txt: $(wc -l < "$OUT/hoist-bin.txt") bins;" \
  "bins.txt: $(wc -l < "$OUT/bins.txt") bins;" \
  "pkg-bins.txt: $(wc -l < "$OUT/pkg-bins.txt") links"

# Everything was captured: only now touch the committed files.
cp "$OUT/hoist.txt" "$OUT/hoist-bin.txt" "$OUT/bins.txt" "$OUT/pkg-bins.txt" \
  "$HERE"/
