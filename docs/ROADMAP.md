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
model download, settings, idle timer, visual design. (Several were done since: see the plan below.)

### Exit test: the prototype is done when all 5 pass
1. **GUI generate:** type a prompt → progress → generation plays → "Import to tracks" → 6 tracks show, mute/solo works.
2. **GUI import:** drop `~/Music/thedeep.flac` → 6 tracks show and play in sync.
3. **MCP from another project:** a Claude Code session in another folder runs `generate_music`,
   then `export` into its `assets/music/`. The job **appears live in the open GUI**.
4. **GUI closed:** the same MCP calls work with only `studiod` running.
5. **GPU:** after "Unload" (or stopping studiod), `nvidia-smi` shows the VRAM back to baseline.

Then **you evaluate → go / no-go** on polishing.

**Status:** P1–P5 built and the external review's findings fixed. Exit tests 4 and 5 pass. **Still open:** 1 and 2
need your clicks, 3 needs a real Claude Code session in another folder (the same calls pass over raw MCP).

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

## The plan (highest return for the effort first)

The one list of what comes next. It merges the old polish phases and the external review's
`NEXT_STEPS.md`. Order = value per effort; anything uncertain gets a short test before we build on it.

**Already done from the old phases:** own Python env and automatic weight download, FLAC/MP3 export,
idle unload, cancel, crash recovery, `cargo test` suite.

### 1. Make the mixer real (built 2026-12-22)
- **Saved mix:** volume, pan, mute and solo stored with the song, not just in the window.
- **Export what you hear:** "Full mix" is the mix you dialled in; the untouched original stays available.
- **Agent mixing over MCP:** `set_mix`, shown live in the GUI. Also `rename_song`, `cancel_job`.
- **Library:** rename, delete (a split 4-minute song takes ~320 MB).

### 2. NEXT: short tests that decide step 3 (a day at most, throwaway code)
| Question | If yes |
|---|---|
| Can the engine **retake a region** of a finished song? (It needs its working files, which we delete today: how big are they?) | 3a |
| Does the planned `bpm` match the audio, and can we find the first beat? (On generated *and* imported songs) | beat grid; 3b lines up |
| Is `basic-pitch` on our separated stems good enough to use? Is the model's own ABC score better? | step 5 |

### 3. The big one: whichever tests better goes first
- **3a. Retake a region:** select a part, regenerate only that. Fixes one bad section of a good song.
- **3b. Agent-written MIDI tracks:** `create_midi_track` / `get` / `edit` over MCP, played in sync by a built-in
  SoundFont synth (`rustysynth`), shown as a simple note lane. No extraction needed.

### 4. Loop and game use
- A/B loop region in the player (snaps to the beat grid if step 2 allows it).
- Seamless-loop export for games.

### 5. MIDI and DAW export
- Audio → MIDI per stem, or the model's score → MIDI, as step 2 decides.
- Export bundle: aligned stems + `.mid`, BPM and key in the file names.

### 6. Sharing it
- A basic Windows run **as soon as someone can do it**; then Job Objects, bundled ffmpeg, `rune bundle` installer.
- `studio-mcp` stdio shim that starts studiod on demand; settings; design pass.

### 7. Later
- Track effects (EQ, reverb, delay): must sound the same in playback and export.
- More models: ACE-Step 1.5 "add a layer", per-track regenerate, better separation (BS-RoFormer). Same pinned
  `torch` in every worker, lazy installs, a "Remove model" action.
- Lyrics writer (over MCP the agent writes them already); tags and search.

### Not planned
VST/AU/CLAP hosting and a full piano-roll editor: existing DAWs do both well.
