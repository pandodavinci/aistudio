# SpaceBench AI Studio: implemented features

**For reviewers, human or model: start here.** Everything that is built, **where it lives**, **how it was
verified**, and **what was not**. It is updated in the same commit as the feature it describes. What is
planned is only in [ROADMAP.md](ROADMAP.md). Design and rules the code relies on:
[ARCHITECTURE.md](ARCHITECTURE.md). HTTP contract: [api.md](api.md). History: [PROGRESS.md](PROGRESS.md). Versions: [CHANGELOG.md](../CHANGELOG.md).

## How to review

1. `cargo test` (110 tests, under a minute, no GPU, weights or sound card).
2. Read "Core principle" and "Concurrency rules" in ARCHITECTURE.md: most of the code follows from them.
3. Read "Known limitations" below, so that known things are not reported again.
4. Where a bug would hurt most:
   - `state.rs`: the job queue, the locks (`gpu`, `files`, `songs`), the library on disk, undo.
   - `backend.rs`, `flash.rs`, `process.rs`: the engine process, its crash and its cleanup.
   - `audio.rs`, `strip.rs`, `chain.rs`: the audio callback. It must never block, allocate or free.
   - `editor.rs`, `main.rs`: what is unsaved, against what the server or an agent changes meanwhile.
5. Written fast and least proven: section finding (`structure.rs`), arranging (`state.rs` `arrange`), game layers
   (`export_game`), curves (`curves.rs`), everything on Windows and macOS. **No sound has been judged by ear** by
   anyone but the user, and presets were tuned by measurement.

## What it is

A local music studio on top of the open **ACE Music V1 Flash** model:
- **`studiod`**, a Rust server that owns the GPU. It serves REST + WebSocket for the GUI and an
  MCP endpoint for agents.
- **`studio-gui`**, a Rune desktop app.
- **`studio`**, a CLI: use the engine without the server, or serve MCP over stdio.
- **`worker/`**, Python run with uv: `stems.py` (splitting), `midi.py` (stem → notes), `music/` (the engine's
  environment and weight download).

Models are pluggable backends (`MusicBackend`). The default one is **ACE Music V1 Flash**: the
open-source `acemusic` engine with the Hugging Face weights, both installed by Studio on first use.
Studio drives it over its JSON-Lines stdio protocol and never modifies it.

Size: about 14,700 lines (Rust + Python, tests included).

## Code map

| Crate / folder | Role |
|---|---|
| `crates/studio-core` | Shared serde types (`Song`, `Track`, `MidiTrack`, `Beats`, `Job`, `JobSpec`, `Event`, `ExportRequest`, …), what the mixer plays (`Song::layers`, `mix_gains`), `paths`, `slug` |
| `crates/studio-engine` | `MusicBackend` trait + ACE engine bridge (`backend.rs`, `flash.rs`), process isolation/kill (`process.rs`), stems worker wrapper (`stems.rs`), transcription worker wrapper (`transcribe.rs`), beat grid (`beats.rs`), rendering of MIDI tracks (`synth.rs`), chords and sound measurements (`listen.rs`), drum listener (`drum_hits.rs`), `.mid` writer (`midi_file.rs`), encoders, mixdown and loops (`encode.rs`), VRAM query (`gpu.rs`), raw f32 ↔ song files (`audio.rs`) |
| `crates/studio-server` | `studiod`: descriptions of songs and sounds (`ears.rs`), job queue + library (`state.rs`), REST/WS (`api.rs`), MCP (`mcp.rs`), startup/shutdown/args (`main.rs`) |
| `crates/studio-synth` | The built-in synth (`voice.rs`), drum machine (`drums.rs`), their effects (`fx.rs`) and the effects of any track (`chain.rs`), song files on disk (`file.rs`): notes + a sound → audio. Pure Rust. Used by the server to render tracks and by the GUI to preview notes |
| `crates/studio-gui` | Rune GUI: state + logic (`main.rs`), layout (`view.rs`), HTTP/WS client (`api.rs`), cpal mixer (`audio.rs`), waveform peaks (`waveform.rs`), note editor, drum machine and sound panel (`editor.rs`), effects panel (`effects.rs`), session log (`log.rs`) |
| `crates/studio-cli` | `studio models / generate / import / beats` without the server; `studio mcp` (`mcp.rs`) relays stdio to the server |
| `worker/` | `stems.py` (audio-separator, htdemucs_6s) and `midi.py` (basic-pitch ONNX) with their uv project; `music/` for the engine: uv project and `download.py` |
| `scripts/` | `run.sh` / `run.ps1` launchers, `mcp_call.py` (call one MCP tool) |

## Features

Legend: ✅ verified on this machine (Linux, RTX 3060 12 GB) · 🟡 partly verified · ⬜ not verified.

### 1. Music generation
| Feature | Where | Status |
|---|---|---|
| Generate a song from a caption + optional lyrics, duration, bpm, key, seed, model | `state.rs` `run_generate`; `backend.rs` `AceEngineBackend::generate`; `flash.rs` | ✅ CLI, REST, MCP and GUI (by user and by autotest) |
| Model loads into the GPU on first use only (~75–150 s), then stays loaded | `backend.rs` `engine()` | ✅ logs show "model loaded … ready in 74–88 s" |
| Progress stages: loading model → plan → music (token-based %) → writing audio | `backend.rs` `generate`, `state.rs` `progress` | ✅ seen in gui.log/studiod.log |
| Engine output (raw f32) → 48 kHz stereo 16-bit FLAC | `audio.rs` `from_f32` | ✅ |
| Cancel any job, at any point (setup, download, load, generation, retake, import, split, transcription). An engine that does not stop within 15 s is shut down | `state.rs` `cancel` → the job's `CancellationToken` | ✅ load and generation live on the GPU; `cargo test` |
| Engine crash: the job fails, the next one starts a new engine | `flash.rs` `is_alive`; `backend.rs` `engine()` | ✅ engine killed mid-job, live; `cargo test` |
| Swappable music models: `MusicBackend` trait + catalog (ACE Flash default; ACE-Step 1.5 turbo listed, "not installed") | `backend.rs` `catalog`, `AceVariant`; `GET /api/music-models`; GUI model picker | 🟡 listing ✅; only Flash actually runs here |
| Smaller LM cache (512 MiB) when other apps already use > 600 MiB VRAM (fixes warm-up OOM); `STUDIO_FLASH_KV_MIB` override | `backend.rs` `engine()` | ✅ OOM reproduced at 900 MiB desktop use, then success with the fix |

### 2. Song library (one Song model)
| Feature | Where | Status |
|---|---|---|
| Everything is a `Song` (generated or imported) in `songs/<id>/` with `song.json`, `audio.flac`, optional `stems/`, `midi/`, `retake.*` | `studio-core` `Song`; `state.rs` `put_song`, `load_songs` | ✅ |
| Movable library (paths relative to the song), atomic `song.json` writes | `state.rs` `write_song`, `read_song` | ✅ `cargo test` |
| Rename; delete for good (GUI asks first; refused while a split, retake or transcription of it is queued or running) | `state.rs` `edit_song`, `delete_song`; `view.rs` `song_view` | ✅ REST live; clicks in `cargo test` |
| One-time migration of the first layout (generations/ + projects/) into songs/; duplicates and empty folders moved to `legacy/`, nothing deleted | `state.rs` `migrate` | ✅ on a copy, then on the user's real library (4 songs, 3 split) |
| Song audio is stored as FLAC, without loss; WAV songs from before are converted at start, each checked sample by sample before its WAV goes | `studio-synth` `file.rs`; `state.rs` `compress_library` | ✅ `cargo test`; copies of two real songs, 769 → 211 MB, all 16 files identical |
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
| One FIFO queue, one job at a time (generate / retake / import / split / transcribe); a GPU lock keeps an unload away from a running job | `state.rs` `run_queue` | ✅ |
| Live events over WebSocket: `job`, `song` (added or changed, full song), `song_deleted`, `models` | `api.rs` `events`; `Event` | ✅ GUI updates live, including for jobs started over MCP |
| Jobs carry `song_id` (from the start for splits and transcriptions), and `split_job_id` after `then_split` | `state.rs` `submit` | ✅ |
| REST API: songs (+ edit, delete, split, retake, transcribe, MIDI tracks, export), generate, import, jobs (+ cancel), music models, model state, unload; JSON errors (400/404/409) — contract in [api.md](api.md) | `api.rs` | ✅ via curl, GUI and scripts |
| Dev CLI without the server: `studio models` (with the reason when missing), `studio generate … --out x.wav` (unloads after, Ctrl-C safe), `studio import file --out dir` | `crates/studio-cli` | ✅ |

### 5. Export
| Feature | Where | Status |
|---|---|---|
| Export a song's full mix and/or chosen tracks as **FLAC** (flacenc, pure Rust), **MP3** 320 kbps CBR (LAME via `mp3lame-encoder`, ID3 title), **OGG** Vorbis (`vorbis_rs`) or **WAV**; one thread per file; no ffmpeg | `encode.rs`; `state.rs` `export`; `POST /api/songs/{id}/export` | ✅ FLAC decoded PCM md5 = source; MP3 decodes, 320 kbps; 4-min song, 7 files: FLAC 3.3 s, MP3 4.9 s |
| New format = one `ExportFormat` variant + one encoder fn | `studio-core` `ExportFormat` | design only |
| GUI export panel: format chips, Full mix + per-track chips, folder (default `~/Music/Studio`, native folder picker), result + Open folder | `view.rs` `export_panel`; `main.rs` `export_now` | ✅ autotest + snapshot; ✅ used by the user (7 MP3s) |

### 6. MCP (for other agents)
Streamable HTTP at `http://127.0.0.1:7777/mcp` (rmcp), or stdio through `studio mcp`, which starts the
server if needed. Where: `mcp.rs` in `studio-server` and in `studio-cli`. 37 tools. The instructions the
server sends with them explain how to work with someone who knows no music theory, and turn words ("warmer",
"punchier") into settings. A song or track left out means the one open in the app.
- What the user sees: `get_view`, `show`, `play`, `pause`, `set_loop`. `show` and `play` open the app if it is closed.
- Ears: `describe_song` (chords and energy per bar), `listen` (how a track sounds, in numbers and words).
- Songs: `generate_music`, `import_audio`, `split_tracks`, `retake_song`, `list_songs`, `rename_song`, `delete_song`, `set_beat_grid`, `set_sections`, `arrange_song`, `export`, `game_layers`
- Mix, notes, sounds: `set_mix`, `set_effects`, `automate`, `add_sample`, `extract_midi`, `create_midi_track`, `get_midi_track`, `edit_midi_track`, `write_beat` (drums as text: `x...x...`), `delete_midi_track`, `list_sounds`, `set_sound`
- Taking back: `undo`, `redo`, for everything an agent changes but `delete_song`, which wants the exact title.
- Jobs and GPU: `get_job` (can wait), `cancel_job`, `list_models`, `unload_models`

| Feature | Where | Status |
|---|---|---|
| Agents know what "this" is: open song and track, selected note, loop, position | `state.rs` `view`; `main.rs` `report_view` | ✅ live |
| Agents steer the app | `state.rs` `steer`; `main.rs` `follow` | ✅ live, from a closed app on |
| "Your agent changed: …" with Undo / Redo in the app; undo leaves everything done since alone | `state.rs` `agent_changed`, `undo`; `view.rs` `agent_bar` | ✅ live over MCP; button in a snapshot |
| Chords per bar | `listen.rs` `chords` | ✅ all right on 8 known chords with 8 sounds; on real songs not checked by a musician |
| Sound measurements | `listen.rs` `sound` | ✅ `cargo test`; moves the right way when a sound is changed, live |

What only one interface has, on purpose: agents have no file picker or "open folder", and the app has no
drum patterns as text, `describe_song` or `listen` (the user has ears).
- ✅ `studio mcp`: starts the server, relays calls and errors, reconnects after the server was killed.
- ✅ The user's own scenario, through tools only, on the real model: generate with lyrics, play, bass to MIDI, change
  "this" sound, a new beat, undo and redo, export.
- ⬜ Not run from a real Claude Code session (its CLI login had expired on this machine).

### 7. Server lifecycle and launch modes
| Feature | Where | Status |
|---|---|---|
| `scripts/run.sh [app\|server\|gui]`; app mode attaches to a running server and leaves it running, otherwise stops the server it started when the GUI closes | `scripts/run.sh` | ✅ server mode and app-attach |
| Same for Windows | `scripts/run.ps1` | ⬜ never run |
| The app started alone starts the server next to it, which stops when the app closes (`--with-app`) | `api.rs` `start_server`; `state.rs` `last_app_closed` | ✅ live on Linux |
| A folder to give away, with nothing else to install: `uv` lies in it, ffmpeg comes with the worker's packages, the engine is fetched without git | `scripts/package.sh`; `stems.rs` `uv`; `worker/stems.py` `ensure_ffmpeg` | ✅ on Linux, import and split from the package with no uv, ffmpeg or git around (Python packages already downloaded). ⬜ a complete first install on an empty computer; Windows; macOS |
| Tests and builds for Linux, Windows, macOS on GitHub; a version tag puts the three on the Releases page | `.github/workflows/build.yml` | [Runs](https://github.com/spacebench/aistudio/actions/workflows/build.yml) |
| `studiod --port N --idle-unload MIN` (env `STUDIO_PORT`, `STUDIO_IDLE_UNLOAD`); prints the `claude mcp add` line | `main.rs` `Args` | ✅ |
| Idle unload: free the GPU after N minutes with no job (default 10) | `state.rs` `idle_unloader` | ✅ 1 min test: VRAM 11588 → 836 MiB |
| Graceful stop on Ctrl-C, SIGTERM (Unix), console close (Windows): unload, then exit | `main.rs` `shutdown_signal` | ✅ Ctrl-C/SIGINT (stop in ~4.5 s); ⬜ Windows |
| Engine process isolation and kill: own process group; SIGTERM then SIGKILL of the group (vLLM child ignores SIGTERM); `taskkill /T /F` on Windows, and a job object that ends the workers if studiod itself crashes | `process.rs` | ✅ Linux: no leftover processes, VRAM back to baseline after every test; ⬜ Windows (the job object is only type-checked) |
| Stopping does not wait for connected clients (MCP streams, long requests): 3 s at most, then the GPU is freed | `main.rs` `serve` | ✅ `cargo test`; live with an open MCP stream and WebSocket |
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
| New songs select themselves (unless something is playing) | `main.rs` `on_song_event` | ✅ |
| Import box (path, Browse…, split checkbox) and drag-and-drop a file | `view.rs` `sidebar`; `main.rs` | 🟡 import via API ✅; drop not tested |
| Model state + Unload in the player bar | `view.rs` `player_bar` | ✅ |

### 9. Mix, beats, takes and notes
| Feature | Where | Status |
|---|---|---|
| Saved mix: volume, pan, mute, solo per track; "Reset mix"; export writes "Your mix" (or the original) | `main.rs` `change_mix`; `encode.rs` `encode_mix`; `studio-core` `mix_gains` | ✅ live: MCP pan + GUI mute, exported file compared with a separate mixdown |
| Effects on every track, recorded or synth: low cut, 3-band EQ, compressor, warmth (saturation), stereo width, echo in time with the song, reverb; 10 presets, 16 numbers; EQ curve; compare with and without | `studio-core` `Fx`; `studio-synth` `chain.rs`; `effects.rs` | ✅ `cargo test`: the EQ matches its curve within 0.3 dB, echo on the beat, playback = export to the sample. Presets measured on real vocals and drums. ⬜ by ear |
| The same on a song that is not split ("FX" on the full mix) | `effects.rs` `open_effects` | ✅ `cargo test` |
| Effects on the whole mix, with presets that finish a song ("finished", "loud"…) | `Song::master`; `effects.rs` | ✅ live; undo and export in `cargo test` |
| Any setting can change over the song: a curve under the track ("~"), or `automate` | `strip.rs`; `curves.rs`; `state.rs` `checked_curve` | ✅ filter opening on a real bass measured live; playback = export to the sample |
| Sections: found, named, split, joined; a click loops one | `structure.rs` `find`; `sections.rs` | 🟡 exact on a made-up song; a first guess on real ones (dense songs: verse or chorus is unclear) |
| A new arrangement of the sections, as a new song: tracks, notes, effects and curves move along | `state.rs` `arrange`; `arrange.rs` `cut` | ✅ `cargo test`; a 3:25 version of a real song in 0.8 s |
| Music for games: tracks in layers from calm to intense, heard in the app, exported as loops of exactly the same length (OGG, WAV, FLAC; MP3 is refused, it adds gaps) with a `.json` and a how-to; warns about silent layers | `state.rs` `export_game`; `sections.rs` `game` | ✅ live; lengths checked in the files. ⬜ in a game engine |
| Beat grid measured from the audio; bar lines on every lane; shift the bar by a beat | `beats.rs` `measure`; `view.rs` `ruler`, `grid_overlay`; `main.rs` `shift_bars` | ✅ 5 real songs, mix and drums agree within 0.06 BPM; `cargo test` on synthetic songs. Which beat starts the bar is a guess |
| A/B loop: drag on the ruler, snaps to beats | `main.rs` `drag_loop`; `audio.rs` `set_loop` | ✅ dragged in the real app; no step at the seam in `cargo test`. ⬜ confirmed by ear |
| Mix and notes are saved one request at a time; what fails stays unsaved and is sent again with the next change or when the server is back; an export waits for them | `main.rs` `save_mix`, `export_once_saved`; `editor.rs` `editor_saved` | ✅ `cargo test`. ⬜ in the real app |
| Playback at any device rate: mixed at 48 kHz, resampled (linear) at the end | `audio.rs` `Resampler` | ✅ `cargo test` at 44.1, 48 and 96 kHz. ⬜ on such a device |
| Seamless loop export | `encode.rs` `cut_loop` | ✅ `cargo test` |
| Retake from the playhead: a new song, the same up to there, newly composed to the end | `backend.rs` `retake`; `state.rs` `run_retake` | ✅ live, and a retake of a retake; 7–10 s with the model loaded |
| MIDI tracks: made in the app ("+ Synth track", "+ Drum machine"), by an agent, or from a stem; note lanes | `state.rs` `write_midi`; `synth.rs` `render`; `view.rs` `note_lane` | ✅ live; `cargo test` |
| Built-in synth: two oscillators, FM, sub, noise, filter with sweep, envelope, vibrato, drive, chorus, delay in time, reverb; 12 presets, 19 numbers and 2 waves, all editable. The same on every OS | `studio-synth`; `studio-core` `sound.rs` (`Patch`) | ✅ pitch, level and silence in `cargo test`; 4 min with 2,000 notes in ~1.3 s. ⬜ by ear |
| Built-in drum machine: 12 synthesised pieces, each with level, tune and decay; kit punch, snap, drive, tone, reverb; 6 kits | `studio-synth` `drums.rs`; `DrumKit` | ✅ `cargo test`. ⬜ by ear |
| Own samples in the drum machine: from a file, or cut out of a song | `studio-synth` `samples.rs`; `studio-engine` `samples.rs`; `editor.rs` `piece_source` | ✅ cut from a real song live; `cargo test` |
| Sampled General MIDI instruments instead, where the machine has a SoundFont | `synth.rs` `soundfont` | ✅ optional: the live check ran without one |
| Note editor: add, move, stretch, delete, strength, snap, "Tidy up" (quantise), repeat bars, undo/redo; follows playback; hears each note at once | `editor.rs` | ✅ logic in `cargo test`; snapshot |
| Drum step grid, 16 per bar: click or paint | `editor.rs` `drag_steps` | ✅ painted, repeated and saved in the real app |
| Sound panel: presets and a slider for every parameter | `editor.rs` `sound_panel` | ✅ snapshot; preset clicked live. ⬜ sliders dragged live |
| "→ MIDI" of a pitched stem | `transcribe.rs`; `worker/midi.py` | ✅ used and liked by the user. Known notes: 98–100 % found, about 1 in 10 extra |
| "→ MIDI" of the drums: kick, snare, closed and open hat | `drum_hits.rs` `find` | ✅ on known beats with 7 kits (one sampled): every kick and snare, none invented; 50–70 % of hats (those under a kick or snare are missed). Regular patterns on 4 real stems |
| Bar lines corrected by the snare (2 and 4) when a song is split or its drums are converted, unless set by hand | `drum_hits.rs` `bars` | ✅ fixed one real song that was a beat off |
| DAW export: stems start on a bar line, tempo and key in the names, `.mid` per MIDI track | `midi_file.rs` `write`; `state.rs` `export` | ✅ `.mid` read by another parser, drums 7 ms off the grid. ⬜ in a real DAW |

### 10. Observability and test hooks
- Logs in `~/.local/share/spacebench/aistudio/logs/`. Each launch starts with a `===== … session start =====` line.
  - `gui.log` records every click, request/response and event.
  - `studiod.log` records every HTTP request, job transition, model load/unload, export and idle unload.
  - `flash-engine.log` is the engine's own log.
  - `songs/<id>/separate.log` is the stem worker's log, `midi.log` the transcriber's.
  - `music-setup.log` and `music-download.log`: installing the engine and its weights.
  - Rotation happens at 5 MB (GUI) and 10 MB (server).
- GUI test hooks: `STUDIO_GUI_AUTOTEST=generate|split|play|export` (presses the same functions as the buttons). `STUDIO_GUI_MOCK=<dir>` gives an offline layout. `STUDIO_GUI_LOG=1` echoes the log to stderr.
- Headless snapshots need the **debug** build: `target/debug/studio-gui --snap out.png --size 1400x900 --settle`, or `--script s.json` to click by key first.
- `STUDIO_DATA_DIR` and `STUDIO_PORT` give an isolated test instance. Every risky test above ran on a copy of the library on port 7799.

### 11. The default model's engine and weights
| Feature | Where | Status |
|---|---|---|
| First use: `uv sync` of `worker/music/` (own Python environment), then the weights from Hugging Face into `<data>/models/ace-music-flash` | `flash.rs` `ensure_ready`; `worker/music/download.py` | ✅ from a blank machine state by the external reviewer (54 s + 91 s for 8.6 GB) |
| An interrupted setup or download is resumed, not taken for complete | `flash.rs` `runtime_marker`, `weights_ready` | 🟡 by design; not interrupted live |
| Overrides: `STUDIO_FLASH_PYTHON` / `ACEMUSIC_PYTHON`, `STUDIO_FLASH_MODELS`, `STUDIO_FLASH_BITS`; precision follows the folders on disk; another `STUDIO_FLASH_BITS` downloads that language model too | `flash.rs` `discover`, `lm_bits`, `weights_ready` | ✅ the new download: `cargo test` and `download.py` with a fake hub |

### 12. Platforms
- **Linux:** everything above.
- **Windows:** the code has `cfg(windows)` twins (process groups, taskkill, console close, `Scripts\python.exe`, `%LOCALAPPDATA%`), and the whole workspace, tests included, **compiles for Windows** (checked with a cross-compiler). Nothing has been run there. Import conversion needs ffmpeg on PATH.
- **macOS (Apple silicon):** the engine's default backend there is MLX, using the same weights.
  - The worker environment resolves for macOS (`uv lock`: PyTorch from PyPI).
  - With no nvidia-smi, VRAM checks are skipped, so the music model is always unloaded before a split.
  - Nothing has been run on a Mac.

## Automated tests
`cargo test`: 110 tests in under a minute, no GPU or weights.
- `studio-server` (39, with a fake model): queue, cancel, unload, stopping with clients connected, HTTP codes, export, mix, effects, curves, MIDI, samples,
  retake, agent undo, the app's view, sections, arranging, game layers, library move and migration.
- `studio-engine/tests/engine.rs` (8, Unix, with `fake_engine.py`): crash recovery, cancel (also of an engine that hangs), retake, no process left behind.
- `studio-engine` units (13): which weights are there, chords, sound measurements, beats, sections, cutting, loops, `.mid` bytes, drum listener.
- `studio-synth` (19): every effect, curves, samples, levels, pitch, repeatable output.
- `studio-gui` (30): editors, effects, sections, following an agent, unsaved and failed saves, the audio callback (playback =
  export to the sample at 48 kHz; the same sound at other device rates). `studio-core` (1): drum patterns as text.

Everything else was verified by:
- running the real binaries against a copy of the library;
- the GUI autotest hooks;
- reading the logs;
- decoding the exported files with ffmpeg;
- headless snapshots.

## Known limitations and review hints
- **No auth on the local server.** It binds 127.0.0.1 only, but any local process can generate,
  read songs, or make `export` / `import_audio` write or read any path the user can. This is
  intended for a local tool; review it if it is ever exposed.
- **Jobs are in memory.** They are lost on restart (songs persist). (Deleting a song is permanent: there is no trash.)
- **Retake goes to the end** of the song (the model can't replace a middle part), and only works on songs made
  since 2026-12-22: older ones have no checkpoint.
- **The editor selects one note at a time**, and has no copy and paste of single notes.
- **Drums to MIDI** knows kick, snare and hats only: toms and cymbals become one of those or are left out.
- **Agent undo is kept in memory** (last 100 changes) and lost when the server stops.
- **An agent and the editor on the same track at the same time:** the last save wins.
- **Beat grids assume a constant tempo.**
- **Disk:** a split 4-minute song takes ~100 MB (7 FLACs), more with MIDI tracks.
- **Curves have straight lines only**, and a setting with a curve ignores its fixed value (the fader does nothing).
- **Arranging cuts on bar lines**: a word or note held across a cut is cut, with a 12 ms fade.
- **Game layers leave out the effects of the whole mix**: they can't be divided over layers.
- **Agents can add, not delete, samples**, and undo does not cover new songs or samples.
- **Export runs inside the HTTP request.** It isn't queued; the GUI uses a 600 s timeout.
- **The engine is used as a black box** through its stdio protocol (protocol v1). A runtime
  `acemusic` update could change it.
- **Licensing:**
  - The ACE Flash weights are under their community licence.
  - LAME is LGPL and statically linked. Revisit before distributing binaries.
  - basic-pitch is Apache-2.0: `midi.py` downloads its model from PyPI, checksum verified.
  - audio-separator is MIT; the htdemucs weights are downloaded on first use.
- **The first use needs the internet** and a Studio folder that can be written to: the Python parts are installed into it.
- **The GUI has no automated layout regression check.** Snapshots are taken by hand.
- **The migration code runs on every start** (it's a no-op once `generations/` and `projects/` are gone).

## How to build and run
```bash
sudo apt install libasound2-dev          # Linux GUI audio headers
sudo apt install timgm6mb-soundfont      # optional: sampled instruments
scripts/run.sh                           # app;  scripts/run.sh server  for MCP only
claude mcp add --transport http studio http://127.0.0.1:7777/mcp
```
