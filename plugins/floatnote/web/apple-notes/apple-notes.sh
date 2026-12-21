#!/bin/sh
# Move your notes from Apple Notes to Agentum Notes, on the Mac that has them:
#
#   curl -fsSL https://raw.githubusercontent.com/MateoCerquetella/agentum/main/plugins/floatnote/web/apple-notes/apple-notes.sh | sh -s import
#   curl -fsSL https://raw.githubusercontent.com/MateoCerquetella/agentum/main/plugins/floatnote/web/apple-notes/apple-notes.sh | sh -s empty
#
# import copies every note into the Agentum Notes desktop app's notes folder as Markdown; empty then
# deletes from Apple Notes the notes that came across intact and haven't changed since. Both run
# apple-notes.js (beside this file) with osascript. AGENTUM_REF picks the branch or tag to fetch it
# from (default main): curl -fsSL …/<ref>/…/apple-notes.sh | AGENTUM_REF=<ref> sh -s import
set -eu

ref=${AGENTUM_REF:-main}
base="https://raw.githubusercontent.com/MateoCerquetella/agentum/$ref/plugins/floatnote/web/apple-notes"
if [ "$ref" = main ]; then
    again="curl -fsSL $base/apple-notes.sh | sh -s"
else
    again="curl -fsSL $base/apple-notes.sh | AGENTUM_REF=$ref sh -s"
fi

say() { printf '%s\n' "$*"; }
die() { printf 'apple-notes: %s\n' "$*" >&2; exit 1; }

command=${1:-}
case $command in
    import | empty) ;;
    *)
        say "Usage: $again import   copy your Apple Notes into Agentum Notes"
        say "       $again empty    then delete the imported ones from Apple Notes"
        exit 2
        ;;
esac

[ "$(uname -s)" = Darwin ] || die "run this on the Mac that has your Apple Notes."
command -v osascript >/dev/null 2>&1 || die "osascript is missing."

work=$(mktemp -d "${TMPDIR:-/tmp}/agentum-apple-notes.XXXXXX")
trap 'rm -rf "$work"' EXIT
trap 'exit 130' INT TERM
js="$work/apple-notes.js"
here=$(dirname "$0")
# From a checkout, the script beside this one; piped from curl, the same ref's copy.
if [ -f "$0" ] && [ -f "$here/apple-notes.js" ]; then
    cp "$here/apple-notes.js" "$js"
else
    curl -fsSL "$base/apple-notes.js" -o "$js" || die "couldn't download $base/apple-notes.js"
fi
notes() { osascript -l JavaScript "$js" "$@"; }

say "macOS asks once whether your terminal may control Notes (\"Terminal wants access to control Notes\"): click Allow."

if [ "$command" = import ]; then
    say "It may also ask about your Documents folder, where the notes folder usually is, and for access to"
    say "Notes' own data (for checklist ticks and attachments). Nothing is deleted in this step."
    say "So your notes keep their Apple Notes dates on Agentum and your iPhone, update the desktop app first: Check for Updates, under the list in Agentum Notes."
    say ""
    notes import
    say ""
    say "Next: open Agentum Notes and check your notes are there (your iPhone gets them once the desktop app"
    say "has synced with Agentum). Then, to delete the imported notes from Apple Notes:"
    say "  $again empty"
    exit 0
fi

plan="$work/plan"
notes plan-empty "$plan"
count=$(grep -c . "$plan" 2>/dev/null || true)
[ "${count:-0}" -gt 0 ] || exit 0
say ""
say "Deleted notes go to Recently Deleted in Apple Notes, where you can recover them for 30 days."
say "iCloud deletes them from your iPhone and your other devices too."
printf 'Type yes to delete these %s notes from Apple Notes: ' "$count"
answer=
read -r answer </dev/tty || true
if [ "$answer" != yes ]; then
    say "Nothing deleted."
    exit 0
fi
notes empty "$plan"
