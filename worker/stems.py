"""Stem separation worker: any audio -> 6 stems (htdemucs_6s) via audio-separator.

stdout = JSON Lines only; all library logs go to stderr.
"""
import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

# Keep the real stdout for JSON events; route everything else (prints from libs) to stderr.
_OUT = sys.stdout
sys.stdout = sys.stderr

SR = 48000
STEMS = ["vocals", "drums", "bass", "guitar", "piano", "other"]


def emit(**ev):
    _OUT.write(json.dumps(ev) + "\n")
    _OUT.flush()


def default_model_dir() -> Path:
    base = os.environ.get("STUDIO_DATA_DIR")
    if base:
        return Path(base) / "models" / "separator"
    if os.name == "nt":
        root = os.environ.get("LOCALAPPDATA") or str(Path.home() / "AppData" / "Local")
        return Path(root) / "spacebench" / "aistudio" / "models" / "separator"
    return Path.home() / ".local" / "share" / "spacebench" / "aistudio" / "models" / "separator"


def ensure_ffmpeg(tools: Path):
    """Importing and the splitter library call `ffmpeg`. Without one on the computer, use the one that came
    with the worker, under the name they expect."""
    if shutil.which("ffmpeg"):
        return
    import imageio_ffmpeg
    exe = tools / ("ffmpeg.exe" if os.name == "nt" else "ffmpeg")
    bundled = Path(imageio_ffmpeg.get_ffmpeg_exe())
    if not exe.is_file() or exe.stat().st_size != bundled.stat().st_size:
        tools.mkdir(parents=True, exist_ok=True)
        part = exe.with_name(f"{os.getpid()}-{exe.name}")
        shutil.copy2(bundled, part)
        os.replace(part, exe)
    os.environ["PATH"] = str(tools) + os.pathsep + os.environ.get("PATH", "")


def convert(src: Path, dst: Path):
    r = subprocess.run(
        ["ffmpeg", "-y", "-v", "error", "-i", str(src), "-vn", "-ar", str(SR), "-ac", "2",
         "-c:a", "pcm_s16le", str(dst)],
        stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
    if r.returncode != 0:
        raise RuntimeError(f"ffmpeg failed: {r.stderr.strip()[-500:]}")


def patch_tqdm():
    """Best-effort progress: wrap tqdm.update to emit fractions."""
    try:
        import tqdm as tq
        orig = tq.tqdm.update

        def update(self, n=1):
            r = orig(self, n)
            if self.total:
                emit(event="progress", fraction=round(min(1.0, self.n / self.total), 4))
            return r

        tq.tqdm.update = update
    except Exception:
        pass


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--input", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--model-dir")
    ap.add_argument("--model", default="htdemucs_6s.yaml")
    ap.add_argument("--cpu", action="store_true")
    ap.add_argument("--source", default="source.wav",
                    help="file name of the 48 kHz copy written in --out (skipped if --input is that file)")
    ap.add_argument("--convert-only", action="store_true", help="only write the 48 kHz copy")
    a = ap.parse_args()

    out = Path(a.out).resolve()
    out.mkdir(parents=True, exist_ok=True)
    model_dir = Path(a.model_dir) if a.model_dir else default_model_dir()
    model_dir.mkdir(parents=True, exist_ok=True)
    ensure_ffmpeg(model_dir.parent / "tools")

    source = out / a.source
    if Path(a.input).resolve() != source:
        emit(event="stage", stage="converting")
        convert(Path(a.input), source)
    if a.convert_only:
        import soundfile as sf
        info = sf.info(str(source))
        emit(event="done", source=str(source), duration_secs=round(info.frames / info.samplerate, 2), stems=[])
        return
    stems_dir = out / "stems"
    stems_dir.mkdir(exist_ok=True)

    emit(event="stage", stage="loading model")
    if a.cpu:
        os.environ["CUDA_VISIBLE_DEVICES"] = ""
    import numpy as np
    import soundfile as sf
    from audio_separator.separator import Separator

    work = Path(tempfile.mkdtemp(prefix="sep_", dir=out))
    try:
        sep = Separator(model_file_dir=str(model_dir), output_dir=str(work),
                        output_format="WAV", log_level=30)
        sep.load_model(model_filename=a.model)
        patch_tqdm()

        emit(event="stage", stage="separating")
        files = sep.separate(str(source))

        emit(event="stage", stage="writing")
        found = {}
        for f in files:
            p = Path(f)
            if not p.is_absolute():
                p = work / p.name
            low = p.name.lower()
            for s in STEMS:
                if f"({s})" in low or f"_{s}" in low:
                    found[s] = p
        missing = [s for s in STEMS if s not in found]
        if missing:
            raise RuntimeError(f"model did not produce stems: {missing}; got {files}")

        result = []
        duration = 0.0
        for s in STEMS:
            data, sr = sf.read(str(found[s]), dtype="float32", always_2d=True)
            if sr != SR:
                import soxr
                data = soxr.resample(data, sr, SR)
            if data.shape[1] == 1:
                data = np.repeat(data, 2, axis=1)
            data = np.clip(data[:, :2], -1.0, 1.0)
            dst = stems_dir / f"{s}.wav"
            sf.write(str(dst), data, SR, subtype="PCM_16")
            duration = max(duration, len(data) / SR)
            result.append({"name": s, "path": str(dst), "peak": round(float(np.abs(data).max()), 4)})
            found[s].unlink(missing_ok=True)
    finally:
        shutil.rmtree(work, ignore_errors=True)
    emit(event="done", source=str(source), duration_secs=round(duration, 2), stems=result)


if __name__ == "__main__":
    try:
        main()
    except SystemExit:
        raise
    except BaseException as e:  # noqa
        emit(event="error", message=f"{type(e).__name__}: {e}")
        sys.exit(1)
