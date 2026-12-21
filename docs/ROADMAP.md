# Roadmap

Each phase ends with something usable. Check off as we go.

## Phase 0: Spike (de-risk the engine)
- [ ] Drive `python -m acemusic.engine` from a tiny Rust program over JSON Lines, using the already installed runtime
- [ ] Generate one song end to end; capture the real message schema in `docs/protocol.md`
- [ ] Prove clean unload: kill the process group, NVML shows VRAM back to baseline
- [ ] Measure VRAM per stage on the RTX 3060 (LM int8 vs int4, vLLM vs native LM loop)

## Phase 1: Headless server (`studiod`)
- [ ] Cargo workspace + `studio-core` types
- [ ] `studio-engine`: supervisor, protocol client, process-group kill (Linux) / Job Object (Windows)
- [ ] Job queue, cancel, progress events over WebSocket
- [ ] SQLite library: song, options, plan, ABC, audio files
- [ ] Idle-unload timer + `/models/unload`
- [ ] CLI smoke test: `studiod generate --caption "…"`

## Phase 2: MCP
- [ ] `/mcp` streamable HTTP endpoint + `studio-mcp` stdio shim
- [ ] Tools: `generate_music`, `get_job`, `list_songs`, `export_song`, `unload_models`
- [ ] Try it from another Claude Code session (the video-game use case)

## Phase 3: GUI v1
- [ ] Prompt panel: caption, lyrics, style tags, duration/bpm/key, instrumental toggle, seed
- [ ] Generation queue with live progress, streamed playback while it renders
- [ ] Library: play, waveform, rename, delete, export
- [ ] Model manager: download progress, variant (int4/int8/fp8), GPU status, "Unload" button
- [ ] Lyrics writer (local LLM provider first)

## Phase 4: Editing and the "sequencer"
- [ ] Show the plan + ABC score; **export MIDI from ABC**
- [ ] Timeline: retake from T, edit the score from bar N and re-render, cover/transpose
- [ ] Stem separation (Demucs / BS-RoFormer) → per-track mute/solo/volume, stem export
- [ ] Seamless-loop export for games (loop-point search + crossfade)

## Phase 5: Packaging
- [ ] First-run installer: uv + pinned engine env, Linux (AppImage/tarball) + Windows (MSI/zip)
- [ ] CUDA on both; ROCm/Vulkan/CPU later
- [ ] Auto-detect GPU memory, pick the weight variant

## Later / research
- [ ] ACE-Step 1.5 backend for real multitrack ("add a layer", track extraction)
- [ ] Native backend (the package's C++ `acemusic-lm`/`acemusic-audio`, or a candle port) to drop Python
- [ ] LoRA support (the package has `lora.py`)
