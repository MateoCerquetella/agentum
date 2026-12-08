#!/bin/bash
# Install the hub on mercury from origin/main, and only if it contains what's live.
#   deploy/install-hub.sh            # build origin/main's newest commit, install, restart, verify
#   deploy/install-hub.sh --dry-run  # every check, no build or install
# Refuses a checkout that isn't exactly origin/main (clean), and a build that doesn't contain the
# live hub's commit: an install from an old branch rolled the hub back before.
set -euo pipefail
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
cd "$(dirname "$0")/.."
HOST=${AGENTUM_HUB_HOST:-mercury}
ADDR=${AGENTUM_HUB_ADDR:-192.168.88.250:7000}
die() { echo "install-hub: $*" >&2; exit 1; }
# One install at a time from this machine: two sessions installing at once rolled each other back.
exec 9>"${XDG_RUNTIME_DIR:-$HOME/.cache}/agentum-install-hub.lock"
flock -n 9 || die "another install-hub.sh is running here: wait for it, then check /api/health"

git fetch -q origin
[ -z "$(git status --porcelain --untracked-files=no)" ] || die "the checkout has uncommitted changes"
head=$(git rev-parse HEAD)
[ "$head" = "$(git rev-parse origin/main)" ] || die "HEAD $(git rev-parse --short HEAD) isn't origin/main ($(git rev-parse --short origin/main)): merge your work into main and install from there"

live=$(ssh -oBatchMode=yes "$HOST" "curl -sf http://$ADDR/api/health" | sed -n 's/.*"commit":"\([0-9a-f]*\)".*/\1/p')
if [ -n "$live" ]; then
  git cat-file -e "$live^{commit}" 2>/dev/null || die "the live hub runs $live, which this repo doesn't have: push it to main first"
  git merge-base --is-ancestor "$live" "$head" || die "the live hub runs $live, which isn't in main: merge it into main first"
  echo "live hub: $live (in main)"
else
  echo "live hub: no commit recorded (built before install-hub.sh); check by hand that main has everything live"
  [ "${AGENTUM_CONFIRM_UNKNOWN_LIVE:-}" = 1 ] || die "set AGENTUM_CONFIRM_UNKNOWN_LIVE=1 once you've checked"
fi
[ "${1:-}" = "--dry-run" ] && { echo "dry run: would install $head"; exit 0; }

export AGENTUM_COMMIT=$head
scripts/build-web.sh > /dev/null
TD=${CARGO_TARGET_DIR:-target}
cargo zigbuild --release -p agentum --target aarch64-unknown-linux-musl
scp -q "$TD/aarch64-unknown-linux-musl/release/agentum" "$HOST:/opt/agentum/agentum.new"
# The remote steps run in bash, read from stdin (no heredoc: a full /tmp makes heredocs fail silently).
printf '%s\n' "set -e" "cd /opt/agentum" "cp agentum agentum.prev" "mv agentum.new agentum" "systemctl restart agentum" \
  "for i in \$(seq 30); do curl -sf http://$ADDR/api/health && exit 0; sleep 1; done" \
  "echo 'not healthy: rolling back'; cp agentum.prev agentum; systemctl restart agentum; exit 1" | ssh -oBatchMode=yes "$HOST" bash -s
now=$(ssh -oBatchMode=yes "$HOST" "curl -sf http://$ADDR/api/health")
echo "$now"
echo "$now" | grep -q "\"commit\":\"$head\"" || die "the hub answers but not with $head"
echo "installed $head"
