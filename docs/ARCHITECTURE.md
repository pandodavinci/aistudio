# Architecture

```
┌────────────────────┐  HTTP + WebSocket  ┌──────────────────────────────────────┐
│ studio-gui (Rune)  │ ─────────────────▶ │ studiod (Rust: axum, tokio)          │
│ tracks, transport, │                    │ • job queue, song folders            │
│ cpal mixer         │                    │ • GPU residency, idle-unload         │
└────────────────────┘                    │ • supervises the two Python workers  │
┌────────────────────┐  MCP (M2)          │                                      │
│ Claude / any agent │ ─────────────────▶ │                                      │
└────────────────────┘                    └─────────┬──────────────────┬─────────┘
                                   JSON Lines/stdio │                  │ one process per job
                                   own proc group   ▼                  ▼
                              ┌──────────────────────────┐  ┌───────────────────────────┐
                              │ acemusic.engine (Flash)  │  │ worker/stems.py           │
                              │ plan→ABC→tokens→DiT→wav  │  │ audio-separator htdemucs_6s│
                              └──────────────────────────┘  └───────────────────────────┘
```

## Cargo workspace

| Crate | Role |
|---|---|
| `crates/studio-core` | Shared types (`SongRequest`, `Song`, `Track`, `Event`). Serde only. |
| `crates/studio-engine` | Spawns and supervises the Flash engine and the stems worker; JSON Lines protocol; process-group / Job Object kill. |
| `crates/studio-server` | `studiod` binary: HTTP + WS API, queue, song storage, idle-unload. |
| `crates/studio-gui` | Rune desktop app. Only talks to `studiod`, and starts it if it isn't running. |
| `crates/studio-mcp` (M2) | stdio MCP shim forwarding to `studiod`. |
| `worker/` | Python: `stems.py` + its `pyproject.toml` (uv). |

## Decisions

- **GUI: [Rune](https://github.com/anomalyco/rune)** (MIT, by Anomaly, the opencode team). Native GPU
  rendering on Windows and Linux. It has `canvas`/`Path` for waveforms, `Live<f32>` for a
  60 fps playhead driven from the audio thread, drag for seek and volume, virtual lists, and
  **headless rendering to PNG**, so Claude can check the UI without a screen.
  Pre-release: **pin a `dev` rev** and bump on purpose.
- **Audio playback: our own mixer on `cpal`**, not Rune's `Player`. We need sample-accurate
  sync of 6 stems with per-track gain/mute/solo. WAVs are read with `hound`.
- **Inference stays in Python.** In M1 it reuses the runtime the official app installed
  (`~/.local/share/acemusic/runtime/<hash>/venv`) and its weights (`~/.local/share/acemusic/models`).
  M3 builds our own env with `uv` from the Apache-2.0 `acemusic` project.
- **Tracks come from separation** (Flash outputs one stereo mix). `htdemucs_6s` gives
  vocals, drums, bass, guitar, piano and other. Instrumentals simply get an empty vocal lane, which we hide.
- **The GPU belongs to the server.** Lazy load on first generate, idle-unload, explicit unload,
  unload on shutdown. The GUI never holds models.

## Engine gotchas (from reading `acemusic/engine.py`)

1. On parent death the engine calls `os.killpg(os.getpgrp(), SIGTERM)`. **Spawn it with
   `process_group(0)`**, or it kills studiod's own group.
2. The vLLM `EngineCore` grandchild **ignores SIGTERM** (that's the official app's leak).
   Unload = `{"op":"shutdown"}` → wait → SIGTERM the group → SIGKILL the group → check VRAM.
3. Windows: the engine reads one `{"op":"supervised"}` line before starting. Put it in a
   Job Object with `KILL_ON_JOB_CLOSE`.
4. It takes an exclusive lock on `<out>/engine.lock`, so use our own `--out` dir. That also
   lets the official app and ours coexist on disk.
5. Messages ≤ 4 MiB; audio goes through files, not the pipe.

## Song folder

```
~/.local/share/studio/songs/<id>/     (Windows: %LOCALAPPDATA%\studio\songs\<id>\)
  song.json      request, plan, ABC, seed, status, durations
  mix.wav        48 kHz stereo
  stems/vocals.wav drums.wav bass.wav guitar.wav piano.wav other.wav
```

## VRAM budget (RTX 3060 12 GB)

Flash measured at ~5.2 GB resident (int8 LM + vLLM KV cache, DiT swapped to host when idle).
Stem separation runs after generation in its own process (~2–3 GB, to be measured in the
spike). If both don't fit, studiod unloads Flash before separating.
