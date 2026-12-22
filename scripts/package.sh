#!/usr/bin/env bash
# Puts a release build together in dist/<name>: the three programs, the Python workers (their
# environments and the models are installed on first use) and a note on how to start.
#   scripts/package.sh studio-linux        after: cargo build --release
set -euo pipefail
cd "$(dirname "$0")/.."
NAME="${1:?name of the folder}"; EXE="${2:-}"
OUT="dist/$NAME"
rm -rf "$OUT"
mkdir -p "$OUT/worker/music"
cp "target/release/studio-gui$EXE" "target/release/studiod$EXE" "target/release/studio$EXE" "$OUT/"
cp worker/stems.py worker/midi.py worker/pyproject.toml worker/uv.lock "$OUT/worker/"
cp worker/music/download.py worker/music/pyproject.toml worker/music/uv.lock "$OUT/worker/music/"
cat > "$OUT/READ ME FIRST.txt" <<EOF
SpaceBench AI Studio

Start "studio-gui$EXE". It starts its own server and stops it when you close it.

Needed once, for making and splitting songs (the editor, synth and effects work without):
  uv      https://docs.astral.sh/uv/     installs the Python parts by itself
  ffmpeg  https://ffmpeg.org/            to import audio files
The first song downloads the model (about 9 GB) and needs an NVIDIA card with 12 GB, or a Mac with Apple silicon.

With Claude Code or another agent next to it:
  claude mcp add studio -- "<this folder>/studio$EXE" mcp

Windows and macOS builds are made automatically and have not been tried by hand yet.
EOF
echo "$OUT: $(du -sh "$OUT" | cut -f1)"
