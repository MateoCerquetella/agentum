#!/usr/bin/env python3
"""Who spoke when, for Agentum's Meetings: a small HTTP service on the machine with the models.

    POST /diarize[?speakers=N]   body: audio (Opus/ogg, wav, anything ffmpeg reads)
      -> {"segments": [{"start": s, "end": s, "speaker": "0"}, ...],
          "voices": {"0": {"embedding": [...], "seconds": n}, ...}, "duration": s}
    GET /health -> {"ok": true, ...}

Voices are numbered "0", "1", ... in the order they first speak. Each voice's embedding (its
voiceprint) is what the hub matches against the people you've named before.

Ported from the Eardrop app's diarize.py, which was tuned on real calls: sherpa-onnx's
pyannote-segmentation-3.0 finds the turns, every turn is embedded with WeSpeaker ResNet34, and the
turns are grouped with average linkage (sherpa-onnx's own complete linkage split one person into
many over an hour). Audio is personal: bind to localhost only; the hub reaches it over SSH.

Runs one job at a time (a lock); /health answers meanwhile. Stdlib + numpy + sherpa-onnx only.
"""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlparse

import numpy as np
import sherpa_onnx

RATE = 16000
SEGMENTATION = "sherpa-onnx-pyannote-segmentation-3-0/model.onnx"
EMBEDDING = "models/wespeaker_en_voxceleb_resnet34_LM.onnx"
# Shorter turns embed too noisily to vote; they join the closest voice after.
MIN_VOTING_SECONDS = 1.0
# A voice with less than this share of the voting speech is a fragment (a cough, crosstalk, a few
# turns of someone already found that embedded a little off) and joins the closest voice. At least
# MIN_VOICE_SECONDS so a short call keeps a person's few seconds; at most MAX_VOICE_FLOOR because a
# person who mostly answers in short turns can vote with under half a minute. Not applied when the
# speaker count is given.
MIN_VOICE_SHARE = 0.03
MIN_VOICE_SECONDS = 5.0
MAX_VOICE_FLOOR = 15.0
# Average cosine similarity between groups of turns at which they're one voice. Measured on real
# calls' system audio: 0.65 kept a 4-person call's 3 remote voices apart and a 66-minute 2-person
# call at 2 (0.50 merged the 3; 0.70 split the 2-person call into 3).
THRESHOLD = 0.65
# Half the hardware threads, at most 8: more collapsed from SMT oversubscription.
THREADS = max(1, min(8, (os.cpu_count() or 2) // 2))
# The offline diarizer holds a whole stream in memory (a 68-minute call peaked at 7.8 GB); ten-minute
# windows bound it. Turns are embedded and grouped over the whole stream, so labels hold across them.
WINDOW_SECONDS = 600
# The largest upload: about 5 hours of Opus, or 2 hours of 16-bit stereo wav.
MAX_BYTES = 1 << 30

BASE = os.environ.get("DIARIZE_MODELS", os.path.dirname(os.path.abspath(__file__)))
LOCK = threading.Lock()
_models: dict = {}


def diarizer():
    if "diarizer" not in _models:
        config = sherpa_onnx.OfflineSpeakerDiarizationConfig(
            segmentation=sherpa_onnx.OfflineSpeakerSegmentationModelConfig(
                pyannote=sherpa_onnx.OfflineSpeakerSegmentationPyannoteModelConfig(
                    model=f"{BASE}/{SEGMENTATION}",
                    window_shift_ratio=0.1,
                ),
                num_threads=THREADS,
            ),
            embedding=sherpa_onnx.SpeakerEmbeddingExtractorConfig(model=f"{BASE}/{EMBEDDING}", num_threads=THREADS),
            # Keep every turn apart; the grouping happens here.
            clustering=sherpa_onnx.FastClusteringConfig(num_clusters=-1, threshold=0.01),
            min_duration_on=0.3,
            min_duration_off=0.5,
        )
        if not config.validate():
            raise RuntimeError(f"invalid diarization model configuration (models in {BASE})")
        _models["diarizer"] = sherpa_onnx.OfflineSpeakerDiarization(config)
    return _models["diarizer"]


def extractor():
    if "extractor" not in _models:
        _models["extractor"] = sherpa_onnx.SpeakerEmbeddingExtractor(
            sherpa_onnx.SpeakerEmbeddingExtractorConfig(model=f"{BASE}/{EMBEDDING}", num_threads=THREADS)
        )
    return _models["extractor"]


def find_turns(audio: np.ndarray) -> list[tuple[float, float]]:
    """The turns, over WINDOW_SECONDS slices, in whole-stream times."""
    total = len(audio) / RATE
    turns: list[tuple[float, float]] = []
    start = 0.0
    while start < total:
        end = min(start + WINDOW_SECONDS, total)
        piece = audio[int(start * RATE) : int(end * RATE)]
        if len(piece) >= RATE // 2:
            result = diarizer().process(piece)
            turns.extend((float(t.start) + start, float(t.end) + start) for t in result.sort_by_start_time())
        start = end
    return turns


def embed(audio: np.ndarray, turns: list[tuple[float, float]]) -> np.ndarray:
    ex = extractor()
    rows = []
    for start, end in turns:
        stream = ex.create_stream()
        stream.accept_waveform(sample_rate=RATE, waveform=audio[int(start * RATE) : int(end * RATE)])
        stream.input_finished()
        row = np.asarray(ex.compute(stream), dtype=np.float64)
        rows.append(row / (np.linalg.norm(row) or 1.0))
    return np.array(rows).reshape(len(turns), -1)


def average_linkage(embeddings: np.ndarray, threshold: float, speakers: int) -> list[list[int]]:
    """Merges the two closest groups while their average cosine similarity is at least
    `threshold`, or until `speakers` groups remain when that is set."""
    sim = embeddings @ embeddings.T
    np.fill_diagonal(sim, -np.inf)
    sizes = np.ones(len(embeddings))
    groups = {i: [i] for i in range(len(embeddings))}
    while len(groups) > max(speakers, 1):
        i, j = np.unravel_index(np.argmax(sim), sim.shape)
        if speakers <= 0 and sim[i, j] < threshold:
            break
        merged = (sizes[i] * sim[i] + sizes[j] * sim[j]) / (sizes[i] + sizes[j])
        sim[i, :] = merged
        sim[:, i] = merged
        sim[j, :] = -np.inf
        sim[:, j] = -np.inf
        sim[i, i] = -np.inf
        sizes[i] += sizes[j]
        groups[i] += groups.pop(j)
    return list(groups.values())


def label_turns(turns, embeddings, threshold: float, speakers: int) -> list[int]:
    length = [end - start for start, end in turns]
    voting = [k for k, d in enumerate(length) if d >= MIN_VOTING_SECONDS] or list(range(len(turns)))
    groups = [[voting[k] for k in g] for g in average_linkage(embeddings[voting], threshold, speakers)]
    if speakers <= 0:
        talk = [sum(length[k] for k in g) for g in groups]
        floor = max(MIN_VOICE_SECONDS, min(MAX_VOICE_FLOOR, MIN_VOICE_SHARE * sum(talk)))
        groups = [g for g, t in zip(groups, talk) if t >= floor] or [groups[int(np.argmax(talk))]]
    centroids = np.array([embeddings[g].mean(axis=0) for g in groups])
    centroids /= np.linalg.norm(centroids, axis=1, keepdims=True)
    label = {k: n for n, g in enumerate(groups) for k in g}
    # Short turns and turns of a dropped voice go to the closest voice.
    for k in range(len(turns)):
        if k not in label:
            label[k] = int(np.argmax(centroids @ embeddings[k]))
    # Number voices in the order they first speak.
    order: dict[int, int] = {}
    for k in range(len(turns)):
        order.setdefault(label[k], len(order))
    return [order[label[k]] for k in range(len(turns))]


def fingerprint(turns, embeddings: np.ndarray) -> dict:
    """A voice's print: the talk-weighted mean of its turns' embeddings, from the turns long enough
    to vote when it has any, so a stray cough doesn't pull it."""
    length = np.array([end - start for start, end in turns])
    voting = length >= MIN_VOTING_SECONDS
    if not voting.any():
        voting[:] = True
    mean = (embeddings[voting] * length[voting, None]).sum(axis=0)
    mean /= np.linalg.norm(mean) or 1.0
    return {"embedding": [round(float(x), 6) for x in mean], "seconds": round(float(length.sum()), 2)}


def decode(path: str) -> np.ndarray:
    """Any audio file as 16 kHz mono float samples."""
    out = subprocess.run(
        ["ffmpeg", "-nostdin", "-v", "error", "-i", path, "-ac", "1", "-ar", str(RATE), "-f", "s16le", "-acodec", "pcm_s16le", "pipe:1"],
        capture_output=True,
        timeout=1800,
    )
    if out.returncode != 0:
        raise ValueError("ffmpeg couldn't read the audio: " + out.stderr.decode(errors="replace").strip()[-300:])
    return np.frombuffer(out.stdout, dtype=np.int16).astype(np.float32) / 32768.0


def diarize(audio: np.ndarray, speakers: int = -1, threshold: float = THRESHOLD) -> dict:
    turns = find_turns(audio)
    duration = round(len(audio) / RATE, 2)
    if not turns:
        return {"segments": [], "voices": {}, "duration": duration}
    embeddings = embed(audio, turns)
    labels = label_turns(turns, embeddings, threshold, speakers)
    voices = {}
    for voice in sorted(set(labels)):
        members = [k for k, label in enumerate(labels) if label == voice]
        voices[str(voice)] = fingerprint([turns[k] for k in members], embeddings[members])
    segments = [
        {"start": round(start, 3), "end": round(end, 3), "speaker": str(label)}
        for (start, end), label in zip(turns, labels)
    ]
    return {"segments": segments, "voices": voices, "duration": duration}


class Handler(BaseHTTPRequestHandler):
    server_version = "agentum-diarize/1"

    def send(self, code: int, body: dict) -> None:
        data = json.dumps(body).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, fmt, *args):  # one line per request, no bodies
        sys.stderr.write("%s %s\n" % (self.log_date_time_string(), fmt % args))

    def do_GET(self):
        if urlparse(self.path).path == "/health":
            self.send(200, {"ok": True, "busy": LOCK.locked(), "threads": THREADS, "models": BASE})
        else:
            self.send(404, {"error": "not found"})

    def do_POST(self):
        url = urlparse(self.path)
        if url.path != "/diarize":
            return self.send(404, {"error": "not found"})
        try:
            size = int(self.headers.get("Content-Length") or 0)
        except ValueError:
            size = 0
        if size <= 0:
            return self.send(400, {"error": "send the audio as the request body (with Content-Length)"})
        if size > MAX_BYTES:
            return self.send(413, {"error": "the audio is too large"})
        q = parse_qs(url.query)
        try:
            speakers = int(q.get("speakers", ["-1"])[0])
            threshold = float(q.get("threshold", [str(THRESHOLD)])[0])
        except ValueError:
            return self.send(400, {"error": "speakers must be a whole number and threshold a number"})
        with tempfile.NamedTemporaryFile(prefix="diarize-", suffix=".audio") as f:
            left = size
            while left > 0:
                chunk = self.rfile.read(min(left, 1 << 20))
                if not chunk:
                    return self.send(400, {"error": "the upload stopped early"})
                f.write(chunk)
                left -= len(chunk)
            f.flush()
            with LOCK:
                t0 = time.monotonic()
                try:
                    audio = decode(f.name)
                except (ValueError, subprocess.TimeoutExpired) as e:
                    return self.send(400, {"error": str(e)})
                try:
                    out = diarize(audio, speakers, threshold)
                except Exception as e:  # noqa: BLE001 — the hub keeps its transcript without names
                    sys.stderr.write(f"diarize failed: {e!r}\n")
                    return self.send(500, {"error": f"diarization failed: {e}"})
                sys.stderr.write(
                    f"diarized {out['duration']:.0f} s into {len(out['voices'])} voices, "
                    f"{len(out['segments'])} turns, in {time.monotonic() - t0:.1f} s\n"
                )
        self.send(200, out)


def main() -> int:
    p = argparse.ArgumentParser()
    p.add_argument("--host", default="127.0.0.1")
    p.add_argument("--port", type=int, default=8801)
    a = p.parse_args()
    # Load the models now, so a broken install fails at start rather than on the first meeting.
    diarizer()
    extractor()
    srv = ThreadingHTTPServer((a.host, a.port), Handler)
    sys.stderr.write(f"agentum-diarize on {a.host}:{a.port}, models in {BASE}, {THREADS} threads\n")
    srv.serve_forever()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
