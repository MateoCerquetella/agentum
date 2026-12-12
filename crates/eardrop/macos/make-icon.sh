#!/usr/bin/env bash
# Agentum Meet Recorder's icon from icon.svg: AppIcon.icns (the Mac app) and icon-256.png (Linux
# notifications). Needs rsvg-convert and python3.
set -euo pipefail
cd "$(dirname "$0")"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
for s in 32 64 128 256 512 1024; do rsvg-convert -w $s -h $s icon.svg -o "$tmp/$s.png"; done
cp "$tmp/256.png" icon-256.png
# An .icns is a header and (type, length, PNG) entries; these types hold PNGs at these sizes.
python3 - "$tmp" <<'PY'
import struct, sys
d = sys.argv[1]
types = [("ic11", 32), ("ic12", 64), ("ic07", 128), ("ic08", 256), ("ic13", 256), ("ic09", 512), ("ic14", 512), ("ic10", 1024)]
body = b"".join(t.encode() + struct.pack(">I", 8 + len(p)) + p for t, p in ((t, open(f"{d}/{s}.png", "rb").read()) for t, s in types))
open("AppIcon.icns", "wb").write(b"icns" + struct.pack(">I", 8 + len(body)) + body)
PY
