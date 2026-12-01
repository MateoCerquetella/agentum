#!/bin/sh
# Measures the installed Floatnote on this Mac: shortcut → window shown → note painted, and idle CPU.
# Usage: sh measure.sh ["/Applications/Agentum Floatnote.app"]
set -eu

app=${1:-"/Applications/Agentum Floatnote.app"}
bin="$app/Contents/MacOS/$(defaults read "$app/Contents/Info" CFBundleExecutable)"
name=$(basename "$bin")
log=$(mktemp -t floatnote-trace)
before=$(mktemp -t floatnote-cpu)
after=$(mktemp -t floatnote-cpu)

pkill -x "$name" 2>/dev/null && sleep 2 || true
FLOATNOTE_TRACE=1 "$bin" --hidden 2>"$log" &
pid=$!
sleep 5

echo "Switch to another app. Press Cmd+Shift+' to open Floatnote and press it again to hide it. Repeat 5 times."
printf "Then come back here and press Return. "
read -r _ </dev/tty

echo "Leave Floatnote hidden. Measuring idle CPU for 30 seconds."
# Cumulative CPU seconds of the app and of every WebKit helper (other apps' helpers make this an upper bound).
snap() {
  ps -axo pid=,time=,comm= | awk -v app="$pid" '$1 == app || $3 ~ /com\.apple\.WebKit\./ {
    n = split($2, part, ":"); s = 0; for (i = 1; i <= n; i++) s = s * 60 + part[i]
    print $1, ($1 == app ? "app" : "webkit"), s
  }'
}
sleep 5
snap >"$before"
sleep 30
snap >"$after"

echo
echo "Paste everything below this line into the chat."
echo "----"
sw_vers -productVersion | sed 's/^/macOS /'
uname -m
awk '$1 == "floatnote" { v[$2, ++n[$2]] = $3 }
  END {
    for (stage in n) {
      c = n[stage]
      for (i = 1; i <= c; i++) for (j = i + 1; j <= c; j++)
        if (v[stage, j] < v[stage, i]) { t = v[stage, i]; v[stage, i] = v[stage, j]; v[stage, j] = t }
      printf "%s: %d samples, median %.1f ms, max %.1f ms\n", stage, c, v[stage, int((c + 1) / 2)], v[stage, c]
    }
  }' "$log"
awk 'NR == FNR { t[$1] = $3; next } ($1 in t) { d[$2] += $3 - t[$1] }
  END { printf "idle CPU over 30 s: app %.2f%%, all WebKit helpers %.2f%%\n", d["app"] / 30 * 100, d["webkit"] / 30 * 100 }' "$before" "$after"
grep -Ev '^floatnote (shown|painted) ' "$log" | tail -5 || true

kill "$pid" 2>/dev/null || true
sleep 1
open "$app" --args --hidden
rm -f "$before" "$after"
