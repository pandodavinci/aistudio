# Architecture

```
┌────────────────────┐  HTTP + WebSocket  ┌──────────────────────────────────────┐
│ studio-gui (Rune)  │ ─────────────────▶ │ studiod (Rust: axum, tokio)          │
│ tracks, transport, │                    │ • job queue, song folders            │
│ cpal mixer         │                    │ • GPU residency, idle-unload         │
└────────────────────┘                    │ • supervises the two Python workers  │
┌────────────────────┐  MCP /mcp (HTTP)   │ • MCP tools (rmcp, same process)     │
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
| `crates/studio-server` | `studiod` binary on `127.0.0.1:7777`: HTTP + WS API, job queue, song storage, and the **MCP endpoint `/mcp`** (official Rust SDK `rmcp`, streamable HTTP). REST and MCP call the same internal functions. |
| `crates/studio-cli` | `studio generate` / `studio separate`: thin dev CLI used for steps P1–P2. |
| `crates/studio-gui` | Rune desktop app. Only talks to `studiod` (REST + WS), never touches the GPU. |
| `worker/` | Python: `stems.py` + its `pyproject.toml` (uv). |

## Songs and jobs

A **Song** has a `source`: `generated` (with its request, plan and score) or `imported` (with the
original file name). Both end with a `mix.wav`. **Separate** is a job that runs on any song:

| Job | Input | Output |
|---|---|---|
| `generate` | caption, lyrics?, duration?, bpm?, key?, seed?, `separate` (default true) | `mix.wav`, then a `separate` job |
| `import` | path to FLAC/WAV/MP3/OGG (or upload from the GUI), `separate` (default true) | `mix.wav` via ffmpeg (48 kHz stereo), then a `separate` job |
| `separate` | song id | `stems/*.wav` |

One GPU job at a time (FIFO). Every state change is broadcast on `WS /events`, which is how a
song requested over MCP shows up live in the GUI.

## MCP tools (prototype)

| Tool | Does |
|---|---|
| `generate_music` | queue a song → `song_id` |
| `import_audio` | queue import (+ separation) of a local file → `song_id` |
| `separate` | (re)separate an existing song |
| `get_song` | status, progress, file paths of the mix and each track |
| `list_songs` | library |
| `export_song` | copy mix and/or chosen tracks as WAV to a folder (e.g. a game's `assets/music/`) |
| `unload_models` | free the GPU now |

Long jobs return at once with an id; the caller polls `get_song`. Register it from any project with:
`claude mcp add --transport http studio http://127.0.0.1:7777/mcp`

## Decisions

- **GUI: [Rune](https://github.com/anomalyco/rune)** (MIT, by Anomaly, the opencode team). Native GPU
  rendering on Windows and Linux. It has `canvas`/`Path` for waveforms, `Live<f32>` for a
  60 fps playhead driven from the audio thread, drag for seek and volume, virtual lists, and
  **headless rendering to PNG**, so Claude can check the UI without a screen.
  Pre-release: **pin a `dev` rev** and bump on purpose.
- **Audio playback: our own mixer on `cpal`**, not Rune's `Player`. We need sample-accurate
  sync of 6 stems with per-track gain/mute/solo. WAVs are read with `hound`.
- **We only use the model, not their app.** Inference is their Apache-2.0 Python package
  (`acemusic`): weights alone can't run without it. The prototype uses the copy and the weights
  already on disk (`~/.local/share/acemusic/runtime/<hash>/venv`, `~/.local/share/acemusic/models`),
  read-only. The polish phase builds our own env with `uv` and downloads the weights itself.
- **Separation:** `audio-separator` (MIT) with `htdemucs_6s`, in its own uv env and process.
  ffmpeg decodes imports.
- **Tracks come from separation** (Flash outputs one stereo mix). `htdemucs_6s` gives
  vocals, drums, bass, guitar, piano and other. Instrumentals simply get an empty vocal lane, which we hide.
- **The GPU belongs to the server.** Lazy load on first generate, idle-unload, explicit unload,
  unload on shutdown. The GUI never holds models.

## Engine behavior our server must handle (from reading `acemusic/engine.py`)

1. On parent death the engine calls `os.killpg(os.getpgrp(), SIGTERM)`. **Spawn it with
   `process_group(0)`**, or it kills studiod's own group.
2. The engine's vLLM `EngineCore` grandchild **ignores SIGTERM**, so it would stay on the GPU.
   Unload = `{"op":"shutdown"}` → wait → SIGTERM the group → SIGKILL the group → check VRAM.
   (P1 also tries the engine's non-vLLM LM backend, `nanovllm`. If it's fast enough, there's no grandchild at all.)
3. Windows: the engine reads one `{"op":"supervised"}` line before starting. Put it in a
   Job Object with `KILL_ON_JOB_CLOSE`.
4. It takes an exclusive lock on `<out>/engine.lock`, so use our own `--out` dir.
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
