#!/usr/bin/env bash
# Backend line coverage: every workspace test under `cargo llvm-cov`, counting the code that runs on
# a machine (hub, agentd, plugins' hub side) and not the browser-only web app (agentum-web,
# agentum-ui, plugins' web.rs, the terminal's VT parser), which runs in the browser.
#   scripts/coverage.sh          # run the tests, print the table and the backend total
#   scripts/coverage.sh --check  # same, and fail below scripts/coverage-floor (what CI runs)
#   scripts/coverage.sh --html   # same, plus target/llvm-cov/html/index.html
# Needs cargo-llvm-cov (`cargo install --locked cargo-llvm-cov`) and the llvm-tools component;
# cargo-nextest (`cargo install --locked cargo-nextest`) makes it faster.
# Raise scripts/coverage-floor when coverage goes up; never lower it to make a PR pass.
set -euo pipefail
cd "$(dirname "$0")/.."
ignore='crates/agentum-web/|crates/agentum-ui/|plugins/[^/]+/src/web\.rs|plugins/terminal/src/vt\.rs|/tests/'
floor=$(tr -d '[:space:]' < scripts/coverage-floor)
# The web side's tests run on their own (scripts/check.sh, CI's web-tests job): building agentum-web here
# turns on every plugin's "web" feature, so the hub's tests waited for Leptos to compile. Web-only
# code (the web crates, plugins' web.rs, the terminal's VT parser) isn't counted.
# cargo-nextest runs every test in its own process, all binaries at once (cargo test runs the ~30
# test binaries one after another); plain cargo test when it isn't installed.
runner=(); cargo nextest --version >/dev/null 2>&1 && runner=(nextest)
cargo llvm-cov "${runner[@]}" --workspace --exclude agentum-web --exclude agentum-ui --locked --no-report
report=(cargo llvm-cov report --ignore-filename-regex "$ignore")
case "${1:-}" in
  --check) "${report[@]}" --summary-only --fail-under-lines "$floor" \
             || { echo "coverage.sh: backend line coverage is under the floor ($floor%)" >&2; exit 1; } ;;
  --html) "${report[@]}" --summary-only && "${report[@]}" --html && echo "target/llvm-cov/html/index.html" ;;
  *) "${report[@]}" --summary-only ;;
esac
echo "coverage.sh: floor $floor%"
