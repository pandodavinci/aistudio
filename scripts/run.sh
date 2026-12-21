#!/usr/bin/env bash
# Start the prototype: studiod (background) + the GUI. Closing the GUI stops the server too,
# which cancels a running job and frees the GPU (~5 s).
# Logs: ~/.local/share/studio/logs/{studiod.log,gui.log,flash-engine.log}
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --release -p studio-server -p studio-gui
./target/release/studiod &
SERVER=$!
trap 'echo "Stopping studio server and freeing the GPU…"; kill -INT $SERVER 2>/dev/null; wait $SERVER 2>/dev/null; echo "Stopped."' EXIT
sleep 1
./target/release/studio-gui
