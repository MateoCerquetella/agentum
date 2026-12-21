#!/bin/bash
# CI only (apple-notes-mac.yml): let this GitHub-hosted Mac's job control Notes and read Notes' store,
# the way actions/runner-images grants its own permissions (rows in the TCC databases). On a
# hosted runner TCC holds the agent that starts the job responsible, so it is granted along with
# the shells and osascript.
set -uo pipefail

sw_vers
csrutil status || true
now=$(date +%s)
clients=(/opt/hca/hosted-compute-agent /usr/local/opt/runner/provisioner/provisioner /usr/local/opt/runner/runprovisioner.sh
    /bin/bash /bin/sh /bin/zsh /usr/bin/osascript /usr/bin/sqlite3)

grant() { # database, sudo or not
    local db=$1 run=$2 cols values
    cols=$($run sqlite3 "$db" "SELECT count(*) FROM pragma_table_info('access')" 2>&1) || { echo "can't read $db: $cols"; return; }
    echo "$db: access has $cols columns"
    for client in "${clients[@]}"; do
        for row in \
            "'kTCCServiceAppleEvents','$client',1,2,3,1,NULL,NULL,0,'com.apple.Notes',NULL,NULL,$now" \
            "'kTCCServiceAppleEvents','$client',1,2,3,1,NULL,NULL,0,'com.apple.systemevents',NULL,NULL,$now" \
            "'kTCCServiceAccessibility','$client',1,2,4,1,NULL,NULL,NULL,'UNUSED',NULL,0,$now" \
            "'kTCCServicePostEvent','$client',1,2,4,1,NULL,NULL,NULL,'UNUSED',NULL,0,$now" \
            "'kTCCServiceSystemPolicyAllFiles','$client',1,2,4,1,NULL,NULL,NULL,'UNUSED',NULL,0,$now" \
            "'kTCCServiceSystemPolicyAppData','$client',1,2,4,1,NULL,NULL,NULL,'UNUSED',NULL,0,$now"; do
            values=$row
            [ "$cols" -ge 17 ] && values="$row,NULL,NULL,'UNUSED',$now"
            $run sqlite3 "$db" "INSERT OR REPLACE INTO access VALUES($values);" 2>&1 | head -1
        done
    done
}

grant "/Library/Application Support/com.apple.TCC/TCC.db" sudo
grant "$HOME/Library/Application Support/com.apple.TCC/TCC.db" ""
sudo killall tccd 2>/dev/null || true
killall tccd 2>/dev/null || true
sleep 2
sqlite3 "$HOME/Library/Application Support/com.apple.TCC/TCC.db" \
    "SELECT service, client, indirect_object_identifier, auth_value FROM access WHERE indirect_object_identifier='com.apple.Notes' OR service LIKE '%AppData%'" 2>&1 | head -20
