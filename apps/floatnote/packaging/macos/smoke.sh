#!/usr/bin/env bash
set -euo pipefail

test "$#" -eq 1
scratch=$(mktemp -d)
mount="$scratch/dmg"
mkdir "$mount" "$scratch/Notes"
pid=
mounted=
cleanup() {
  if [[ -n "$pid" ]]; then
    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
  fi
  if [[ -n "$mounted" ]]; then
    hdiutil detach "$mount" >/dev/null
  fi
}
trap cleanup EXIT

hdiutil attach -readonly -nobrowse -mountpoint "$mount" "$1" >/dev/null
mounted=1
app="$scratch/Agentum Floatnote.app"
ditto "$mount/Agentum Floatnote.app" "$app"
info="$app/Contents/Info.plist"
binary="$app/Contents/MacOS/$(plutil -extract CFBundleExecutable raw -o - "$info")"
lipo "$binary" -verify_arch "$(uname -m)"
# A universal build must also hold the other architecture.
if [[ "${FLOATNOTE_UNIVERSAL:-}" == 1 ]]; then
  lipo "$binary" -verify_arch x86_64 arm64
fi
python3 - "$info" <<'PY'
import plistlib
import sys

with open(sys.argv[1], "rb") as f:
    bundle = plistlib.load(f)
assert bundle["CFBundleIdentifier"] == "dev.agentum.floatnote"
assert any("agentum-floatnote" in entry["CFBundleURLSchemes"] for entry in bundle["CFBundleURLTypes"])
PY

printf '# Packaged macOS fixture\n' > "$scratch/Notes/ci-smoke.md"
FLOATNOTE_DIR="$scratch/Notes" "$binary" --hidden >"$scratch/launch.log" 2>&1 &
pid=$!
state="$HOME/Library/Application Support/dev.agentum.floatnote/state.json"
for _ in $(seq 1 20); do
  if ! kill -0 "$pid" 2>/dev/null; then
    break
  fi
  if [[ -f "$state" ]] && jq -e '.current == "ci-smoke"' "$state" >/dev/null 2>&1; then
    printf 'The packaged WKWebView opened the offline Markdown fixture on %s.\n' "$(uname -m)"
    exit 0
  fi
  sleep 1
done

cat "$scratch/launch.log"
printf 'The packaged app did not open its fixture note.\n' >&2
exit 1
