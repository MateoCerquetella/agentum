#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
platform=${1:?expected browser or native}
out=${2:?expected absolute output directory}
mkdir -p "$out"
if [[ "$platform" == webkit ]]; then
    bun build src/webkit.js --loader .html:text --minify --format=iife --outfile "$out/floatnote.js"
    sed 's/ type="module"//' src/native.html > "$out/index.html"
    cat src/fonts.css src/style.css > "$out/floatnote.css"
    # The Notes window (app.js): the same bundle, its own page and styles.
    cp src/notes-window.html "$out/notes.html"
    cat src/fonts.css src/app.css > "$out/app.css"
    # Agentum's fonts (fonts.css), from the hub's public files.
    mkdir -p "$out/fonts"
    cp ../../../crates/agentum/public/JetBrainsMono-Regular.woff2 ../../../crates/agentum/public/fonts/geist-latin-wght-normal.woff2 \
        ../../../crates/agentum/public/fonts/geist-mono-latin-wght-normal.woff2 ../../../crates/agentum/public/fonts/InterVariable.woff2 "$out/fonts/"
    cp src/notes.css "$out/notes.css"
elif [[ "$platform" == browser ]]; then
    scratch=$(mktemp -d)
    trap 'rm -rf "$scratch"' EXIT
    hash() { sha256sum "$1" | cut -c1-10; }
    bun build src/web.js --loader .html:text --minify --outfile "$scratch/editor.js" >&2
    editor=floatnote-$(hash "$scratch/editor.js").js
    style=floatnote-$(hash src/style.css).css
    sed -e "s|./editor-main.js|./$editor|" -e "s|/assets/floatnote.css|/assets/$style|" src/browser.js > "$scratch/panel.js"
    cp src/style.css "$out/$style"
    panel=floatnote-panel-$(hash "$scratch/panel.js").js
    mv "$scratch/editor.js" "$out/$editor"
    mv "$scratch/panel.js" "$out/$panel"
    printf '%s\n' "$panel"
else
    bun build src/native.js --loader .html:text --minify --outfile "$out/floatnote.js"
    cp src/native.html "$out/index.html"
    cp src/style.css "$out/floatnote.css"
fi
