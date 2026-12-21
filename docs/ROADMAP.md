# SpaceBench AI Studio: roadmap

## The prototype: prove the whole idea, zero polish

**Question it answers:** do *server + MCP + GUI on top of the Flash model + track separation*
work together well enough to be worth polishing?

### Two decoupled steps

```
 1. generate (prompt) ──▶ audio
 2. import to tracks: any audio (a generation, or your own FLAC/WAV/…) ──▶ vocals, drums, bass, guitar, piano, other
```

"Generate and import" is just step 1 chained into step 2. Example for step 2 alone:
import `~/Music/thedeep.flac` and get its 6 tracks.

### In scope
- **studiod** (Rust server): generate, import to tracks, list, serve audio files, unload models.
  Folders on disk, an in-memory job queue, WebSocket events.
- **MCP** on studiod (`/mcp`, streamable HTTP): `generate_music`, `import_audio`,
  `split_tracks`, `get_job`, `list_songs`, `list_models`, `export`, `unload_models`.
- **GUI** (Rune): Generate panel (prompt → generations list, each with play + "Import to tracks"),
  Tracks panel (Import button + file drop, projects list), job status,
  track lanes (waveform, mute, solo, volume), play/pause/seek. Updates live from the server's events.
- Models load on the first job; "Unload" and server exit free the GPU completely.

### Out of scope (until we decide to polish)
Lyrics writer, retake/editing, MIDI, export formats other than WAV, Windows testing, installer,
model download (we use the weights and Python env already on disk), settings, idle timer, visual design.

### Exit test: the prototype is done when all 5 pass
1. **GUI generate:** type a prompt → progress → generation plays → "Import to tracks" → 6 tracks show, mute/solo works.
2. **GUI import:** drop `~/Music/thedeep.flac` → 6 tracks show and play in sync.
3. **MCP from another project:** a Claude Code session in another folder runs `generate_music`,
   then `export` into its `assets/music/`. The job **appears live in the open GUI**.
4. **GUI closed:** the same MCP calls work with only `studiod` running.
5. **GPU:** after "Unload" (or stopping studiod), `nvidia-smi` shows the VRAM back to baseline.

Then **you evaluate → go / no-go** on polishing.

**Status 2026-12-21:** P1–P5 built. Exit tests 4 and 5 pass; 3 passes over raw MCP (real Claude session pending a CLI re-login); 1 and 2 need your clicks. See docs/PROGRESS.md.

### Build order (each step runs on its own before the next)

| Step | What | Check |
|---|---|---|
| P1 | `studio-engine`: Rust drives the Flash engine, `studio generate "…"` CLI writes `audio.wav` | song plays; VRAM freed on exit |
| P2 | `worker/stems.py` (uv + audio-separator, `htdemucs_6s`); `studio import file.flac` CLI | 6 WAVs from thedeep.flac |
| P3 | `studiod`: HTTP + WS around P1/P2, job queue, folders, generate→import chain | curl through the whole flow |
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
