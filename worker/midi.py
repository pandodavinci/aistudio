"""Transcription worker: one pitched track (a separated stem) -> notes. Runs on the CPU.

Model: Spotify's basic-pitch (Apache-2.0), its ONNX file only, taken from the PyPI wheel on first
use. Its Python package is not installed: it would pull in TensorFlow. The note decoding below
follows basic_pitch/note_creation.py.

stdout = JSON Lines: {"event": "stage"|"progress"|"done"|"error", ...}; "done" has
"notes": [[start_seconds, end_seconds, midi_pitch, velocity 1-127], ...] by start time.
"""
import argparse
import hashlib
import io
import json
import os
import sys
import urllib.request
import zipfile
from pathlib import Path

_OUT = sys.stdout
sys.stdout = sys.stderr

WHEEL = ("https://files.pythonhosted.org/packages/99/0e/3a36d22562daeb0ae3c78ac78da3f8dba96543c5576ed57d4acb8ddbab5b/"
         "basic_pitch-0.4.0-py2.py3-none-any.whl")
WHEEL_SHA256 = "738adb503aae7fdfc7d1e1511aa0ce35052315f260a19531ef4c356708425db0"
MODEL_IN_WHEEL = "basic_pitch/saved_models/icassp_2022/nmp.onnx"

SR = 22050
HOP = 256
WINDOW = 2 * SR - HOP
OVERLAP_FRAMES = 30
STEP = WINDOW - OVERLAP_FRAMES * HOP
PITCH_OFFSET = 21  # bin 0 = A0
ONSET, FRAME, MIN_FRAMES, ENERGY_TOL = 0.5, 0.3, 11, 11
# Sounding range (MIDI pitch) of each stem, wide: drops separation bleed far outside it.
RANGES = {"bass": (24, 67), "vocals": (36, 84), "guitar": (38, 91), "piano": (21, 108), "other": (28, 103)}


def emit(**ev):
    _OUT.write(json.dumps(ev) + "\n")
    _OUT.flush()


def model_file(model_dir: Path) -> Path:
    path = model_dir / "nmp.onnx"
    if not path.is_file():
        emit(event="stage", stage="downloading model")
        with urllib.request.urlopen(WHEEL, timeout=60) as r:
            wheel = r.read()
        if hashlib.sha256(wheel).hexdigest() != WHEEL_SHA256:
            raise RuntimeError("the downloaded transcription model has the wrong checksum")
        model_dir.mkdir(parents=True, exist_ok=True)
        tmp = path.with_suffix(".tmp")
        tmp.write_bytes(zipfile.ZipFile(io.BytesIO(wheel)).read(MODEL_IN_WHEEL))
        os.replace(tmp, path)
    return path


def activations(audio, model: Path):
    """(onsets, frames, seconds of each frame), one column per pitch."""
    import numpy as np
    import onnxruntime as ort

    session = ort.InferenceSession(str(model), providers=["CPUExecutionProvider"])
    half = OVERLAP_FRAMES // 2
    padded = np.concatenate([np.zeros(half * HOP, np.float32), audio])
    starts = range(0, len(padded), STEP)
    onsets, frames, times = [], [], []
    for i, start in enumerate(starts):
        window = padded[start:start + WINDOW]
        window = np.pad(window, (0, WINDOW - len(window)))[None, :, None]
        note, onset = session.run(["StatefulPartitionedCall:1", "StatefulPartitionedCall:2"], {"serving_default_input_2:0": window})
        keep = slice(half, note.shape[1] - half)
        # Kept frames of neighbouring windows overlap by a fraction of a frame: cut at the next one.
        t = (start + np.arange(note.shape[1] - 2 * half) * HOP) / SR
        inside = t < (start + STEP) / SR
        onsets.append(onset[0, keep][inside])
        frames.append(note[0, keep][inside])
        times.append(t[inside])
        if i % 8 == 0:
            emit(event="progress", fraction=round(i / len(starts), 3))
    return np.concatenate(onsets), np.concatenate(frames), np.concatenate(times)


def decode(onsets, frames, times, low, high):
    import numpy as np

    for a in (onsets, frames):
        a[:, :max(0, low - PITCH_OFFSET)] = 0
        a[:, high - PITCH_OFFSET + 1:] = 0
    # Sudden rises of a pitch count as onsets too.
    rise = np.minimum(frames - np.pad(frames, ((1, 0), (0, 0)))[:-1], frames - np.pad(frames, ((2, 0), (0, 0)))[:-2])
    rise = np.maximum(rise, 0)
    rise[:2] = 0
    if rise.max() > 0:
        onsets = np.maximum(onsets, rise * onsets.max() / rise.max())
    peak = np.zeros_like(onsets, bool)
    peak[1:-1] = (onsets[1:-1] > onsets[:-2]) & (onsets[1:-1] > onsets[2:]) & (onsets[1:-1] >= ONSET)
    energy = frames.copy()
    n = len(frames)
    notes = []
    # Later notes first: an earlier one then ends where the next begins.
    for start, pitch in sorted(zip(*np.nonzero(peak)), reverse=True):
        i, below = start + 1, 0
        while i < n - 1 and below < ENERGY_TOL:
            below = below + 1 if energy[i, pitch] < FRAME else 0
            i += 1
        end = i - below
        if end - start <= MIN_FRAMES:
            continue
        energy[start:end, max(0, pitch - 1):pitch + 2] = 0
        level = float(frames[start:end, pitch].mean())
        notes.append([round(float(times[start]), 3), round(float(times[end]), 3), int(pitch) + PITCH_OFFSET,
                      max(1, min(127, round(level * 127)))])
    return without_ghosts(sorted(notes))


def without_ghosts(notes):
    """Drop overtones heard as notes: they sound with a clearly louder note one to three harmonics below."""
    out = []
    for start, end, pitch, velocity in notes:
        ghost = any(pitch - p in (12, 19, 24) and velocity < 0.75 * v and s < start + 0.05 and e > start + 0.05
                    for s, e, p, v in notes)
        if not ghost:
            out.append([start, end, pitch, velocity])
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--input", required=True)
    ap.add_argument("--track", required=True, help="stem name: sets the pitch range")
    ap.add_argument("--model-dir", required=True)
    a = ap.parse_args()
    if a.track == "drums":
        raise ValueError("drums have no pitch to transcribe")
    model = model_file(Path(a.model_dir))
    emit(event="stage", stage="transcribing")
    import librosa
    audio, _ = librosa.load(a.input, sr=SR, mono=True)
    low, high = RANGES.get(a.track, (21, 108))
    emit(event="done", notes=decode(*activations(audio, model), low, high))


if __name__ == "__main__":
    try:
        main()
    except SystemExit:
        raise
    except BaseException as e:  # noqa
        emit(event="error", message=f"{type(e).__name__}: {e}")
        sys.exit(1)
