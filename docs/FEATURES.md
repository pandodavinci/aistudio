# Features

What Studio does, where it is in the code, and how it was checked. Update it in the same commit as the feature.

✅ checked · 🟡 partly checked · ⬜ not checked. Unless macOS is named, checks were on Linux with an RTX 3060, by hand on
a running Studio or in `cargo test`. No sound has been judged by ear, except by the user.

## Songs

| Feature | Where | Checked |
|---|---|---|
| Generate from a description, with lyrics, duration, tempo, key, seed | `state.rs` `run_generate`, `backend.rs` | ✅ real model |
| Install the engine and weights on first use; resume an interrupted download | `flash.rs` `ensure_ready`, `download.py` | 🟡 not interrupted for real |
| Retake: keep the start, generate a new ending | `backend.rs` `retake` | ✅ real model |
| Import audio (FLAC, WAV, MP3, OGG, M4A) | `state.rs` `run_import`, `stems.py` | ✅; ⬜ dropping a file on the window |
| Split into vocals, drums, bass, guitar, piano, other | `state.rs` `run_split`, `stems.py` | ✅ about 30 s for 4 minutes; ✅ macOS |
| Rename; delete for good (refused while a job uses the song) | `state.rs` `edit_song`, `delete_song` | ✅ |
| Cancel any job at any point; recover from an engine crash | `state.rs` `cancel`, `backend.rs` `compute` | ✅ real model and a fake engine |
| Songs stored as FLAC; old WAV songs are converted and compared first | `file.rs`, `state.rs` `compress_library` | ✅ |

## Mix and effects

| Feature | Where | Checked |
|---|---|---|
| Volume, pan, mute, solo, saved with the song | `main.rs` `change_mix` | ✅ |
| Low cut, EQ, compressor, warmth, width, echo, reverb, with presets, per track and on the whole mix | `chain.rs`, `effects.rs` | ✅ measured |
| Curves: any setting changes over the song | `strip.rs`, `curves.rs` | ✅ |
| Playback is the same as the export, at any device rate | `audio.rs` | ✅ in tests; ⬜ on a 44.1 or 96 kHz device |
| Compare with the original, or without the effects | `main.rs` `set_original`, `effects.rs` | ✅ |

## Time and structure

| Feature | Where | Checked |
|---|---|---|
| Tempo and bar lines measured; bar lines corrected by the snare or by hand | `beats.rs`, `drum_hits.rs` `bars` | ✅ 5 real songs; which beat starts the bar is a guess |
| Loop a part, on the beat, without a click | `main.rs` `drag_loop`, `audio.rs` | ✅ |
| Sections found, named, split, joined | `structure.rs`, `sections.rs` | 🟡 a first guess on real songs |
| A new song from the sections in another order | `state.rs` `arrange` | ✅ |

## Notes and sounds

| Feature | Where | Checked |
|---|---|---|
| Note editor: add, move, stretch, delete, strength, snap, tidy up, repeat, undo | `editor.rs` | ✅ |
| Drum step grid | `editor.rs` `drag_steps` | ✅ |
| Synth and drum machine with presets; every parameter can be changed | `studio-synth`, `sound.rs` | ✅ measured |
| Own samples in the drum machine, from a file or cut from a song | `samples.rs` | ✅ |
| A track to notes | `transcribe.rs`, `midi.py` | ✅ finds 98–100 % of known notes, about 1 in 10 extra; ✅ runs on macOS |
| Drums to notes: kick, snare, hats | `drum_hits.rs` | ✅ kick and snare; 50–70 % of hats |
| General MIDI instruments, with a SoundFont in `soundfonts/` or on the system | `synth.rs` | 🟡 |

## Export

| Feature | Where | Checked |
|---|---|---|
| Mix and tracks as FLAC, MP3 (320 kbps), OGG, WAV | `encode.rs`, `state.rs` `export` | ✅ |
| Seamless loop of a part | `encode.rs` `cut_loop` | ✅ |
| For a DAW: stems on the bar lines, tempo and key in the names, `.mid` files | `midi_file.rs` | 🟡 ⬜ in a DAW |
| For games: layers of the same length, a `.json` and instructions (no MP3: it adds gaps) | `state.rs` `export_game` | 🟡 ⬜ in a game engine |

## Agents (MCP)

At `http://127.0.0.1:7777/mcp`, or through `studio mcp`, which starts the server if needed. A song or track left out
means the one open in the app.

| What | Tools |
|---|---|
| Songs | `generate_music`, `import_audio`, `split_tracks`, `retake_song`, `list_songs`, `rename_song`, `delete_song`, `export` |
| Structure | `set_beat_grid`, `set_sections`, `arrange_song`, `game_layers` |
| Mix | `set_mix`, `set_effects`, `automate` |
| Notes and sounds | `extract_midi`, `create_midi_track`, `get_midi_track`, `edit_midi_track`, `delete_midi_track`, `write_beat`, `list_sounds`, `set_sound`, `add_sample` |
| The app | `get_view`, `show`, `play`, `pause`, `set_loop` |
| Listening | `describe_song` (chords, energy), `listen` (measurements) |
| Undo | `undo`, `redo`: all changes to a song, except `delete_song` |
| Jobs | `get_job`, `cancel_job`, `list_models`, `unload_models` |

- ✅ All of it through a raw MCP client, with the real model. ⬜ From a real Claude session.
- Only for agents: drum patterns as text, `describe_song`, `listen`. Only in the app: choosing and opening folders.

## Server and platforms

| Feature | Where | Checked |
|---|---|---|
| App with server, server alone, or app alone | `run.sh`, `run.ps1`, `api.rs` `start_server` | ✅ Linux; ⬜ Windows |
| The GPU is freed when idle, on exit and after a crash | `state.rs`, `process.rs` | ✅ Linux; ⬜ Windows |
| A folder to give away, with nothing else to install | `package.sh` | 🟡 ⬜ on an empty computer |
| Tests on Linux for every code change; a release, started by hand, tests and builds for Linux, Windows and macOS, then tags and publishes; without the Mac version if only that fails | `tests.yml`, `release.yml` | 🟡 the release has not been run in this form |
| The app used by hand on Windows or macOS | | 🟡 macOS 27 on Apple silicon: generate, split, notes, export, every panel at the smallest window size; ⬜ Windows |

The interface has no automated check of its layout. Snapshots are taken by hand.

## Known limits

- **No login on the server.** It only listens on this computer, but any program there can use it, and read or write files
  through import and export.
- **Lost when the server stops:** jobs, and the undo of agents' changes (the last 100).
- **Retakes** go to the end of the song, and only work on songs that have their checkpoint.
- **The tempo is constant** for a whole song.
- **The editor** selects one note at a time. If an agent changes the same track, the last save wins.
- **Curves** are straight lines, and replace the fixed value of their setting.
- **Arranging** cuts on bar lines, through held notes and words.
- **Game layers** leave out the effects of the whole mix.
- **Agents** can add samples but not delete them. Undo does not cover new songs or samples.
- **Disk:** a split 4-minute song takes about 100 MB.
- **First use** needs the internet and a Studio folder that can be written to.
