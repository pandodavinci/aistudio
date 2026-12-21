# Stem separation worker
Setup: `uv sync --project worker` (CUDA torch cu128 on Linux/Windows; needs `ffmpeg` on PATH).
Run:
`uv run --project worker python worker/stems.py --input <audio> --out <dir> [--model-dir <dir>] [--model htdemucs_6s.yaml] [--cpu]`
Writes `<out>/source.wav` (48k stereo s16) and `<out>/stems/{vocals,drums,bass,guitar,piano,other}.wav`.
stdout = JSON Lines (`stage`, `progress`, `done` with per-stem `peak`, or `error` + exit 1); logs on stderr.
Default model dir: `$STUDIO_DATA_DIR/models/separator`, else `~/.local/share/studio/models/separator` (Linux) / `%LOCALAPPDATA%\studio\models\separator` (Windows).
