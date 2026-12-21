# Roadmap: prototype first, polish later

Goal of M1: **type a prompt → a song generates → you see and hear it as separate tracks.**
Linux first (this machine). The code stays cross-platform from day one; Windows is checked in M3.

## M1: Working prototype (evaluate this)

**Engine bridge (`studio-engine`)**
- [ ] Spawn `python -m acemusic.engine` from the **already installed** official runtime
      (path configurable), in its **own process group** (it `killpg`s its own group when the parent dies)
- [ ] JSON Lines v1 client: `hello` → `wake` → `normalize` → `start` → facts (`started`, `progress`, `finished`, `idle`) → `export`
- [ ] Unload = `shutdown`, then SIGTERM the group, then SIGKILL the group after 5 s; confirm the VRAM drop
- [ ] Record the real message shapes in `docs/protocol.md` while doing it

**Stems worker (`worker/stems.py`)**
- [ ] Own small `uv` env with `audio-separator` (MIT)
- [ ] `htdemucs_6s` → **vocals, drums, bass, guitar, piano, other** as WAVs next to the mix
- [ ] Runs after generation, in its own process, so it frees its VRAM when done

**Server (`studiod`)**
- [ ] axum: `POST /songs`, `GET /songs`, `GET /songs/{id}`, `GET /songs/{id}/tracks/{name}.wav`, `POST /models/unload`, `WS /events`
- [ ] One folder per song (`song.json` + `mix.wav` + `stems/*.wav`); no database yet
- [ ] Unload after idle time (default 10 min)

**GUI (`studio-gui`, Rune)**
- [ ] Prompt panel: caption, lyrics, instrumental toggle, duration, bpm, key, seed, Generate
- [ ] Progress: plan → score → music tokens → rendering → separating stems
- [ ] **Track view**: one lane per stem with its waveform, mute / solo / volume, shared playhead, click to seek
- [ ] Transport: play / pause / stop, time readout
- [ ] Song list (library) on the side
- [ ] GPU badge + "Unload model" button
- [ ] Playback: our own mixer on `cpal` (WASAPI on Windows, ALSA/PipeWire on Linux), so the stems stay in sync

## M2: Make it useful
- [ ] MCP: `/mcp` on the server + `studio-mcp` stdio shim; tools `generate_music`, `get_job`, `list_songs`, `export_song`, `unload_models`
- [ ] Lyrics writer (local small LLM, loaded only while writing; from MCP, the caller writes them)
- [ ] Show the model's plan + ABC score; export MIDI from ABC
- [ ] Retake from T seconds (select a region in the timeline and regenerate)
- [ ] Export: mix and stems as WAV/FLAC/OGG; loop export for games

## M3: Windows + standalone install
- [ ] Our own engine env: `uv sync` from the Apache-2.0 `acemusic` project (CUDA 13 torch on Windows per its pyproject)
- [ ] Weights download from Hugging Face on first use; pick `lm-int4`/`int8`/`fp8` from the VRAM size
- [ ] Windows: Job Object kill-on-close, `{"op":"supervised"}` handshake the engine expects
- [ ] Bundles via `rune bundle` (Linux + Windows)

## M4: Real sequencer
- [ ] Edit the score from bar N and re-render; cover/transpose
- [ ] Better separation (BS-RoFormer for vocals) and per-stem regenerate
- [ ] Research: ACE-Step 1.5 "add a layer" for generated (not separated) tracks
- [ ] Research: native C++ backend to drop Python
