#!/bin/bash
# Installs logkeep on mercury (from a machine that can `ssh mercury`). Read it later with
#   ssh mercury 'less /var/lib/logkeep/journal.log'
# A reboot shows as a "logkeep: started; booted …" line after the last lines before it.
set -euo pipefail
here=$(dirname "$0")
scp -q "$here/logkeep.sh" mercury:/usr/local/sbin/logkeep
scp -q "$here/logkeep.service" mercury:/etc/systemd/system/logkeep.service
ssh mercury 'bash -c "chmod 755 /usr/local/sbin/logkeep && systemctl daemon-reload && systemctl enable --now logkeep && systemctl restart logkeep && sleep 2 && systemctl is-active logkeep && tail -n 3 /var/lib/logkeep/journal.log"'
