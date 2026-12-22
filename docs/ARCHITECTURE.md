# Architecture

## One studio, many interfaces

**The server is the studio; everything else is an interface to it.** `studiod` holds the songs and performs every action.
The desktop app and MCP are two equal ways in.

- **An action is written in the server first**, once (`state.rs`, or a crate it uses). REST and MCP only translate.
- **Equal reach:** a new action is finished when both the app and an agent can do it. The exceptions are listed in
  [FEATURES.md](FEATURES.md).
- **Interfaces hold no truth of their own**, only what is being typed, dragged or saved. A change made in one shows in the
  others at once (`Event`).
- **What only the app can do, the server asks it for** (`AppCommand`): playing, showing a song. The app tells the server
  what it shows (`View`).

```
studio-gui ──HTTP + WebSocket──┐
agents ─────MCP (/mcp)─────────┤
                               ▼
                    studiod (127.0.0.1:7777)
              job queue, song library, GPU, export
                 │                           │
   acemusic engine (Python)        workers (Python, one process per job)
   JSON Lines over stdio           stems.py: song → 6 tracks
   prompt → song                   midi.py: track → notes
```

| Path | What |
|---|---|
| `crates/studio-core` | Shared types, folders, what the mixer plays (`Song::layers`) |
| `crates/studio-synth` | Synth, drum machine, effects, channel strips, song files on disk |
| `crates/studio-engine` | Music models (`MusicBackend`), Python workers, processes, analysis (beats, chords, sections), encoders |
| `crates/studio-server` | `studiod`: jobs and library (`state.rs`), REST (`api.rs`), MCP (`mcp.rs`), descriptions for agents (`ears.rs`) |
| `crates/studio-gui` | The app: [Rune](https://github.com/anomalyco/rune) for the window, our own mixer on `cpal` |
| `crates/studio-cli` | `studio`: MCP over stdio, and the engine without the server |
| `worker/` | `stems.py`, `midi.py`, and `music/` with the engine's environment and weight download |

## Songs

- **Everything is a song**, generated or imported: `songs/<id>/` with `song.json` and `audio.flac` (48 kHz, 16-bit,
  stereo). Splitting adds `stems/`, notes add `midi/`.
- **Paths in `song.json` are relative**, so the library can be moved. It is written through a temporary file.
- **`Song::layers()`** is the one list of what plays: the stems (or the whole audio), then the MIDI tracks.
- **A change of notes makes a new audio file**, which tells the app what to reload.
- **Retakes** need `retake.npz` (the engine's checkpoint) and `retake.json` (its options) next to the audio.

## Jobs and locks

One queue runs one job at a time: generate, retake, import, split, transcribe. Export and rendering notes use only the
CPU and run at once.

- **GPU lock** (`gpu`): held for a whole job. An unload only tries it, and is refused (409) while a job runs.
- **Files lock** (`files`): held to write while audio files are replaced or deleted, to read while they are exported, cut
  or listened to.
- **Order:** `gpu`, then `files`, then `songs`.
- **Cancel** is one `CancellationToken` per job, made before the job shows as running. An engine that does not stop within
  15 seconds is shut down.
- **Jobs change under one lock**, and their event is sent under it: events are in order, and nothing changes a finished job.
- **The model leaves the GPU** after 10 idle minutes, before a split if memory is short, and when the server stops. The
  server gives open requests 3 seconds to end.

## Processes

- **Each worker has a process group of its own.** The engine kills its own group when its parent dies; without this it
  would take the server along.
- **Dropping the work kills the whole tree** (`TreeGuard`), so a cancelled job or a stopping server leaves nothing behind.
- **Ending the engine:** a `shutdown` message, then SIGTERM, then SIGKILL to the group. Its vLLM child ignores SIGTERM and
  would keep almost 5 GB of GPU memory. The tree is killed before the process is waited for: after that, its pid may
  belong to another process.
- **A crash** closes the engine's stdout. That marks it dead, and the next job starts a new one.
- **Windows:** `taskkill /T`, and a job object that ends the workers when the server ends, however it ends.

## Sound

- **The player and the export run the same code**: a channel strip per track (`strip.rs`: effects, fader, curves) and one
  for the whole mix. Anything that changes the sound belongs in there.
- **An untouched mix exports the original file**, not the sum of the stems.
- **The audio callback never waits, allocates or frees.** It owns the strips. New settings wait in a mailbox per strip;
  if that is locked, the old ones go on for one buffer. What is replaced is freed by the app's thread.
- **Mixing is at 48 kHz.** Only the finished sound is converted to the rate of the device.
- **Loops** blend their last 10 ms into what precedes their start, in the player and in the export.
- **Sounds are data:** `sound.rs` has one table of parameters with limits and meanings, used by the sliders, the agents'
  tools and the server's checks. A new parameter is a field, a line in that table and its use in `studio-synth`.

## Time

- **The beat grid** (`Beats`) is a constant tempo and the time of the first bar line, measured from the audio. The model's
  planned tempo is up to 2 % off. Without a steady beat, everything uses 120 BPM.
- **Notes and curves are in beats**, sections in bars; 0 is the first bar line. When the grid moves, notes and curves keep
  sounding when they did.
- **Arranging** makes a new song, cut at bar lines.

## Saving in the app

Mixes and notes are saved a moment after a change, one request at a time. Until the server has them, they win over what
it sends. A failed save stays unsaved and is sent again with the next change, or when the server is back. An export waits
for them.

## Music models

A model is a `MusicBackend`. It says whether it can run on this machine; the app offers those that can.

The default, **ACE Music V1 Flash**, runs in the `acemusic` Python package, installed by Studio on first use and never
modified. What to know about it:

- It plans the song, writes music tokens and renders them to one stereo mix. It does not write lyrics and has no separate
  tracks: those come from `htdemucs_6s`, through `audio-separator`.
- It can continue a song from any point to the end, but not replace a middle part.
- It keeps about 12 GB of GPU memory. If other programs already use more than 600 MiB of a 12 GB card, it gets a smaller
  cache, or it runs out of memory while loading.
- It locks its output folder (`engine.lock`), so it has one of its own.
- On Windows it waits for `{"op":"supervised"}` before it starts.
- On Apple silicon it uses MLX.

## Settings for development

| Variable | What |
|---|---|
| `STUDIO_DATA_DIR`, `STUDIO_PORT` | Another library and port: use both for a test server |
| `STUDIO_IDLE_UNLOAD` | As `--idle-unload` |
| `STUDIO_FLASH_PYTHON`, `STUDIO_FLASH_MODELS` | An `acemusic` install and weights of your own |
| `STUDIO_FLASH_BITS` | Precision of the language model: 4, 8 or 16 |
| `STUDIO_FLASH_KV_MIB` | Size of the engine's cache |
| `STUDIO_UV`, `STUDIO_WORKER_DIR` | Another `uv`, another `worker/` folder |
| `STUDIO_SOUNDFONT` | A `.sf2` file for General MIDI instruments |
| `STUDIO_GUI_MOCK` | Folder with `source.wav` and `stems/`: the app without a server |
| `STUDIO_GUI_AUTOTEST` | `generate`, `split`, `play` or `export`: presses the button by itself |
| `STUDIO_GUI_SILENT`, `STUDIO_GUI_LOG` | Play without sound; print the log |

Pictures of the app without a window need a debug build: `target/debug/studio-gui --snap out.png --settle`.
To call one MCP tool by hand: `python3 scripts/mcp_call.py <tool> '<json>'`.
