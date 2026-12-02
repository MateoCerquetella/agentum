#!/bin/bash
# Install the WhatsApp service (sidecars/whatsapp → /opt/agentum/wa on mercury) from origin/main.
#   deploy/install-wa.sh            # copy, npm ci when the lockfile changed, restart, check /status
#   deploy/install-wa.sh --dry-run  # every check, no install
# Same rule as install-hub.sh: only a clean checkout that is exactly origin/main. The link's keys
# (/var/lib/agentum-wa) and /etc/agentum-wa.env stay as they are. Node is mercury's fnm one, copied
# into /opt/agentum/wa/node at the first install (deploy/agentum-wa.service has the details).
set -euo pipefail
cd "$(dirname "$0")/.."
HOST=${AGENTUM_HUB_HOST:-mercury}
NODE_BIN=${AGENTUM_WA_NODE_BIN:-/root/.local/share/fnm/node-versions/v24.18.1/installation/bin}
S=sidecars/whatsapp
die() { echo "install-wa: $*" >&2; exit 1; }

git fetch -q origin
[ -z "$(git status --porcelain --untracked-files=no)" ] || die "the checkout has uncommitted changes"
head=$(git rev-parse HEAD)
[ "$head" = "$(git rev-parse origin/main)" ] || die "HEAD $(git rev-parse --short HEAD) isn't origin/main ($(git rev-parse --short origin/main)): merge your work into main and install from there"
node --check "$S/index.mjs" && node --check "$S/parse.mjs" && node --check "$S/media.mjs" || die "the service doesn't parse"
live=$(ssh -oBatchMode=yes "$HOST" "cat /opt/agentum/wa/COMMIT 2>/dev/null" || true)
echo "live agentum-wa: ${live:-unknown}"
[ "${1:-}" = "--dry-run" ] && { echo "dry run: would install $S at $head"; exit 0; }

lock_live=$(ssh -oBatchMode=yes "$HOST" "sha256sum /opt/agentum/wa/package-lock.json 2>/dev/null | cut -c1-64" || true)
lock_new=$(sha256sum "$S/package-lock.json" | cut -c1-64)
scp -q "$S/index.mjs" "$S/parse.mjs" "$S/media.mjs" "$S/package.json" "$S/package-lock.json" "$HOST:/opt/agentum/wa/"
npm_ci="true"
[ "$lock_live" = "$lock_new" ] || npm_ci="PATH=$NODE_BIN:\$PATH npm ci --omit=dev --no-audit --no-fund --allow-git=all > /root/agentum-wa-npm.log 2>&1"
# mercury's login shell is fish: the remote steps run in bash, read from stdin (no heredoc: a full
# /tmp here makes heredocs fail silently).
printf '%s\n' "set -e" "cd /opt/agentum/wa" "$npm_ci" "echo $head > COMMIT" "chmod -R a+rX /opt/agentum/wa" \
  "./node --check index.mjs" "systemctl restart agentum-wa" "sleep 8" "systemctl is-active agentum-wa" | ssh -oBatchMode=yes "$HOST" bash -s
echo "installed agentum-wa $head"
