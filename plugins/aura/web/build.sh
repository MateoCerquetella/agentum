#!/usr/bin/env bash
# Aura's renderer (BB Aura's Capy layer, see THIRD_PARTY_NOTICES.md) into the app's assets: prints its
# file name for index.html. Needs Bun (no packages: the sources import only each other).
set -euo pipefail
cd "$(dirname "$0")"
out=${1:?expected absolute output directory}
mkdir -p "$out"
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
bun build src/main.ts --minify --target browser --outfile "$scratch/aura.js" >&2
name=aura-$(sha256sum "$scratch/aura.js" | cut -c1-10).js
mv "$scratch/aura.js" "$out/$name"
printf '%s\n' "$name"
