#!/bin/bash
# mercury keeps its system journal in RAM (DietPi-RAMlog: /var/log is a 50 MB tmpfs) and DietPi
# empties it every hour, so a reboot or a stall can't be traced afterwards. This copies the journal,
# without agentum-wa's Signal session dumps, to /var/lib/logkeep on the disk: journal.log, and
# journal.log.1 once it passes 20 MB (40 MB at most). Each start notes the boot time and the Pi's
# power flags (vcgencmd get_throttled: 0x50000 = under-voltage happened since boot).
set -u
D=/var/lib/logkeep
F=$D/journal.log
mkdir -p "$D"
booted=$(uptime -s)
echo "$(date -u -Is) logkeep: started; booted $booted UTC; $(vcgencmd get_throttled 2>/dev/null || echo 'throttled=?')" >> "$F"
# Started right after boot: this boot from its first line (the kernel's included); later: from now.
if (( $(date +%s) - $(date -d "$booted" +%s) < 600 )); then from=(-b); else from=(-n 0); fi
(while sleep 300; do
	if (( $(stat -c%s "$F" 2>/dev/null || echo 0) > 20000000 )); then cp "$F" "$F.1" && : > "$F"; fi
	echo "$(date -u -Is) logkeep: $(vcgencmd get_throttled 2>/dev/null) load=$(cut -d' ' -f1 /proc/loadavg) temp=$(vcgencmd measure_temp 2>/dev/null | cut -d= -f2)" >> "$F"
done) &
journalctl -f "${from[@]}" -o short-iso --no-hostname \
	| grep --line-buffered -vE '^\S+ node\[[0-9]+\]: +([A-Za-z_]+:|[]}<]|\{\s*$|Closing (open )?session|Removing old closed)' >> "$F"
