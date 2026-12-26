#!/usr/bin/env bash
# Regenerates pnpm-lock.yaml and third-party/js/packages.toml. Needs pnpm
# 10.21.0, GNU sed, and the pudu binary in $PUDU (default: pudu on PATH).
#
# pnpm run against the public registry records no `libc` for the platform
# packages, while a registry serving full package metadata does. The two
# `libc` lines are therefore added by hand below, so the lockfile looks as it
# would from such a registry. The script fails unless exactly two are present.
set -euo pipefail
cd "$(dirname "$0")"

rm -f pnpm-lock.yaml
pnpm install --lockfile-only --ignore-scripts

for pair in 'gnu:glibc' 'musl:musl'; do
  abi=${pair%%:*}
  libc=${pair##*:}
  sed -i "/^packages:/,\$ { /^  '@rollup\/rollup-linux-x64-${abi}@4.40.0':/,/^$/ s/^    os: \[linux\]\$/&\n    libc: [${libc}]/ }" pnpm-lock.yaml
done

if [ "$(grep -c 'libc: \[' pnpm-lock.yaml)" != 2 ]; then
  echo "capture.sh: expected exactly two libc lines in pnpm-lock.yaml" >&2
  exit 1
fi

"${PUDU:-pudu}" vendor
