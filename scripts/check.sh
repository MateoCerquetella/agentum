#!/usr/bin/env bash
# What CI runs (.github/workflows/ci.yml): the rules that used to be prose in the docs live here as
# tests. `cargo test` alone skips most crates (default-members), so this always passes --workspace.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo test --workspace --locked
# Only deny-level lints fail for now (the workspace has ~300 style warnings); tighten later.
cargo clippy --workspace --all-targets --locked
cargo check --locked -p agentum-web --target wasm32-unknown-unknown
if command -v npm >/dev/null; then
  (cd sidecars/whatsapp && { [ -d node_modules ] || npm ci --silent; } && node --test)
fi
