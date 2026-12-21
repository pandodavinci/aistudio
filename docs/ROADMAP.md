# Roadmap

## The prototype: prove the whole idea, zero polish

**Question it answers:** do *server + MCP + GUI on top of the Flash model + track separation*
work together well enough to be worth polishing?

### Two features, one pipeline

```
 generate (prompt) ──┐
                     ├──▶ Song (mix.wav) ──▶ separate ──▶ tracks: vocals, drums, bass, guitar, piano, other
 import (FLAC/WAV/…) ┘
```

Separation is its own step and works on **any** song, generated or imported.
Example: drop `~/Music/thedeep.flac` in and get its 6 tracks.

### In scope
- **studiod** (Rust server): generate, import, separate, list songs, serve track files, unload models.
  Song folders on disk, an in-memory job queue, WebSocket events.
- **MCP** on studiod (`/mcp`, streamable HTTP): `generate_music`, `import_audio`,
  `separate`, `get_song`, `list_songs`, `export_song`, `unload_models`.
- **GUI** (Rune): prompt box + Generate, Import button + file drop, song list with job status,
  track lanes (waveform, mute, solo, volume), play/pause/seek. Updates live from the server's events.
- Models load on the first job; "Unload" and server exit free the GPU completely.

### Out of scope (until we decide to polish)
Lyrics writer, retake/editing, MIDI, export formats other than WAV, Windows testing, installer,
model download (we use the weights and Python env already on disk), settings, idle timer, visual design.

### Exit test: the prototype is done when all 5 pass
1. **GUI generate:** type a prompt → progress → song plays → 6 tracks show, mute/solo works.
2. **GUI import:** drop `~/Music/thedeep.flac` → 6 tracks show and play in sync.
3. **MCP from another project:** a Claude Code session in another folder runs `generate_music`,
   then `export_song` into its `assets/music/`. The song **appears live in the open GUI**.
4. **GUI closed:** the same MCP calls work with only `studiod` running.
5. **GPU:** after "Unload" (or stopping studiod), `nvidia-smi` shows the VRAM back to baseline.

Then **you evaluate → go / no-go** on polishing.

### Build order (each step runs on its own before the next)

| Step | What | Check |
|---|---|---|
| P1 | `studio-engine`: Rust drives the Flash engine, `studio generate "…"` CLI writes `mix.wav` | song plays; VRAM freed on exit |
| P2 | `worker/stems.py` (uv + audio-separator, `htdemucs_6s`); `studio separate file.flac` CLI | 6 WAVs from thedeep.flac |
| P3 | `studiod`: HTTP + WS around P1/P2, job queue, song folders, import | curl through the whole flow |
| P4 | MCP on studiod; `claude mcp add --transport http studio http://127.0.0.1:7777/mcp` | exit tests 3 + 4 |
| P5 | Rune GUI: songs, prompt, import/drop, track lanes, cpal mixer | exit tests 1 + 2 |

P1 and P2 de-risk the two unknowns (driving the engine, separation quality and VRAM) before any
server or UI code.

---

## After a "go": polish phases (order to be decided after the prototype)

**A. Windows + standalone install**
- Own Python env via `uv` from the Apache-2.0 `acemusic` project (CUDA torch on Windows)
- Weights downloaded from Hugging Face on first use; LM variant picked from VRAM (int4/int8/fp8)
- Windows process cleanup (Job Object), engine handshake; ffmpeg bundled; `rune bundle` packages
- `studio-mcp` stdio shim that starts studiod on demand

**B. Sequencer**
- Timeline editing: select a region → retake from there (the model supports it)
- Show and edit the model's ABC score → re-render; export MIDI
- Per-track regenerate; choice of separation models (BS-RoFormer for cleaner vocals)
- Research: ACE-Step 1.5 "add a layer" for generated, not separated, tracks

**C. Creation helpers**
- Lyrics writer (local small LLM; from MCP the calling agent writes them)
- Exports: FLAC/OGG, stems zip, seamless loops for games
- Library: rename, delete, tags, search

**D. UI polish**: real design pass, themes, keyboard shortcuts, settings, idle-unload timer
