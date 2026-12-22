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
cp LICENSE "$OUT/"
# uv (MIT or Apache-2.0, https://github.com/astral-sh/uv) installs the Python parts; Studio looks for it beside itself.
cp "$(command -v "uv$EXE")" "$OUT/uv$EXE"
cp worker/stems.py worker/midi.py worker/pyproject.toml worker/uv.lock "$OUT/worker/"
cp worker/music/download.py worker/music/pyproject.toml worker/music/uv.lock "$OUT/worker/music/"
cat > "$OUT/READ ME FIRST.txt" <<EOF
SpaceBench AI Studio

Start "studio-gui$EXE". It starts its own server and stops it when you close it.

Nothing else to install. Keep this folder in a normal place, such as your home or documents folder: the parts for
making and splitting songs are added to it the first time you use them. That first time is long: about 9 GB for the
music model. Making songs needs an NVIDIA card with 12 GB, or a Mac with Apple silicon and 16 GB. The editor, synth
and effects work without.

With Claude Code or another agent next to it, once:
  claude mcp add studio -- "<this folder>/studio$EXE" mcp

Windows warns at the first start, because this program is not signed. macOS refuses to open it: allow it once in
Terminal, then start it:
  xattr -dr com.apple.quarantine "<this folder>"

Windows and macOS builds are made automatically and have not been tried by hand yet.
EOF
echo "$OUT: $(du -sh "$OUT" | cut -f1)"
