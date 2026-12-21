#!/bin/bash
# CI only (apple-notes-mac.yml): let this GitHub-hosted Mac's job control Notes and read Notes'
# store, the way actions/runner-images grants its own permissions (rows in the TCC databases).
# On a hosted runner TCC holds the agent that starts the job responsible, so it is granted along
# with the shells and osascript. Writes retry because tccd keeps TCC.db open.
set -uo pipefail

sw_vers
csrutil status || true
now=$(date +%s)
clients=(/opt/hca/hosted-compute-agent /usr/local/opt/runner/provisioner/provisioner /usr/local/opt/runner/runprovisioner.sh
    /bin/bash /bin/sh /bin/zsh /usr/bin/osascript /usr/bin/sqlite3)

grant() { # database, sudo or not
    local db=$1 run=$2 cols out ok attempt values
    cols=$($run sqlite3 -cmd ".timeout 10000" "$db" "SELECT count(*) FROM pragma_table_info('access')" 2>&1) || { echo "can't read $db: $cols"; return 1; }
    echo "$db: access has $cols columns"
    for client in "${clients[@]}"; do
        for row in \
            "'kTCCServiceAppleEvents','$client',1,2,3,1,NULL,NULL,0,'com.apple.Notes',NULL,NULL,$now" \
            "'kTCCServiceAppleEvents','$client',1,2,3,1,NULL,NULL,0,'com.apple.systemevents',NULL,NULL,$now" \
            "'kTCCServiceAccessibility','$client',1,2,4,1,NULL,NULL,0,'UNUSED',NULL,0,$now" \
            "'kTCCServicePostEvent','$client',1,2,4,1,NULL,NULL,0,'UNUSED',NULL,0,$now" \
            "'kTCCServiceSystemPolicyAllFiles','$client',1,2,4,1,NULL,NULL,0,'UNUSED',NULL,0,$now" \
            "'kTCCServiceSystemPolicyAppData','$client',1,2,4,1,NULL,NULL,0,'UNUSED',NULL,0,$now"; do
            values=$row
            [ "$cols" -ge 17 ] && values="$row,NULL,NULL,'UNUSED',$now"
            ok=0
            for attempt in 1 2 3 4 5; do
                if out=$($run sqlite3 -cmd ".timeout 10000" "$db" "INSERT OR REPLACE INTO access VALUES($values);" 2>&1); then ok=1; break; fi
                echo "retry $db write for $client: $out"
                sleep "$attempt"
            done
            [ "$ok" = 1 ] || { echo "can't write $db for $client"; return 1; }
        done
    done
}

grant "/Library/Application Support/com.apple.TCC/TCC.db" sudo || exit 1
grant "$HOME/Library/Application Support/com.apple.TCC/TCC.db" "" || exit 1
sudo launchctl stop com.apple.tccd 2>/dev/null || true
sudo killall tccd 2>/dev/null || true
killall tccd 2>/dev/null || true
sleep 3

read_tcc() { # database, SQL
    if [ "$1" = "/Library/Application Support/com.apple.TCC/TCC.db" ]; then
        sudo sqlite3 -cmd ".timeout 10000" "$1" "$2"
    else
        sqlite3 -cmd ".timeout 10000" "$1" "$2"
    fi
}
for db in "/Library/Application Support/com.apple.TCC/TCC.db" "$HOME/Library/Application Support/com.apple.TCC/TCC.db"; do
    allowed=$(read_tcc "$db" "SELECT count(*) FROM access WHERE client IN ('/bin/bash','/usr/bin/osascript') AND service IN ('kTCCServiceAccessibility','kTCCServicePostEvent') AND auth_value=2" 2>&1)
    echo "$db: $allowed UI grants"
    [ "${allowed:-0}" -ge 4 ] || { echo "UI scripting grants missing in $db"; exit 1; }
done
sqlite3 "$HOME/Library/Application Support/com.apple.TCC/TCC.db" \
    "SELECT service, client, indirect_object_identifier, auth_value FROM access WHERE indirect_object_identifier='com.apple.Notes' OR service LIKE '%AppData%'" 2>&1 | head -20
