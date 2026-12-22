#!/bin/bash
# CI only: what Notes gives a script for each note (HTML body, attachments) and what its store holds,
# printed so the job's log shows the real thing.
set -uo pipefail

osascript -l JavaScript -e '
const Notes = Application("Notes");
const out = [];
for (const account of Notes.accounts()) {
  for (const folder of account.folders()) {
    const ids = folder.notes.id();
    ids.forEach((id, k) => {
      const n = folder.notes.byId(id);
      let attachments = [];
      try { attachments = n.attachments.name(); } catch (e) { attachments = ["(error " + e + ")"]; }
      out.push(["== " + account.name() + " / " + folder.name() + " / " + n.name() + " (" + id + ")", "attachments: " + JSON.stringify(attachments), n.body()].join("\n"));
    });
  }
}
out.join("\n\n");
'

group="$HOME/Library/Group Containers/group.com.apple.notes"
echo "== store"
ls -la "$group" 2>&1 | head -20
tmp=$(mktemp -d)
cp "$group"/NoteStore.sqlite* "$tmp"/ 2>&1 | head -3
ls -la "$tmp"
db="$tmp/NoteStore.sqlite"
sqlite3 -readonly "$db" "SELECT ZNOTE, length(ZDATA), hex(ZDATA) FROM ZICNOTEDATA WHERE ZDATA IS NOT NULL" 2>&1 | cut -c1-6000
echo "== columns"
sqlite3 -readonly "$db" "SELECT group_concat(name, ' ') FROM pragma_table_info('ZICCLOUDSYNCINGOBJECT')" 2>&1
echo "== attachment rows"
sqlite3 -readonly -header "$db" "SELECT Z_PK, Z_ENT, ZIDENTIFIER, ZTYPEUTI, ZMEDIA, ZFILENAME, ZUSERTITLE, ZTITLE, ZNOTE FROM ZICCLOUDSYNCINGOBJECT WHERE ZTYPEUTI IS NOT NULL OR ZFILENAME IS NOT NULL" 2>&1
sqlite3 -readonly -header "$db" "SELECT Z_PK, ZIDENTIFIER, ZTYPEUTI1, ZGENERATION, ZGENERATION1, ZFALLBACKIMAGEGENERATION, ZFALLBACKPDFGENERATION, ZURLSTRING FROM ZICCLOUDSYNCINGOBJECT WHERE ZTYPEUTI IS NOT NULL OR ZFILENAME IS NOT NULL" 2>&1
sqlite3 -readonly -header "$db" "SELECT Z_PK, ZIDENTIFIER, ZNAME FROM ZICCLOUDSYNCINGOBJECT WHERE ZNAME IS NOT NULL" 2>&1
echo "== files"
find "$group/Accounts" -type f 2>&1 | head -40
