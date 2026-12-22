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

### 2. Short tests (done 2026-12-22)
| Question | Answer |
|---|---|
| Can the engine **retake** part of a song? | Yes, but only from a point **to the end**. Needs ~15 KB per second of music, kept with each new song. ~10 s for a 12 s ending, model loaded |
| Does the planned `bpm` match the audio? | No, up to 2 % off. But the tempo played is steady, so it is **measured** (mix and drums agree within 0.06 BPM). Which beat starts the bar is a guess: the user can shift it |
| Is `basic-pitch` good enough on our stems? | Yes: 97-100 % of the note time in key on 16 real stems; on known notes through our synth it finds 98-100 %, about 1 in 10 of its notes is extra |

### 3. Retake and MIDI tracks (built 2026-12-22)
- **Retake from the playhead** to the end, as a new song ("take 2").
- **MIDI tracks:** composed by an agent over MCP, or written down from a stem ("→ MIDI"). Rendered by the
  server to a WAV, so they mix and export like stems.
- *Left:* replacing a middle section (the model can't; it would take a splice).

### 4. Loop and game use (built 2026-12-22)
- A/B loop that snaps to beats; seamless-loop export.

### 5. MIDI and DAW export (built 2026-12-22)
- Stems on the bar grid, `.mid` per MIDI track, BPM and key in the file names.

### 6. Synth, drum machine and editing (built 2026-12-22)
Goal (user): sounds and notes fully editable, on any machine and OS, with AI help.
- **Our own waveform synth and drum machine**, no sample files; every parameter in the app and over MCP.
- **Note editor and step grid.** *Left:* selecting several notes, copy and paste, dragging velocity.

### 7. Drums to MIDI (built 2026-12-22)
- Kick, snare and hats. *Left:* toms and cymbals; hats hidden under other hits.

### 8. Your agent as the second interface (built 2026-12-22)
The core idea of the project (user): the server is the studio; the app and MCP are two equal ways to use it. The
sequencer is where you generate and edit by hand; your agent, next to it, does the same when you say it in words.
- Built: agents see what is open, play and loop, measure sounds, read chords, write beats, and can be undone.
- *Left:* A/B of several versions side by side; sections (verse, chorus) by name; showing an agent's note changes
  in colour before they are kept; agent undo that survives a restart.

### 8b. Effects (built 2026-12-22)
- EQ, compressor, warmth, width, echo and reverb on every track, live, in exports and for agents.
- Also built: effects on the whole mix, and curves for any setting.
- Decided against: ducking (bass gives way to the kick). That is mixing work, for a DAW.

### 8c. Finishing and using a song (built 2026-12-22)
- Sections and new arrangements; music for games in layers; own samples in the drum machine; the app starts its own
  server; a package folder; a build for three systems on GitHub.
- *Left:* moving things inside a section, trying the layers in a real game engine.
- Decided against: comparing versions side by side (user: too complex).

### Next: a virtual MPC (user idea, 2026-12-22)
Sixteen pads, each with a sample cut from a song or a file, chopped, tuned, and played from the keyboard or by an agent;
also one sample played as notes. Builds on the samples of the drum machine (`add_sample`, `DrumKit.samples`).

### To test: AI that reworks one track (user idea, 2026-12-22)
Give a model one track and the rest of the song, and ask "make this bass heavier" or "play it on a cello". Effects are
better for small changes; this is for real transformations. A short test first, on one bass track: does ACE-Step 1.5
(listed, not installed) keep the melody and the timing, and does it fit next to the music model in 12 GB?

### Someday: more interfaces
A command line and a web page, on the same server. Cheap because of the principle, not needed now.

### 9. Disk space
- Songs as FLAC: **built 2026-12-22**, a split 4-minute song takes ~100 MB instead of ~320.
- Show what models take, with a "Remove model" action.

### 10. Sharing it
- Compiles for Windows; **first run on a real Windows and Mac**; Job Objects; bundled ffmpeg and uv; an installer.
- Settings; design pass.

### Later
- More models: ACE-Step 1.5 "add a layer", per-track regenerate, better separation (BS-RoFormer). Same pinned
  `torch` in every worker, lazy installs.
- Lyrics writer (over MCP the agent writes them already); tags and search.

### Not planned
VST/AU/CLAP hosting, and competing with a DAW's piano roll (automation, controllers, scores): `.mid` export covers it.
