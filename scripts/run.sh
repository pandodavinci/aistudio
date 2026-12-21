#!/usr/bin/env bash
# Start the prototype: studiod (background) + the GUI. Ctrl-C or closing the GUI stops both,
# and stopping studiod unloads the model from the GPU.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --release -p studio-server -p studio-gui
./target/release/studiod &
SERVER=$!
trap 'kill -INT $SERVER 2>/dev/null; wait $SERVER 2>/dev/null' EXIT
sleep 1
./target/release/studio-gui
