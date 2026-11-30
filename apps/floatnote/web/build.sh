#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
platform=${1:?expected browser or native}
out=${2:?expected absolute output directory}
mkdir -p "$out"
if [[ "$platform" == browser ]]; then
    scratch=$(mktemp -d)
    trap 'rm -rf "$scratch"' EXIT
    hash() { sha256sum "$1" | cut -c1-10; }
    bun build src/main.js --loader .css:text --loader .html:text --minify --outfile "$scratch/editor.js" >&2
    editor=floatnote-$(hash "$scratch/editor.js").js
    sed "s|./editor-main.js|./$editor|" src/browser.js > "$scratch/panel.js"
    panel=floatnote-panel-$(hash "$scratch/panel.js").js
    mv "$scratch/editor.js" "$out/$editor"
    mv "$scratch/panel.js" "$out/$panel"
    printf '%s\n' "$panel"
else
    bun build src/native.js --loader .css:text --loader .html:text --minify --outfile "$out/floatnote.js"
    cp src/native.html "$out/index.html"
fi
