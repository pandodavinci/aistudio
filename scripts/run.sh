#!/usr/bin/env bash
# Studio launcher (Linux / macOS). Windows: scripts/run.ps1 (same modes).
#
#   scripts/run.sh            app: server + GUI. If a server is already running, the GUI just
#                             connects to it and leaves it running when closed; otherwise the
#                             server started here stops (and frees the GPU) when the GUI closes.
#   scripts/run.sh server     server only (for MCP clients). Ctrl-C stops it and frees the GPU.
#   scripts/run.sh gui        GUI only, connects to a running server.
#
# Options go to studiod: --port N (or STUDIO_PORT), --idle-unload MIN (default 10, 0 = never).
# Logs: ~/.local/share/spacebench/aistudio/logs/{studiod.log,gui.log,flash-engine.log}
set -euo pipefail
cd "$(dirname "$0")/.."
MODE="${1:-app}"
case "$MODE" in app|server|gui) shift || true ;; -*) MODE=app ;; *) echo "usage: $0 [app|server|gui] [--port N] [--idle-unload MIN]"; exit 2 ;; esac

# --port also for the GUI and the health check.
ARGS=("$@")
for ((i = 0; i < ${#ARGS[@]}; i++)); do
  case "${ARGS[$i]}" in
    --port) export STUDIO_PORT="${ARGS[$((i + 1))]:-}" ;;
    --port=*) export STUDIO_PORT="${ARGS[$i]#--port=}" ;;
  esac
done
PORT="${STUDIO_PORT:-7777}"
running() { curl -fsS -m 1 "http://127.0.0.1:$PORT/api/health" >/dev/null 2>&1; }

case "$MODE" in
  server)
    cargo build --release -p studio-server
    exec ./target/release/studiod "$@"
    ;;
  gui)
    cargo build --release -p studio-gui
    running || echo "No server on port $PORT yet: start one with 'scripts/run.sh server'. The GUI reconnects by itself."
    exec ./target/release/studio-gui
    ;;
  app)
    cargo build --release -p studio-server -p studio-gui
    if running; then
      echo "Using the server already running on port $PORT (it keeps running after the GUI closes)."
      exec ./target/release/studio-gui
    fi
    ./target/release/studiod "$@" &
    SERVER=$!
    trap 'echo "Stopping studio server and freeing the GPU…"; kill -INT $SERVER 2>/dev/null; wait $SERVER 2>/dev/null; echo "Stopped."' EXIT
    for _ in $(seq 50); do running && break; kill -0 $SERVER 2>/dev/null || exit 1; sleep 0.1; done
    ./target/release/studio-gui
    ;;
esac
