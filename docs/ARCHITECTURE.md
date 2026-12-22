# SpaceBench AI Studio: architecture

## Core principle: one studio, many interfaces

**The server is the studio. Everything else is an interface to it.** `studiod` holds the songs and performs every
action; the desktop app and MCP are two equal ways in. A command line or a web page could be added without
touching the core.

- **An action is written in the server first** (`state.rs`, or a crate it uses), once. REST and MCP only translate.
- **Equal reach:** what the user can do in the app an agent can do over MCP, and the other way round. A new action
  is finished when both have it; the few exceptions are listed in FEATURES.md with the reason.
- **Interfaces hold no truth of their own**, only what is being typed or dragged. A change made in one shows
  in the others at once (`Event`).
- **What only an interface can do, the server can ask for:** playing sound and showing things happen in the app, so
  agents steer it through the server (`AppCommand`), and it tells the server what it shows (`View`).

```
┌────────────────────┐  HTTP + WebSocket  ┌──────────────────────────────────────┐
│ studio-gui (Rune)  │ ─────────────────▶ │ studiod (Rust: axum, tokio)          │
│ tracks, transport, │                    │ • job queue, generations, projects   │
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
| `crates/studio-core` | Shared types (`GenerateRequest`, `ImportRequest`, `Generation`, `Project`, `Job`, `Event`). Serde only. |
| `crates/studio-engine` | Spawns and supervises the Flash engine and the stems worker; JSON Lines protocol; process-group / Job Object kill. |
| `crates/studio-server` | `studiod` binary on `127.0.0.1:7777`: HTTP + WS API, job queue, storage, and the **MCP endpoint `/mcp`** (official Rust SDK `rmcp`, streamable HTTP). REST and MCP call the same internal functions. |
| `crates/studio-cli` | `studio generate` / `studio separate`: thin dev CLI used for steps P1–P2. |
| `crates/studio-gui` | Rune desktop app. Only talks to `studiod` (REST + WS), never touches the GPU. |
| `worker/` | Python: `stems.py` + its `pyproject.toml` (uv). |

## Two decoupled steps

```
 Step 1  generate (prompt) ──▶ Generation (audio.flac + plan/meta)
                                     │ any audio file
 Step 2  import to tracks  ◀─────────┴──────────── (your FLAC/WAV/MP3/OGG)
              │
              ▼
         Track project (audio.flac + stems/vocals, drums, bass, guitar, piano, other)
```

- **Everything is a Song** (`songs/<id>/`: `song.json`, `audio.flac` = the full mix, 48 kHz).
  A song is *generated* (prompt) or *imported* (a file). Its **tracks** (`stems/*.flac`) are an
  optional layer, empty until the song is **split**. (Changed after feedback round 2: two separate
  lists "generations" and "projects" confused the user — a split result appeared elsewhere.)
- **Generate** only makes audio. **Split** works on any song. "Generate and split" is just the two
  chained: `generate { then_split: true }` queues a split when the song is ready. Import splits by
  default (`split: false` only converts).

| Job | Input | Effect |
|---|---|---|
| `generate` | caption, lyrics?, duration?, bpm?, key?, seed?, model?, then_split? | new song |
| `import` | `path`, split? (default true) | new song (with tracks) |
| `split` | `song_id` | fills the song's `tracks` (409 if already split or splitting) |

The two GPU users (Flash and the separator) never run at once: one FIFO job queue.
Before an import, studiod unloads Flash if VRAM is short. Every state change goes out on
`WS /events`, which is how a job queued over MCP shows up live in the GUI.

## MCP tools (prototype)

| Tool | Does |
|---|---|
| `generate_music` | queue a new song → `job_id` (+ `then_split`) |
| `import_audio` | queue a song from a local file `path` (split by default) → `job_id` |
| `split_tracks` | queue the split of a `song_id` → `job_id` |
| `get_job` | status, progress, and the song with its file paths |
| `list_songs` | library |
| `export` | write a song's mix and/or chosen tracks as FLAC (default), MP3 or WAV into a folder, e.g. a game's `assets/music/` |
| `retake_song` | keep a song up to a point, generate the rest again → `job_id` |
| `extract_midi` | a stem's notes as a MIDI track → `job_id` |
| `create_midi_track`, `get_midi_track`, `edit_midi_track`, `delete_midi_track` | compose; notes are `[start_beat, duration, pitch, velocity]` |
| `list_sounds`, `set_sound` | presets and parameters of the synth and drum machine; design a track's sound |
| `automate` | a setting that changes over the song |
| `set_sections`, `arrange_song` | name the parts, put them in a new order |
| `game_layers` | layers that loop together, from calm to boss |
| `add_sample` | a drum sound from a file or a song |
| `set_effects` | EQ, compressor, warmth, width, echo, reverb on any track |
| `set_mix` | one track's volume, pan, mute, solo; live in the GUI |
| `rename_song`, `cancel_job` | as named (deleting is left to the user, in the GUI) |
| `unload_models` | free the GPU now |

Long jobs return at once with an id; the caller polls `get_job`. Register it from any project with:
`claude mcp add --transport http studio http://127.0.0.1:7777/mcp`

## Decisions

- **GUI: [Rune](https://github.com/anomalyco/rune)** (MIT, by Anomaly, the opencode team). Native GPU
  rendering on Windows and Linux. It has `canvas`/`Path` for waveforms, `Live<f32>` for a
  60 fps playhead driven from the audio thread, drag for seek and volume, virtual lists, and
  **headless rendering to PNG**, so Claude can check the UI without a screen.
  Pre-release: **pin a `dev` rev** and bump on purpose.
- **Audio playback: our own mixer on `cpal`**, not Rune's `Player`. We need sample-accurate
  sync of 6 stems with per-track gain/mute/solo. Files are read by `studio_synth::file`.
- **Models are backends.** The default backend (ACE Music V1 Flash) runs in upstream's Apache-2.0
  Python package (`acemusic`): weights alone can't run without it. Studio uses an existing
  install, read-only (`~/.local/share/acemusic/runtime/<hash>/venv` and `models/`, or the
  `STUDIO_FLASH_*` overrides). Another model = another `MusicBackend` implementation.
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

## Concurrency rules in studiod

- **GPU lock** (`AppState::gpu`): the queue holds it for a whole job; an unload only `try_lock`s it
  (409 if busy). So an unload can't hit a running job.
- **Files lock** (`AppState::files`): held to write while audio files are replaced or deleted (notes played again,
  compression, deleting a song), to read while they are exported, cut or listened to. Order: `gpu`, `files`, `songs`.
- **Cancel = one `CancellationToken` per job**, created before the job shows as running. It stops any
  job at any point: setup, download, model load, generation, import, split.
- **Dropped work kills its process tree** (`process::TreeGuard`), so a cancelled future or a stopping
  server leaves no worker behind.
- **Engine crash:** the engine's stdout closing marks it dead (`FlashEngine::is_alive`), its orphans
  are killed, and the next generation starts a new one. `MusicBackend::state` never caches "loaded".
- **Jobs are updated synchronously** (sync lock, event sent under it): events come in order and
  nothing changes a finished job.

## The mix

Each track's `TrackMix` is stored in `song.json`. `studio_core::mix_gains` turns it into left/right gains for
both the player and `encode_mix`, so an export sounds like playback: anything that changes the sound must
go through shared code. The GUI applies a change at once and saves at most every 0.4 s; an untouched mix
exports the original file, not the sum of the stems.

## Time, notes and takes

- **Beat grid** (`beats.rs`): one spectrum of the whole song's onsets → a constant tempo and a phase.
  `None` if nothing stands out. Everything musical (loops, notes, DAW export) uses `Song::grid()`.
- **MIDI tracks** hold notes in beats. The server renders them (`synth.rs`) to `midi/<new id>.flac`: a new
  file name per change tells the GUI what to reload. `Song::layers()` is the one list of what plays.
- **Sounds are data** (`studio-core` `sound.rs`): plain numbers with a table of limits and meanings (`PARAMS`) that
  the sliders, `list_sounds` and the server's checks all use. A new parameter = one field, one line in the
  table, and its use in `studio-synth`. Rendering is deterministic: no files, no OS audio features.
- **The editor owns its copy** while something is unsaved or being saved (one save at a time); otherwise it
  shows what the server says, so an agent's changes appear.
- **A strip per track** (`strip.rs`): effects, fader and curves, frame by frame. The audio callback owns one per track and
  one for the whole mix (`MASTER`), always at 48 kHz: only the finished sound is resampled for the device; `encode::mixdown` runs the same for exports and for `listen`. New settings are built
  outside the callback and left in a mailbox per strip (`Mail`); if that is locked just then, the old ones go on for a
  buffer. What they replace is left there to be freed outside.
- **Effects are part of `TrackMix`**, so saving, undo and agents get them for free. Curves (`Automation`) are kept per song,
  by track name.
- **Sections are in bars**, from beat 0 of the grid. Arranging makes a new song: frames, notes and curves are cut at the
  same bar lines, so everything stays together.
- **Loops** blend their last 10 ms into what precedes their start, in the player and in `encode.rs` alike.
- **Retake:** `retake.npz` (the engine's checkpoint) and `retake.json` (its options) sit next to
  `audio.flac`; the raw audio the engine wants is rebuilt from it.
- **`studio mcp`** relays stdio to `/mcp` and starts studiod if needed.

## Export

`studio_engine::encode`: reads our 48 kHz s16 files and writes WAV, FLAC (a copy, or `flacenc`, pure
Rust, bit-exact) or MP3 (320 kbps CBR, LAME via `mp3lame-encoder`, built from bundled C source, ID3
title). No ffmpeg, same code on Windows. A new format = an `ExportFormat` variant + one encoder fn.
Files are encoded in parallel (one thread each): a 4-min song, mix + 6 tracks ≈ 3 s FLAC, 5 s MP3.
Licence note: LAME is LGPL and statically linked; fine for personal use, revisit before distributing
binaries (dynamic link or make MP3 an optional feature).

## Launch modes and GPU lifetime

`studiod` runs alone (MCP-only use) or under the GUI: `scripts/run.sh [app|server|gui]`
(`run.ps1` on Windows). The music model loads on the first generation and is unloaded after
`--idle-unload` minutes (default 10) without a job: nobody presses Unload when only agents use it.
If the desktop already holds > 600 MiB of a ≤ 12.5 GB card, the engine is started with a 512 MiB
LM cache instead of its 1 GiB default (it budgets as if alone and ran out of memory at warm-up).

## Platforms

| | Linux | Windows | macOS (Apple silicon) |
|---|---|---|---|
| Rust server / CLI / MCP | tested | builds untested | should build (Unix code paths) |
| GUI (Rune, cpal) | tested | untested | Rune supports macOS; untested |
| Music engine (`acemusic`) | vLLM + PyTorch CUDA | vLLM / PyTorch CUDA (per upstream INSTALL.md) | **MLX** (engine default on Apple silicon), same weights |
| Stem worker | torch cu128 | torch cu128 | torch from PyPI (MPS), locked |
| Import conversion | ffmpeg | ffmpeg (must be installed) | ffmpeg (brew) |
| GPU memory checks | nvidia-smi | nvidia-smi | none → always unload before a split |

Each music model is a `MusicBackend` that reports whether it can run here (`available`): a model
with no runtime for this machine just shows as unavailable, the way ACE-Step 1.5 shows "not
installed" today.

## Data folder

`~/.local/share/spacebench/aistudio/` (Windows: `%LOCALAPPDATA%\spacebench\aistudio\`), via the `directories` crate:
`songs/<id>/` (paths in `song.json` are relative to it, so the library can be moved), `legacy/` (old layout, migrated once), `engine/` (the engine's own `--out`), `logs/`.

## VRAM budget (RTX 3060 12 GB)

Flash measured at ~5.2 GB resident (int8 LM + vLLM KV cache, DiT swapped to host when idle).
Stem separation runs after generation in its own process (~2–3 GB, to be measured in the
spike). If both don't fit, studiod unloads Flash before separating.
