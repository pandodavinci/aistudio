# SpaceBench AI Studio prototype: features, verification, known gaps

This is the reference for reviewing the prototype (as of commit `a1123f3`, pushed to `spacebench/aistudio`). Each
feature lists **where it lives**, **how it was verified**, and **what is not verified**. Design
background: [ARCHITECTURE.md](ARCHITECTURE.md). Session history: [PROGRESS.md](PROGRESS.md).
HTTP contract: [api.md](api.md).

## What it is

A local music studio on top of the open **ACE Music V1 Flash** model:
- **`studiod`**, a Rust server that owns the GPU. It serves REST + WebSocket for the GUI and an
  MCP endpoint for agents.
- **`studio-gui`**, a Rune desktop app.
- **`studio`**, a dev CLI.
- **`worker/stems.py`**, a Python stem-separation worker run with uv.

Models are pluggable backends (`MusicBackend`). The default one is **ACE Music V1 Flash**: the
open-source `acemusic` engine with the Hugging Face weights, installed by upstream's installer or
from source. Studio drives it over its JSON-Lines stdio protocol and never modifies it.

Size: about 4,000 lines (Rust + Python + scripts), 17 commits.

## Code map

| Crate / folder | Role |
|---|---|
| `crates/studio-core` | Shared serde types (`Song`, `Track`, `Job`, `JobSpec`, `Event`, `ExportRequest`, …), `paths`, `slug` |
| `crates/studio-engine` | `MusicBackend` trait + ACE engine bridge (`backend.rs`, `flash.rs`), process isolation/kill (`process.rs`), stems worker wrapper (`stems.rs`), encoders (`encode.rs`), VRAM query (`gpu.rs`), f32→WAV (`audio.rs`) |
| `crates/studio-server` | `studiod`: job queue + library (`state.rs`), REST/WS (`api.rs`), MCP (`mcp.rs`), startup/shutdown/args (`main.rs`) |
| `crates/studio-gui` | Rune GUI: state + logic (`main.rs`), layout (`view.rs`), HTTP/WS client (`api.rs`), cpal mixer (`audio.rs`), waveform peaks (`waveform.rs`), session log (`log.rs`) |
| `crates/studio-cli` | `studio models / generate / import` without the server |
| `worker/` | `stems.py` (audio-separator, htdemucs_6s), its uv project and lock |
| `scripts/` | `run.sh` / `run.ps1` launchers, `mcp_call.py` (call one MCP tool) |

## Features

Legend: ✅ verified on this machine (Linux, RTX 3060 12 GB) · 🟡 partly verified · ⬜ not verified.

### 1. Music generation
| Feature | Where | Status |
|---|---|---|
| Generate a song from a caption + optional lyrics, duration, bpm, key, seed, model | `state.rs` `run_generate`; `backend.rs` `AceEngineBackend::generate`; `flash.rs` | ✅ CLI, REST, MCP and GUI (by user and by autotest) |
| Model loads into the GPU on first use only (~75–150 s), then stays loaded | `backend.rs` `engine()` | ✅ logs show "model loaded … ready in 74–88 s" |
| Progress stages: loading model → plan → music (token-based %) → writing audio | `backend.rs` `generate`, `state.rs` `progress` | ✅ seen in gui.log/studiod.log |
| Engine output (raw f32) → 48 kHz stereo 16-bit WAV | `audio.rs` `f32_to_wav` | ✅ |
| Cancel any job, at any point (setup, download, load, generation, import, split) | `state.rs` `cancel` → the job's `CancellationToken` | ✅ load and generation live on the GPU; `cargo test` |
| Engine crash: the job fails, the next one starts a new engine | `flash.rs` `is_alive`; `backend.rs` `engine()` | ✅ engine killed mid-job, live; `cargo test` |
| Swappable music models: `MusicBackend` trait + catalog (ACE Flash default; ACE-Step 1.5 turbo listed, "not installed") | `backend.rs` `catalog`, `AceVariant`; `GET /api/music-models`; GUI model picker | 🟡 listing ✅; only Flash actually runs here |
| Smaller LM cache (512 MiB) when other apps already use > 600 MiB VRAM (fixes warm-up OOM); `STUDIO_FLASH_KV_MIB` override | `backend.rs` `engine()` | ✅ OOM reproduced at 900 MiB desktop use, then success with the fix |

### 2. Song library (one Song model)
| Feature | Where | Status |
|---|---|---|
| Everything is a `Song` (generated or imported) in `songs/<id>/` with `song.json`, `audio.wav`, optional `stems/` | `studio-core` `Song`; `state.rs` `put_song`, `load_songs` | ✅ |
| One-time migration of the first layout (generations/ + projects/) into songs/; duplicates and empty folders moved to `legacy/`, nothing deleted | `state.rs` `migrate` | ✅ on a copy, then on the user's real library (4 songs, 3 split) |
| Import an audio file (FLAC/WAV/MP3/OGG/M4A via ffmpeg), split by default, or convert only | `state.rs` `run_import`; `stems.rs` `convert`; `worker/stems.py --convert-only` | ✅ both modes |

### 3. Splitting into tracks
| Feature | Where | Status |
|---|---|---|
| Split any song into 6 stems (vocals, drums, bass, guitar, piano, other), 48 kHz, with peak levels | `state.rs` `run_split`; `stems.rs`; `worker/stems.py` | ✅ ~20–30 s for a 4-min song, ~1 GB VRAM |
| Refuse a double split: 409 if already split or a split is queued/running | `state.rs` `submit` (`Conflict`), `api.rs` `bad` | ✅ |
| Generate then split in one request (`then_split`) | `state.rs` `run_generate` | ✅ |
| Unload the music model before a split when free VRAM < 2.5 GB | `state.rs` `free_vram_for_split` | ✅ (logged "not enough free VRAM…") |
| Progress folded over the model's two passes; stage "loading the splitter" (not shown as music-model loading) | `stems.rs` `run_worker` | ✅ |

### 4. Job queue and events
| Feature | Where | Status |
|---|---|---|
| One FIFO queue, one GPU job at a time (generate / import / split) | `state.rs` `run_queue` | ✅ |
| Live events over WebSocket: `job`, `song` (added or changed, full song), `models` | `api.rs` `events`; `Event` | ✅ GUI updates live, including for jobs started over MCP |
| Jobs carry `song_id` (from the start for splits) | `state.rs` `submit` | ✅ |
| REST API: songs, split, export, generate, import, jobs (+ cancel), music models, model state, unload; JSON errors (400/404/409) — contract in [api.md](api.md) | `api.rs` | ✅ via curl, GUI and scripts |
| Dev CLI without the server: `studio models` (with the reason when missing), `studio generate … --out x.wav` (unloads after, Ctrl-C safe), `studio import file --out dir` | `crates/studio-cli` | ✅ |

### 5. Export
| Feature | Where | Status |
|---|---|---|
| Export a song's full mix and/or chosen tracks as **FLAC** (flacenc, pure Rust), **MP3** 320 kbps CBR (LAME via `mp3lame-encoder`, ID3 title) or **WAV**; one thread per file; no ffmpeg | `encode.rs`; `state.rs` `export`; `POST /api/songs/{id}/export` | ✅ FLAC decoded PCM md5 = source; MP3 decodes, 320 kbps; 4-min song, 7 files: FLAC 3.3 s, MP3 4.9 s |
| New format = one `ExportFormat` variant + one encoder fn | `studio-core` `ExportFormat` | design only |
| GUI export panel: format chips, Full mix + per-track chips, folder (default `~/Music/Studio`, native folder picker), result + Open folder | `view.rs` `export_panel`; `main.rs` `export_now` | ✅ autotest + snapshot; ✅ used by the user (7 MP3s) |

### 6. MCP (for other agents)
Streamable HTTP at `http://127.0.0.1:7777/mcp` (rmcp). Tools: `generate_music`, `import_audio`,
`split_tracks`, `get_job`, `list_songs`, `list_models`, `export` (format flac/mp3/wav, tracks,
mix, name), `unload_models`. Instructions text explains the async job + polling pattern.
Where: `mcp.rs`.
- ✅ Raw JSON-RPC through `scripts/mcp_call.py`: generate (with no GUI running), get_job, list_songs, split_tracks (409 path), export (subset, MP3), bad format error.
- ⬜ Not run from a real second Claude Code session: the `claude` CLI login had expired on this machine.

### 7. Server lifecycle and launch modes
| Feature | Where | Status |
|---|---|---|
| `scripts/run.sh [app\|server\|gui]`; app mode attaches to a running server and leaves it running, otherwise stops the server it started when the GUI closes | `scripts/run.sh` | ✅ server mode and app-attach |
| Same for Windows | `scripts/run.ps1` | ⬜ never run |
| `studiod --port N --idle-unload MIN` (env `STUDIO_PORT`, `STUDIO_IDLE_UNLOAD`); prints the `claude mcp add` line | `main.rs` `Args` | ✅ |
| Idle unload: free the GPU after N minutes with no job (default 10) | `state.rs` `idle_unloader` | ✅ 1 min test: VRAM 11588 → 836 MiB |
| Graceful stop on Ctrl-C, SIGTERM (Unix), console close (Windows): unload, then exit | `main.rs` `shutdown_signal` | ✅ Ctrl-C/SIGINT (stop in ~4.5 s); ⬜ Windows |
| Engine process isolation and kill: own process group; SIGTERM then SIGKILL of the group (vLLM child ignores SIGTERM); `taskkill /T /F` on Windows | `process.rs` | ✅ Linux: no leftover processes, VRAM back to baseline after every test; ⬜ Windows |
| Clear "port in use" error | `main.rs` | ✅ |

### 8. GUI
| Feature | Where | Status |
|---|---|---|
| Prompt panel: caption, lyrics (grows to 8 lines, then scrolls), duration/bpm/key, model picker, "split into tracks after", Generate (disabled, "Generating…", while your own last request runs) | `view.rs` `generate_panel` | ✅ snapshot + use |
| Status line: stage, %, elapsed, "first time ~2 min" hint, errors from the server | `view.rs` `status_line` | ✅ |
| Songs sidebar: newest first, ▤ when split, "splitting… N%" | `view.rs` `sidebar` | ✅ |
| Song view: full-mix waveform with playhead (click/drag to seek), track lanes aligned with it (same left column), M / S / volume, hide silent tracks | `view.rs` `song_view`, `lane_view` | ✅ snapshot; ✅ user used solo and seek |
| Split button in place, becomes "Splitting… N%"; lanes appear by themselves when done | `view.rs`; `main.rs` `on_song_event` | ✅ autotest `split` |
| Playback: stems mix when split, "Original" A/B toggle, player bar above the tracks (play/pause, to start, time, seek bar), Space toggles (not in a text field, no key repeat) | `audio.rs`; `main.rs` | ✅ autotest `play` (3.02 s after 3 s); Space in `cargo test` |
| Cancel button next to every running or queued job: status line (generate), song view (split), import box (import, with its progress) | `view.rs` `cancel_btn`; `main.rs` `cancel_job` | ✅ clicked headlessly against a live server; `cargo test` |
| Saved mix: volume, pan, mute, solo per track; "Reset mix"; export writes "Your mix" | `main.rs` `change_mix`; `encode.rs` `encode_mix` | ✅ live: MCP pan + GUI mute, exported file compared with a separate mixdown |
| Beat grid, bar shift, A/B loop with snap, loop export | `beats.rs`; `audio.rs`; `view.rs` `ruler` | ✅ 5 real songs; loop dragged in the real app; `cargo test`. ⬜ by ear |
| Retake from playhead | `backend.rs` `retake`; `state.rs` `run_retake` | ✅ live, twice in a row; the button itself not clicked live |
| MIDI tracks: compose (MCP), from a stem, instruments, note lanes | `synth.rs`, `transcribe.rs`, `worker/midi.py` | ✅ live + accuracy measured. ⬜ by ear |
| DAW export | `midi_file.rs`; `state.rs` `export` | ✅ `.mid` read by another parser, drums 7 ms off the grid. ⬜ in a real DAW |
| Rename, delete (asks first) | `view.rs` `song_view`; `state.rs` `edit_song`, `delete_song` | ✅ REST live; clicks in `cargo test` |
| New songs select themselves (unless something is playing) | `main.rs` `on_song_event` | ✅ |
| Import box (path, Browse…, split checkbox) and drag-and-drop a file | `view.rs` `sidebar`; `main.rs` | 🟡 import via API ✅; drop not tested |
| Model state + Unload in the player bar | `view.rs` `player_bar` | ✅ |

### 9. Observability and test hooks
- Logs in `~/.local/share/spacebench/aistudio/logs/`. Each launch starts with a `===== … session start =====` line.
  - `gui.log` records every click, request/response and event.
  - `studiod.log` records every HTTP request, job transition, model load/unload, export and idle unload.
  - `flash-engine.log` is the engine's own log.
  - `songs/<id>/separate.log` is the stem worker's log.
  - Rotation happens at 5 MB (GUI) and 10 MB (server).
- GUI test hooks: `STUDIO_GUI_AUTOTEST=generate|split|play|export` (presses the same functions as the buttons). `STUDIO_GUI_MOCK=<dir>` gives an offline layout. `STUDIO_GUI_LOG=1` echoes the log to stderr.
- Headless snapshots need the **debug** build: `target/debug/studio-gui --snap out.png --size 1400x900 --settle`, or `--script s.json` to click by key first.
- `STUDIO_DATA_DIR` and `STUDIO_PORT` give an isolated test instance. Every risky test above ran on a copy of the library on port 7799.

### 10. Finding the default model's engine and weights
- Discovery: `~/.local/share/acemusic/{runtime,models}` (upstream installer = `acemusic setup` + `acemusic download`), `%LOCALAPPDATA%\acemusic` on Windows; overrides `STUDIO_FLASH_PYTHON` / `ACEMUSIC_PYTHON`, `STUDIO_FLASH_MODELS`, `STUDIO_FLASH_BITS`. LM precision follows the downloaded folders (`flash.rs` `lm_bits`).
- Missing engine → `studio models`, `studiod` and `list_models` say what is missing and how to install it. ✅ (empty HOME)
- ✅ Clean-machine check: empty HOME, only `ACEMUSIC_PYTHON` + `STUDIO_FLASH_MODELS` set → 10 s song generated, model unloaded, GPU back to baseline.
- ⬜ Upstream's installer itself was not run here (it would download ~18 GB); its layout (`runtime/`, `models/` under `~/.local/share/acemusic`) is what this machine already has.

### 11. Platforms
- **Linux:** everything above.
- **Windows:** the code has `cfg(windows)` twins (process groups, taskkill, console close, `Scripts\python.exe`, `%LOCALAPPDATA%`), but nothing has been built or run there. Import conversion needs ffmpeg on PATH.
- **macOS (Apple silicon):** the engine's default backend there is MLX, using the same weights.
  - The worker deps now resolve for macOS (`uv lock`: torch 2.16 from PyPI; Linux env unchanged).
  - Runtime discovery also tries `~/.local/share/acemusic` on macOS.
  - With no nvidia-smi, VRAM checks are skipped, so the music model is always unloaded before a split.
  - Nothing has been run on a Mac.

## Automated tests
`cargo test` needs no GPU or weights: job queue, cancel, unload, HTTP codes, export round trip, library
move and migration (`studio-server/src/tests.rs`); engine crash, cancel and process cleanup against a
fake engine (`studio-engine/tests/`, Unix only); seek, Space and button state (`studio-gui`).

Everything else was verified by:
- running the real binaries against a copy of the library;
- the GUI autotest hooks;
- reading the logs;
- decoding the exported files with ffmpeg;
- headless snapshots.

All of this is recorded in PROGRESS.md.

## Known limitations and review hints
- **No auth on the local server.** It binds 127.0.0.1 only, but any local process can generate,
  read songs, or make `export` / `import_audio` write or read any path the user can. This is
  intended for a local tool; review it if it is ever exposed.
- **Jobs are in memory.** They are lost on restart (songs persist). (Deleting a song is permanent: there is no trash.)
- **Export runs inside the HTTP request.** It isn't queued; the GUI uses a 600 s timeout.
- **The engine is used as a black box** through its stdio protocol (protocol v1). A runtime
  `acemusic` update could change it.
- **Licensing:**
  - The ACE Flash weights are under their community licence.
  - LAME is LGPL and statically linked. Revisit before distributing binaries.
  - audio-separator is MIT; the htdemucs weights are downloaded on first use.
- **Import needs ffmpeg** (the worker's converter), which is not bundled on Windows or macOS.
- **The GUI has no automated layout regression check.** Snapshots are taken by hand.
- **The migration code runs on every start** (it's a no-op once `generations/` and `projects/` are gone).

## How to build and run
```bash
sudo apt install libasound2-dev          # Linux GUI audio headers
uv sync --project worker                 # stem worker env
scripts/run.sh                           # app;  scripts/run.sh server  for MCP only
claude mcp add --transport http studio http://127.0.0.1:7777/mcp
```
