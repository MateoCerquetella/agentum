#!/bin/bash
# Update agentd on machines that have it, from origin/main. Their agents and terminals keep running.
#   deploy/update-agentd.sh mars saturn local   # hosts as ssh knows them; local: this machine
# An agentd from before `agentd reload` needs one last restart, which ends its agents: it is only
# done where none runs. Elsewhere the new binary is left in place, and this says so.
set -euo pipefail
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
cd "$(dirname "$0")/.."
die() { echo "update-agentd: $*" >&2; exit 1; }
[ $# -gt 0 ] || die "which machines? (hosts as ssh knows them, or local)"
git fetch -q origin
[ -z "$(git status --porcelain --untracked-files=no)" ] || die "the checkout has uncommitted changes"
[ "$(git rev-parse HEAD)" = "$(git rev-parse origin/main)" ] || die "HEAD isn't origin/main: merge your work into main and update from there"
TD=${CARGO_TARGET_DIR:-target}

# Bash on a machine, whatever its login shell; the script comes on stdin.
on() { if [ "$1" = local ]; then bash -s; else ssh -oBatchMode=yes -oConnectTimeout=10 "$1" bash -s; fi; }
put() { if [ "$1" = local ]; then cat > "$2"; else ssh -oBatchMode=yes "$1" "cat > '$2'"; fi; }
unit='u=--user; systemctl --user cat agentd >/dev/null 2>&1 || u=; bin=$(systemctl $u cat agentd | sed -n "s/^ExecStart=\([^ ]*\).*/\1/p" | tail -1); [ -x "$bin" ] || { echo "no agentd service here" >&2; exit 1; }'

declare -A arch bin
failed=0
for h in "$@"; do
  if got=$(printf '%s\n' "$unit" 'echo "at $(uname -m) $bin"' | on "$h" 2>/dev/null | sed -n 's/^at //p') && [ -n "$got" ]; then
    arch[$h]=${got%% *} bin[$h]=${got#* }
  else
    echo "$h: can't be reached, or has no agentd service"; failed=1
  fi
done
for a in $(printf '%s\n' "${arch[@]}" | sort -u); do
  cargo zigbuild --release -p agentd --target "$a-unknown-linux-musl"
done
for h in "${!arch[@]}"; do
  put "$h" "${bin[$h]}.new" < "$TD/${arch[$h]}-unknown-linux-musl/release/agentd"
  printf '%s\n' 'set -e' "$unit" 'chmod 755 "$bin.new"; "$bin.new" version >/dev/null; cp -pf "$bin" "$bin.prev"; mv "$bin.new" "$bin"' \
    'if said=$("$bin" reload 2>&1); then echo "$said"' \
    'elif [[ $said != *"too old"* ]]; then echo "$said"; exit 1' \
    'else pid=$(systemctl $u show agentd -p MainPID --value); none=0; pgrep -P "$pid" >/dev/null || none=$?' \
    '# (1: it looked and found none. Anything else is no reason to believe that.)' \
    '[ "$pid" -gt 0 ] && [ $none = 1 ] || { echo "in place, but it needs one last restart when no agent is working: systemctl $u restart agentd"; exit 0; }' \
    'systemctl $u restart agentd; echo "restarted (no agent was running)"; fi' \
    'for i in $(seq 40); do "$bin" status | grep -q ", connected" && { echo "connected"; exit 0; }; sleep 0.5; done; echo "not connected to the hub: see its journal"; exit 1' \
    | on "$h" 2>&1 | grep -v '^\*\*' | sed "s/^/$h: /" || failed=1
done
exit $failed
