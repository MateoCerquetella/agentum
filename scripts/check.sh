#!/usr/bin/env bash
# What CI runs (.github/workflows/ci.yml): the rules that used to be prose in the docs live here as
# tests. `cargo test` alone skips most crates (default-members), so this always passes --workspace.
set -euo pipefail
cd "$(dirname "$0")/.."
# The tests, under coverage when cargo-llvm-cov is installed (as CI runs them), else plain.
if cargo llvm-cov --version >/dev/null 2>&1; then
  scripts/coverage.sh --check
  web=(-p agentum-web -p agentum-ui -p agentum-plugin -p 'agentum-plugin-*')
  # The web side with erase_components, as scripts/build-web.sh builds it: less than half the time.
  if cargo nextest --version >/dev/null 2>&1; then RUSTFLAGS="--cfg erase_components" cargo nextest run --locked "${web[@]}"
  else RUSTFLAGS="--cfg erase_components" cargo test --locked "${web[@]}"; fi
else
  cargo test --workspace --locked
fi
# Only deny-level lints fail for now (the workspace has ~300 style warnings); tighten later.
cargo clippy --workspace --all-targets --locked
RUSTFLAGS="--cfg erase_components" cargo check --locked -p agentum-web --target wasm32-unknown-unknown
if command -v npm >/dev/null; then
  (cd sidecars/whatsapp && { [ -d node_modules ] || npm ci --silent; } && node --test)
fi
