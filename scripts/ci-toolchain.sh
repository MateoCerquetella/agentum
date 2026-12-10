#!/usr/bin/env bash
# CI: install rust-toolchain.toml's Rust with only what this job needs (`-c clippy`, `-t wasm32-...`)
# and use it for the rest of the job. Left to rustup, every job installed everything the file lists
# (three extra targets, clippy, rustfmt, llvm-tools): ~17 s each.
set -euo pipefail
v=$(sed -n 's/^channel = "\(.*\)"/\1/p' "$(dirname "$0")/../rust-toolchain.toml")
rustup toolchain install "$v" --profile minimal --no-self-update "$@"
echo "RUSTUP_TOOLCHAIN=$v" >> "$GITHUB_ENV"
