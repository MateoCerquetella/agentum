#!/usr/bin/env bash
# CI, before saving a build cache: drop what the next run rebuilds anyway (the workspace's own
# crates, test binaries, coverage data), so the cache holds only dependencies and restores fast.
set -euo pipefail
cd "$(dirname "$0")/.."
names=$(cargo metadata --no-deps --format-version 1 | jq -r '.packages[] | .name, .targets[].name' | sort -u)
find target -type d \( -name deps -o -name .fingerprint -o -name build \) -prune -print | while read -r d; do
  for n in $names; do
    u=${n//-/_}
    rm -rf "$d/$n"-* "$d/$u"-* "$d/lib$u"-*
    rm -f "$(dirname "$d")/$n" "$(dirname "$d")/$u" "$(dirname "$d")/$n.d" "$(dirname "$d")/$u.d"
  done
done
rm -rf target/llvm-cov target/nextest target/llvm-cov-target/*.profraw target/llvm-cov-target/*.profdata
du -sh target
