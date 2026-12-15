#!/bin/bash
# Install (or update) the meetings' diarization service on the machine with the models (mars), as
# that user: a systemd user service on 127.0.0.1:8801. The hub reaches it through its SSH tunnel
# (mercury's mars-ollama-tunnel.service: -L 127.0.0.1:8801:127.0.0.1:8801).
#   scp -r deploy/diarize mars:/tmp/ && ssh mars 'bash /tmp/diarize/install.sh'
# Reuses the Eardrop app's venv and models when they're there; else makes a venv (uv or pip) and
# downloads the two models. Needs ffmpeg. The service survives reboots when the user lingers
# (`loginctl show-user $USER -p Linger`; `sudo loginctl enable-linger $USER` once).
set -euo pipefail
SRC=$(cd "$(dirname "$0")" && pwd)
DIR=${AGENTUM_DIARIZE_DIR:-$HOME/.local/share/agentum-diarize}
OLD=$HOME/.local/share/so.eardrop.app/diarization
SEG=sherpa-onnx-pyannote-segmentation-3-0
EMB=wespeaker_en_voxceleb_resnet34_LM.onnx
REL=https://github.com/k2-fsa/sherpa-onnx/releases/download
die() { echo "diarize install: $*" >&2; exit 1; }

command -v ffmpeg >/dev/null || die "ffmpeg is missing"
mkdir -p "$DIR/models" "$DIR/$SEG"

if [ ! -x "$DIR/venv/bin/python" ]; then
  if [ -x "$OLD/venv/bin/python" ]; then
    cp -a --reflink=auto "$OLD/venv" "$DIR/venv"
  elif command -v uv >/dev/null; then
    uv venv -q --python 3.12 "$DIR/venv" && uv pip install -q --python "$DIR/venv/bin/python" sherpa-onnx numpy
  else
    python3 -m venv "$DIR/venv" && "$DIR/venv/bin/pip" install -q sherpa-onnx numpy
  fi
fi
"$DIR/venv/bin/python" -c 'import numpy, sherpa_onnx' || die "the venv in $DIR/venv can't import sherpa_onnx and numpy"

if [ ! -s "$DIR/$SEG/model.onnx" ]; then
  if [ -s "$OLD/$SEG/model.onnx" ]; then cp --reflink=auto "$OLD/$SEG/model.onnx" "$DIR/$SEG/"
  else curl -fsSL "$REL/speaker-segmentation-models/$SEG.tar.bz2" | tar -xj -C "$DIR"; fi
fi
if [ ! -s "$DIR/models/$EMB" ]; then
  if [ -s "$OLD/models/$EMB" ]; then cp --reflink=auto "$OLD/models/$EMB" "$DIR/models/"
  else curl -fsSL -o "$DIR/models/$EMB" "$REL/speaker-recongition-models/$EMB"; fi
fi

install -m 644 "$SRC/server.py" "$DIR/server.py"
mkdir -p "$HOME/.config/systemd/user"
install -m 644 "$SRC/agentum-diarize.service" "$HOME/.config/systemd/user/agentum-diarize.service"
systemctl --user daemon-reload
systemctl --user enable agentum-diarize >/dev/null
systemctl --user restart agentum-diarize
for _ in $(seq 1 30); do
  curl -sf http://127.0.0.1:8801/health >/dev/null && break
  sleep 1
done
curl -sf http://127.0.0.1:8801/health || die "it didn't come up: journalctl --user -u agentum-diarize"
echo
[ "$(loginctl show-user "$USER" -p Linger --value 2>/dev/null)" = yes ] || echo "diarize install: linger is off, so it stops at logout: sudo loginctl enable-linger $USER" >&2
