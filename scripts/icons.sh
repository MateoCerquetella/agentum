#!/usr/bin/env bash
# The app icon in every colour Settings → Appearance offers: crates/agentum/public/icons/<colour>/
# (the hub serves the chosen one at /icon-192.png and the rest; web.rs). Teal is the default and
# also lives at the top of public/ (the same files). Needs rsvg-convert. Keep the list in step with web.rs's ICON_COLORS
# and pages/theme.rs's ICONS.
set -euo pipefail
cd "$(dirname "$0")/../crates/agentum/public"

# name accent tile-top tile-bottom
COLORS="
teal   #5eead4 #1d2238 #0f1220
violet #c4b5fd #4c2f9e #1f1247
blue   #93c5fd #1f4fa8 #0c1f4d
pink   #fbcfe8 #a3236b #4a0d2f
orange #fed7aa #c2410c #571b05
amber  #fef08a #b45309 #4f2304
lime   #d9f99d #3f7a12 #172e06
red    #fecaca #b91c1c #4c0909
mono   #eef0f8 #3a3d46 #121317
"

# $1 accent, $2 top, $3 bottom, $4 1 = full-bleed square (maskable, apple): no edge line (iOS
# rounds the square itself, and a drawn edge showed as a frame) and the glyph inside Android's
# safe circle (80%), big enough to read on a home screen
svg() {
  local tile glyph
  if [ "$4" = 1 ]; then
    tile='<rect width="512" height="512" fill="url(#bg)"/>'
    glyph='transform="translate(256 256) scale(.74) translate(-256 -256)"'
  else
    tile='<rect width="512" height="512" rx="116" fill="url(#bg)"/><rect x="6" y="6" width="500" height="500" rx="111" fill="none" stroke="#fff" stroke-opacity=".07" stroke-width="4"/>'
    glyph=''
  fi
  cat <<EOF
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 512 512">
  <defs>
    <linearGradient id="bg" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="$2"/><stop offset="1" stop-color="$3"/></linearGradient>
    <radialGradient id="glow" cx=".5" cy=".5" r=".5"><stop offset="0" stop-color="$1" stop-opacity=".9"/><stop offset="1" stop-color="$1" stop-opacity="0"/></radialGradient>
  </defs>
  $tile
  <g $glyph>
    <path d="M256 104 L384 404 M256 104 L128 404" stroke="#eef0f8" stroke-width="56" stroke-linecap="round" fill="none"/>
    <circle cx="256" cy="300" r="70" fill="url(#glow)"/>
    <circle cx="256" cy="300" r="30" fill="$1"/>
  </g>
</svg>
EOF
}

echo "$COLORS" | while read -r name accent top bottom; do
  [ -n "$name" ] || continue
  d="icons/$name"
  mkdir -p "$d"
  svg "$accent" "$top" "$bottom" 0 > "$d/agentum.svg"
  svg "$accent" "$top" "$bottom" 1 > "$d/full.svg"
  for s in 16 32; do rsvg-convert -w $s -h $s "$d/agentum.svg" -o "$d/favicon-$s.png"; done
  rsvg-convert -w 192 -h 192 "$d/agentum.svg" -o "$d/icon-192.png"
  rsvg-convert -w 512 -h 512 "$d/agentum.svg" -o "$d/icon-512.png"
  rsvg-convert -w 512 -h 512 "$d/full.svg" -o "$d/icon-maskable-512.png"
  rsvg-convert -w 180 -h 180 "$d/full.svg" -o "$d/apple-touch-icon.png"
done
rm -f icons/*/full.svg
# Teal is the default: the hub serves it from the top of public/.
cp icons/teal/* .
echo "icons: $(ls icons | tr '\n' ' ')"

# The push notification's badge (Android draws only its alpha, in white): the glyph alone.
printf '%s' '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 512 512"><path d="M256 92 L392 412 M256 92 L120 412" stroke="#fff" stroke-width="64" stroke-linecap="round" fill="none"/><circle cx="256" cy="300" r="40" fill="#fff"/></svg>' > badge.svg
rsvg-convert -w 96 -h 96 badge.svg -o badge-96.png && rm badge.svg
