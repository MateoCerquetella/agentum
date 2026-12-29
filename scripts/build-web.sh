#!/bin/bash
# Build the web app (Leptos → WebAssembly) into crates/agentum-web/dist/, which the hub embeds.
# Needs: the wasm32-unknown-unknown target, wasm-bindgen-cli (same version as the wasm-bindgen
# crate in Cargo.lock) and wasm-opt (binaryen) and Bun for the Floatnote bundle.
set -euo pipefail
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
cd "$(dirname "$0")/.."
# Floatnote's lockfile needs Bun 1.4.5 or newer; an older one fails late with an unclear error.
bun_v=$(bun --version 2>/dev/null || echo 0)
[ "$(printf '%s\n1.4.5\n' "$bun_v" | sort -V | head -1)" = 1.4.5 ] || { echo "build-web.sh: needs Bun 1.4.5 or newer (found $bun_v): run bun upgrade, or put a newer bun first on PATH" >&2; exit 1; }
WEB=crates/agentum-web
DIST=$WEB/dist
TARGET_DIR=${CARGO_TARGET_DIR:-target}
# erase_components: Leptos type-erases component views (much smaller wasm, faster builds).
RUSTFLAGS="${RUSTFLAGS:-} --cfg erase_components" cargo build -p agentum-web --target wasm32-unknown-unknown --profile wasm
rm -rf "$DIST" && mkdir -p "$DIST/assets"
wasm-bindgen --target web --no-typescript --out-dir "$DIST/tmp" --out-name agentum "$TARGET_DIR/wasm32-unknown-unknown/wasm/agentum-web.wasm"
wasm-opt -Oz --enable-reference-types --strip-debug --enable-bulk-memory --enable-nontrapping-float-to-int --enable-sign-ext --enable-mutable-globals -o "$DIST/tmp/agentum_bg.opt.wasm" "$DIST/tmp/agentum_bg.wasm"
# Check the same table operation the generated JS performs during startup.
AGENTUM_WASM_BUILD_DIR="$DIST/tmp" bun -e '
for (const name of ["agentum_bg.wasm", "agentum_bg.opt.wasm"]) {
  const bytes = await Bun.file(process.env.AGENTUM_WASM_BUILD_DIR + "/" + name).arrayBuffer();
  const module = new WebAssembly.Module(bytes);
  const imports = {};
  for (const { module: namespace, name } of WebAssembly.Module.imports(module)) {
    (imports[namespace] ??= {})[name] = () => {};
  }
  const { exports } = new WebAssembly.Instance(module, imports);
  console.log("Checking browser externref table in " + name);
  exports.__wbindgen_externrefs.set(0, undefined);
}'
hash() { sha256sum "$1" | cut -c1-10; }
WASM=agentum-$(hash "$DIST/tmp/agentum_bg.opt.wasm").wasm
mv "$DIST/tmp/agentum_bg.opt.wasm" "$DIST/assets/$WASM"
JS=agentum-$(hash "$DIST/tmp/agentum.js").js
mv "$DIST/tmp/agentum.js" "$DIST/assets/$JS"
rm -rf "$DIST/tmp"
# One stylesheet: fonts, the base (index.css), then every other file.
CSSF=$(mktemp)
cat "$WEB/style/fonts.css" "$WEB/style/index.css" > "$CSSF"
find "$WEB/style" -name '*.css' ! -name index.css ! -name fonts.css | sort | xargs cat >> "$CSSF"
# The note editor's styles live with it (plugins/floatnote/web): the desktop Notes app uses them too.
cat plugins/floatnote/web/src/notes.css >> "$CSSF"
CSS=agentum-$(hash "$CSSF").css
mv "$CSSF" "$DIST/assets/$CSS" && chmod 644 "$DIST/assets/$CSS"
cp -r crates/agentum/public/. "$DIST/"
(cd plugins/floatnote/web && bun install --frozen-lockfile)
# Offline Notes for the service worker (public/sw.js loads it with importScripts).
bun build plugins/floatnote/web/src/offline-sw.js --minify --format=iife --outfile "$DIST/notes-offline.js" > /dev/null
PANEL=$(plugins/floatnote/web/build.sh browser "$PWD/$DIST/assets")
# Mermaid for ```mermaid blocks in markdown: loaded on demand by the web app.
(cd "$WEB/mermaid" && bun install --frozen-lockfile)
MERMAID_TMP="$DIST/mermaid.js"
bun build "$WEB/mermaid/entry.js" --minify --format=iife --outfile "$MERMAID_TMP" > /dev/null
MERMAID=mermaid-$(hash "$MERMAID_TMP").js
mv "$MERMAID_TMP" "$DIST/assets/$MERMAID"
# The loading screen: index.html runs it, and it runs itself as its worker.
WARP_TMP="$DIST/warp.js"
bun build "$WEB/warp.js" --minify --format=iife --outfile "$WARP_TMP" > /dev/null
WARP=warp-$(hash "$WARP_TMP").js
mv "$WARP_TMP" "$DIST/assets/$WARP"
sed -e "s/{{JS}}/$JS/g" -e "s/{{WASM}}/$WASM/g" -e "s/{{CSS}}/$CSS/g" \
    -e "s/{{FLOATNOTE}}/$PANEL/g" -e "s/{{MERMAID}}/$MERMAID/g" -e "s/{{WARP}}/$WARP/g" "$WEB/index.html" > "$DIST/index.html"
# Precompressed copies: the hub sends them as they are (no compressing on every request).
for f in "$DIST"/assets/*; do brotli -q 11 -f -k -o "$f.br" "$f"; done
ls -la "$DIST/assets"
