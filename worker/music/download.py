"""Download ACE Music V1 Flash weights from Hugging Face into Studio's models folder.

stdout = JSON Lines only; all library logs go to stderr.
Only the subfolders needed for this machine (dit, decoder, and one LM precision) are fetched.
"""
import argparse
import fnmatch
import json
import sys
from pathlib import Path

_OUT = sys.stdout
sys.stdout = sys.stderr

REPO_ID = "ACE-Music/ACE-Music-V1-Flash"


def emit(**ev):
    _OUT.write(json.dumps(ev) + "\n")
    _OUT.flush()


def lm_folder(bits: int, mlx: bool) -> str:
    if mlx:
        return "lm-mlx-8bit" if bits == 8 else "lm-mlx-4bit"
    if bits == 4:
        return "lm-int4"
    if bits == 16:
        return "lm"
    return "lm-int8"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", required=True, help="Destination models directory")
    ap.add_argument("--bits", type=int, default=8, choices=[4, 8, 16])
    ap.add_argument("--mlx", action="store_true", help="Download Apple Silicon MLX LM weights")
    a = ap.parse_args()

    out = Path(a.out).resolve()
    out.mkdir(parents=True, exist_ok=True)
    lm = lm_folder(a.bits, a.mlx)
    patterns = ["config.json", "dit/*", "decoder/*", f"{lm}/*"]

    emit(event="stage", stage="downloading model")
    from huggingface_hub import HfApi, hf_hub_download
    from tqdm import tqdm as _BaseTqdm

    api = HfApi()
    info = api.repo_info(REPO_ID, files_metadata=True)
    wanted = [
        s for s in (info.siblings or [])
        if any(fnmatch.fnmatch(s.rfilename, p) for p in patterns)
    ]
    if not wanted:
        raise RuntimeError(f"no files matched {patterns} in {REPO_ID}")

    total_bytes = sum(s.size or 0 for s in wanted)
    done_bytes = 0
    max_frac = 0.0
    emit(event="progress", fraction=0.0)

    def emit_frac(frac: float):
        nonlocal max_frac
        if frac > max_frac:
            max_frac = frac
            emit(event="progress", fraction=round(max_frac, 4))

    for s in wanted:
        size = s.size or 0
        local = out / s.rfilename
        if local.is_file() and (size == 0 or local.stat().st_size == size):
            done_bytes += size
            if total_bytes > 0:
                emit_frac(min(0.99, done_bytes / total_bytes))
            continue

        file_base = done_bytes

        class _Progress(_BaseTqdm):
            def __init__(self, *args, **kwargs):
                kwargs["file"] = sys.stderr
                super().__init__(*args, **kwargs)

            def update(self, n=1):
                res = super().update(n)
                if total_bytes > 0:
                    emit_frac(min(0.99, (file_base + self.n) / total_bytes))
                return res

        hf_hub_download(
            repo_id=REPO_ID,
            filename=s.rfilename,
            local_dir=str(out),
            tqdm_class=_Progress,
        )
        done_bytes += size
        if total_bytes > 0:
            emit_frac(min(0.99, done_bytes / total_bytes))

    # One line per language model that is complete: another precision may have been fetched before.
    marker = out / ".studio-complete"
    complete = set(marker.read_text().split()) if marker.is_file() else set()
    marker.write_text("".join(f"{name}\n" for name in sorted(complete | {lm})))
    emit(event="done", models=str(out), lm=lm)


if __name__ == "__main__":
    try:
        main()
    except SystemExit:
        raise
    except BaseException as e:  # noqa
        emit(event="error", message=f"{type(e).__name__}: {e}")
        sys.exit(1)
